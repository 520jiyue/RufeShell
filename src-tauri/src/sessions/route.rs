use std::{
    collections::HashSet,
    future::Future,
    sync::{Arc, Mutex},
    time::Duration,
};

use russh::{
    client::{self, AuthResult, KeyboardInteractiveAuthResponse as Interactive},
    keys::PrivateKeyWithHashAlg,
    MethodKind,
};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::TcpStream,
    sync::{oneshot, Notify},
    time::timeout,
};
use uuid::Uuid;

use super::{
    host_key_fingerprint, load_private_key, ClientHandle, ClientHandler, ForwardedRegistry,
};
use crate::{
    domain::{AppError, AuthKind, ConnectionProfile, HostKeyInfo},
    host_keys::HostKeyStore,
};

pub struct RouteHop {
    pub profile: ConnectionProfile,
    pub secret: Option<String>,
    pub expected_host_key: Option<String>,
    pub host_key_alias: Option<String>,
    /// Target upstream proxy used for the first transport in this route.
    pub proxy: Option<RouteProxy>,
}

#[derive(Clone)]
pub struct RouteProxy {
    pub config: crate::proxy::ProxyConfig,
    pub password: Option<String>,
}

impl RouteProxy {
    async fn connect(
        &self,
        host: &str,
        port: u16,
        limit: Duration,
    ) -> Result<tokio::net::TcpStream, AppError> {
        timeout(
            limit,
            self.config.connect(host, port, self.password.as_deref()),
        )
        .await
        .map_err(|_| AppError::Ssh("代理连接超时".into()))?
    }
}

impl RouteHop {
    fn trust_name(&self) -> &str {
        self.host_key_alias.as_deref().unwrap_or(&self.profile.host)
    }
}

#[derive(Serialize)]
pub struct AuthChallenge {
    challenge_id: String,
    hop: usize,
    total: usize,
    profile: ConnectionProfile,
    host_key_alias: Option<String>,
    #[serde(flatten)]
    question: Question,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Question {
    HostKey {
        key: HostKeyInfo,
    },
    Credential {
        reason: &'static str,
    },
    Interactive {
        name: String,
        instructions: String,
        prompts: Vec<Prompt>,
    },
}

#[derive(Serialize)]
struct Prompt {
    prompt: String,
    echo: bool,
}

#[derive(Deserialize)]
pub struct AuthReply {
    pub responses: Vec<String>,
    pub remember: bool,
}

struct Pending {
    id: String,
    count: usize,
    send: oneshot::Sender<AuthReply>,
}

pub struct ConnectionAttempt {
    pub(super) agent: Option<(String, super::agent::Grant)>,
    channel: tauri::ipc::Channel<AuthChallenge>,
    pending: Mutex<Option<Pending>>,
    pub cancelled: Notify,
    keys: Arc<HostKeyStore>,
}

impl ConnectionAttempt {
    pub fn new(channel: tauri::ipc::Channel<AuthChallenge>, keys: Arc<HostKeyStore>) -> Self {
        Self {
            agent: None,
            channel,
            pending: Default::default(),
            cancelled: Notify::new(),
            keys,
        }
    }

    pub(crate) fn allow_agent(&mut self, profile_id: &str) {
        self.agent = Some((profile_id.to_owned(), super::agent::pending()));
    }

    pub(crate) fn revoke_agent(&self, profile_id: &str) {
        super::agent::revoke(&self.agent, profile_id);
    }

    pub fn answer(&self, id: &str, reply: AuthReply) -> Result<(), AppError> {
        let mut slot = self.pending.lock().expect("认证锁不可用");
        let pending = slot
            .as_ref()
            .filter(|p| p.id == id)
            .ok_or(AppError::ChallengeExpired)?;
        if pending.count != reply.responses.len() {
            return Err(AppError::InteractiveFailed);
        }
        slot.take()
            .unwrap()
            .send
            .send(reply)
            .map_err(|_| AppError::ChallengeExpired)
    }
}

struct Step<'a> {
    hop: &'a RouteHop,
    agent: Option<super::agent::Permission>,
    index: usize,
    total: usize,
    limit: Duration,
    attempt: Option<&'a ConnectionAttempt>,
}

impl Step<'_> {
    async fn ask(&self, question: Question) -> Result<AuthReply, AppError> {
        let Some(attempt) = self.attempt else {
            return Err(match question {
                Question::HostKey { key } => AppError::HostKeyConfirmation(key),
                Question::Credential { .. } => AppError::PasswordRequired,
                Question::Interactive { .. } => AppError::InteractiveFailed,
            });
        };
        let count = match &question {
            Question::HostKey { .. } => 0,
            Question::Credential { .. } => 1,
            Question::Interactive { prompts, .. } => prompts.len(),
        };
        let (send, receive) = oneshot::channel();
        let id = Uuid::new_v4().to_string();
        *attempt.pending.lock().expect("认证锁不可用") = Some(Pending {
            id: id.clone(),
            count,
            send,
        });
        attempt
            .channel
            .send(AuthChallenge {
                challenge_id: id,
                hop: self.index + 1,
                total: self.total,
                profile: self.hop.profile.clone(),
                host_key_alias: self.hop.host_key_alias.clone(),
                question,
            })
            .map_err(|_| AppError::ConnectionCancelled)?;
        let result = timeout(Duration::from_secs(300), receive).await;
        attempt.pending.lock().expect("认证锁不可用").take();
        result
            .map_err(|_| AppError::ChallengeExpired)?
            .map_err(|_| AppError::ConnectionCancelled)
    }

    async fn handshake<S>(
        &self,
        stream: S,
        forwarded: ForwardedRegistry,
    ) -> Result<ClientHandle, AppError>
    where
        S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (verify, presented) = oneshot::channel();
        let handler = ClientHandler {
            agent: self.agent.clone(),
            pinned: None,
            verify: Some(verify),
            forwarded,
        };
        let config = Arc::new(client::Config {
            inactivity_timeout: None,
            keepalive_interval: Some(Duration::from_secs(20)),
            nodelay: true,
            ..Default::default()
        });
        let handshake = client::connect_stream(config, stream, handler);
        tokio::pin!(handshake);
        // Pause the network deadline while the user verifies the key. Keep the
        // same transport open so a later hop never needs a second login.
        let (mut key, accept) = tokio::select! {
            biased;
            result = &mut handshake => return result,
            offered = presented => offered.map_err(|_| AppError::HostKeyUnknown)?,
            _ = tokio::time::sleep(self.limit) => return Err(AppError::Ssh("SSH 握手超时".into())),
        };
        let actual = key.host_key.clone();
        let mut remember = false;
        let saved = self.hop.expected_host_key.as_deref();
        if saved != Some(actual.as_str()) {
            if let Some(previous) = saved {
                let previous = russh::keys::PublicKey::from_openssh(previous)
                    .map_err(|error| AppError::Storage(error.to_string()))?;
                key.previous_fingerprint = Some(host_key_fingerprint(&previous));
                key.changed = true;
            }
            remember = self.ask(Question::HostKey { key }).await?.remember;
        }
        accept.send(()).map_err(|_| AppError::ConnectionCancelled)?;
        let handle = timeout(self.limit, handshake)
            .await
            .map_err(|_| AppError::Ssh("SSH 握手超时".into()))??;
        if let Some(attempt) = self.attempt.filter(|_| remember) {
            attempt
                .keys
                .save(self.hop.trust_name(), self.hop.profile.port, &actual)?;
        }
        Ok(handle)
    }

    async fn network<T>(
        &self,
        future: impl Future<Output = Result<T, russh::Error>>,
    ) -> Result<T, AppError> {
        timeout(self.limit, future)
            .await
            .map_err(|_| AppError::Ssh("SSH 认证超时".into()))?
            .map_err(Into::into)
    }

    async fn primary(
        &self,
        handle: &mut ClientHandle,
        secret: Option<&str>,
    ) -> Result<AuthResult, AppError> {
        let profile = &self.hop.profile;
        if profile.auth == AuthKind::Password {
            let password = secret
                .filter(|s| !s.is_empty())
                .ok_or(AppError::PasswordRequired)?;
            return self
                .network(handle.authenticate_password(&profile.username, password))
                .await;
        }
        let path = profile
            .private_key_path
            .as_deref()
            .ok_or_else(|| AppError::Validation("私钥路径为空".into()))?;
        let key = load_private_key(path, secret)?;
        let hash = self
            .network(handle.best_supported_rsa_hash())
            .await?
            .flatten();
        let key = PrivateKeyWithHashAlg::new(Arc::new(key), hash);
        self.network(handle.authenticate_publickey(&profile.username, key))
            .await
    }

    async fn authenticate(&self, handle: &mut ClientHandle) -> Result<(), AppError> {
        let profile = &self.hop.profile;
        if profile.auth == AuthKind::KeyboardInteractive {
            return self.interactive(handle).await;
        }
        let mut supplied: Option<String> = None;
        let mut save = false;
        for retry in 0..=3 {
            let secret = supplied.as_deref().or(self.hop.secret.as_deref());
            let reason = match self.primary(handle, secret).await {
                Ok(AuthResult::Success) => None,
                Ok(AuthResult::Failure {
                    remaining_methods,
                    partial_success: true,
                }) if remaining_methods.contains(&MethodKind::KeyboardInteractive) => {
                    self.interactive(handle).await?;
                    None
                }
                Ok(AuthResult::Failure {
                    partial_success: false,
                    remaining_methods,
                }) if profile.auth == AuthKind::Password => {
                    if remaining_methods.contains(&MethodKind::KeyboardInteractive)
                        && !remaining_methods.contains(&MethodKind::Password)
                    {
                        return self.interactive(handle).await;
                    }
                    Some(AppError::AuthenticationFailed)
                }
                Ok(AuthResult::Failure { .. }) => return Err(AppError::AuthenticationFailed),
                Err(
                    e @ (AppError::PasswordRequired
                    | AppError::PassphraseRequired
                    | AppError::PassphraseInvalid),
                ) => Some(e),
                Err(error) => return Err(error),
            };
            let Some(reason) = reason else {
                if let Some(value) = supplied.filter(|_| save) {
                    crate::credentials::save(&profile.id, &value)?;
                }
                return Ok(());
            };
            if self.attempt.is_none() || retry == 3 {
                return Err(reason);
            }
            let mut answer = self
                .ask(Question::Credential {
                    reason: reason.code(),
                })
                .await?;
            supplied = answer.responses.pop();
            save = answer.remember;
        }
        Err(AppError::AuthenticationFailed)
    }

    async fn interactive(&self, handle: &mut ClientHandle) -> Result<(), AppError> {
        let user = self.hop.profile.username.as_str();
        let mut response = self
            .network(handle.authenticate_keyboard_interactive_start(user, None::<String>))
            .await?;
        for _ in 0..32 {
            response = match response {
                Interactive::Success => return Ok(()),
                Interactive::Failure {
                    partial_success: true,
                    remaining_methods,
                } if remaining_methods.contains(&MethodKind::KeyboardInteractive) => {
                    self.network(
                        handle.authenticate_keyboard_interactive_start(user, None::<String>),
                    )
                    .await?
                }
                Interactive::Failure { .. } => return Err(AppError::InteractiveFailed),
                Interactive::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    let answers = if prompts.is_empty() {
                        Vec::new()
                    } else {
                        let prompts = prompts
                            .into_iter()
                            .map(|item| Prompt {
                                prompt: item.prompt,
                                echo: item.echo,
                            })
                            .collect();
                        self.ask(Question::Interactive {
                            name,
                            instructions,
                            prompts,
                        })
                        .await?
                        .responses
                    };
                    self.network(handle.authenticate_keyboard_interactive_respond(answers))
                        .await?
                }
            };
        }
        Err(AppError::InteractiveFailed)
    }
}

pub(super) async fn first_stream(
    host: &str,
    port: u16,
    limit: Duration,
) -> Result<TcpStream, AppError> {
    let stream = timeout(limit, TcpStream::connect((host, port)))
        .await
        .map_err(|_| AppError::Ssh("连接超时".into()))?
        .map_err(|error| AppError::Ssh(error.to_string()))?;
    stream.set_nodelay(true)?;
    Ok(stream)
}

pub(super) async fn open(
    route: Vec<RouteHop>,
    limit: Duration,
    attempt: Option<&ConnectionAttempt>,
    forwarded: ForwardedRegistry,
    mut agent: Option<super::agent::Permission>,
) -> Result<(ClientHandle, Vec<ClientHandle>), AppError> {
    let total = route.len();
    let upstream_proxy = route.last().and_then(|hop| hop.proxy.clone());
    let mut ids = HashSet::new();
    let mut endpoints = HashSet::new();
    if total > 9
        || route.iter().any(|hop| {
            !ids.insert(&hop.profile.id)
                || !endpoints.insert((hop.profile.host.to_ascii_lowercase(), hop.profile.port))
        })
    {
        return Err(AppError::InvalidRoute);
    }
    let mut parents: Vec<ClientHandle> = Vec::new();
    for (index, hop) in route.into_iter().enumerate() {
        let step = Step {
            agent: if index + 1 == total {
                agent.take()
            } else {
                None
            },
            hop: &hop,
            index,
            total,
            limit,
            attempt,
        };
        let registry = if index + 1 == total {
            forwarded.clone()
        } else {
            ForwardedRegistry::default()
        };
        let profile = &hop.profile;
        let mut handle = if let Some(parent) = parents.last() {
            let channel = timeout(
                limit,
                parent.channel_open_direct_tcpip(
                    &profile.host,
                    u32::from(profile.port),
                    "127.0.0.1",
                    0,
                ),
            )
            .await
            .map_err(|_| AppError::Ssh("跳板通道超时".into()))?
            .map_err(|err| {
                AppError::Ssh(format!(
                    "ProxyJump {index} → {}:{} · {err}",
                    profile.host, profile.port
                ))
            })?;
            step.handshake(channel.into_stream(), registry).await?
        } else {
            let socket = match upstream_proxy.as_ref() {
                Some(proxy) => proxy.connect(&profile.host, profile.port, limit).await?,
                None => first_stream(&profile.host, profile.port, limit).await?,
            };
            step.handshake(socket, registry).await?
        };
        step.authenticate(&mut handle).await?;
        if index + 1 == total {
            return Ok((handle, parents));
        }
        parents.push(handle);
    }
    Err(AppError::InvalidRoute)
}
