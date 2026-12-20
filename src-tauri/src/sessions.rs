use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex as StdMutex,
    },
    time::Duration,
};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use russh::{
    client,
    keys::{HashAlg, PublicKey, PublicKeyOrCertificate},
    Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect,
};
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileAttributes, OpenFlags};
use serde::Serialize;
use tokio::{
    io::AsyncWriteExt,
    net::TcpStream,
    sync::{broadcast, oneshot, Mutex},
};
use uuid::Uuid;

use crate::domain::{
    AppError, ConnectionProfile, HostKeyInfo, MountMetric, ProcessMetric, RemoteEntry,
    SessionStatus, SystemMetrics,
};

pub type ClientHandle = client::Handle<ClientHandler>;
type TerminalWriter = ChannelWriteHalf<client::Msg>;

#[derive(Clone)]
pub struct ForwardedTarget {
    pub target_host: String,
    pub target_port: u16,
    pub active_connections: Arc<AtomicU64>,
    pub bytes_sent: Arc<AtomicU64>,
    pub bytes_received: Arc<AtomicU64>,
}

pub type ForwardedRegistry = Arc<StdMutex<HashMap<(String, u16), ForwardedTarget>>>;

mod agent;
mod route;
pub use route::{AuthChallenge, AuthReply, ConnectionAttempt, RouteHop, RouteProxy};

pub struct ClientHandler {
    agent: Option<agent::Permission>,
    pinned: Option<String>,
    verify: Option<oneshot::Sender<(HostKeyInfo, oneshot::Sender<()>)>>,
    forwarded: ForwardedRegistry,
}
impl client::Handler for ClientHandler {
    type Error = AppError;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = server_public_key.public_key();
        let actual = public_key_openssh(&key)?;
        if let Some(pinned) = &self.pinned {
            return Ok(actual == *pinned);
        }
        let (accept, decision) = oneshot::channel();
        let sender = self.verify.take().ok_or(AppError::HostKeyUnknown)?;
        if sender.send((host_key_info(&key, &actual), accept)).is_err() || decision.await.is_err() {
            return Ok(false);
        }
        self.pinned = Some(actual);
        Ok(true)
    }

    async fn server_channel_open_agent_forward(
        &mut self,
        channel: Channel<client::Msg>,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        agent::accept(self.agent.as_ref(), channel, reply).await;
        Ok(())
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: Channel<client::Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let key = (connected_address.to_owned(), connected_port as u16);
        let target = {
            let map = self.forwarded.lock().expect("端口转发锁不可用");
            map.get(&key)
                .cloned()
                .or_else(|| map.get(&("0.0.0.0".into(), connected_port as u16)).cloned())
                .or_else(|| map.get(&("127.0.0.1".into(), connected_port as u16)).cloned())
                .or_else(|| map.get(&("".into(), connected_port as u16)).cloned())
        };
        let Some(target) = target else {
            let _ = reply.reject(russh::ChannelOpenFailure::AdministrativelyProhibited).await;
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            target.active_connections.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut local) =
                TcpStream::connect((target.target_host.as_str(), target.target_port)).await
            {
                let mut stream = channel.into_stream();
                if let Ok((sent, recv)) = tokio::io::copy_bidirectional(&mut local, &mut stream).await {
                    target.bytes_sent.fetch_add(sent, Ordering::Relaxed);
                    target.bytes_received.fetch_add(recv, Ordering::Relaxed);
                }
            }
            target.active_connections.fetch_sub(1, Ordering::Relaxed);
        });
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SessionEvent {
    Status {
        session_id: String,
        status: SessionStatus,
        message: Option<String>,
    },
    Output {
        session_id: String,
        data: String,
    },
}

struct Session {
    handle: Arc<Mutex<ClientHandle>>,
    terminal: Mutex<Option<TerminalWriter>>,
    sftp: Mutex<Option<Arc<SftpSession>>>,
    events: broadcast::Sender<SessionEvent>,
    initial_events: StdMutex<Option<broadcast::Receiver<SessionEvent>>>,
    cpu_sample: StdMutex<Option<(u64, u64)>>,
    forwarded: ForwardedRegistry,
    close_channel_only: bool,
    upstream_handles: Vec<ClientHandle>,
    background: Arc<Mutex<()>>,
    agent: Option<(String, agent::Grant)>,
}

impl Session {
    async fn open_channel(&self) -> Result<Channel<client::Msg>, AppError> {
        tokio::time::timeout(Duration::from_secs(8), async {
            self.handle.lock().await.channel_open_session().await
        })
        .await
        .map_err(|_| AppError::Ssh("打开 SSH 通道超时".into()))?
        .map_err(Into::into)
    }

    async fn shutdown(&self) {
        if let Some((_, grant)) = &self.agent {
            grant.send_replace(agent::Access::Revoked);
        }
        if !self.close_channel_only {
            let _ = tokio::time::timeout(Duration::from_secs(3), async {
                self.handle
                    .lock()
                    .await
                    .disconnect(Disconnect::ByApplication, "Closing", "en")
                    .await
            })
            .await;
            for parent in self.upstream_handles.iter().rev() {
                let _ = tokio::time::timeout(
                    Duration::from_secs(2),
                    parent.disconnect(Disconnect::ByApplication, "Closing", "en"),
                )
                .await;
            }
        }
    }
}

#[derive(Default)]
pub struct RouteOptions {
    pub proxy: Option<(crate::proxy::ProxyConfig, Option<String>)>,
    pub agent_forward: bool,
}

pub struct SessionManager {
    sessions: Arc<StdMutex<HashMap<String, Arc<Session>>>>,
    #[cfg(test)]
    agent_path: Option<PathBuf>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn linux_metrics_command(has_cpu_sample: bool) -> &'static str {
    if has_cpu_sample {
        "printf '\\036HOST\\n'; hostname; printf '\\036SYSTEM\\n'; uname -srm; printf '\\036CPU\\n'; cat /proc/stat; printf '\\036MEMORY\\n'; cat /proc/meminfo; printf '\\036LOAD\\n'; cat /proc/loadavg; printf '\\036DISK\\n'; df -P -k /; printf '\\036MOUNTS\\n'; df -P -k -x tmpfs -x devtmpfs -x overlay; printf '\\036UPTIME\\n'; cat /proc/uptime; printf '\\036NETWORK\\n'; cat /proc/net/dev; printf '\\036PROCESSES\\n'; ps -eo comm,pcpu,rss --sort=-pcpu | head -n 15; printf '\\036COMPLETE\\n'"
    } else {
        "printf '\\036HOST\\n'; hostname; printf '\\036SYSTEM\\n'; uname -srm; printf '\\036CPU\\n'; cat /proc/stat; sleep 0.35; printf '\\036CPU\\n'; cat /proc/stat; printf '\\036MEMORY\\n'; cat /proc/meminfo; printf '\\036LOAD\\n'; cat /proc/loadavg; printf '\\036DISK\\n'; df -P -k /; printf '\\036MOUNTS\\n'; df -P -k -x tmpfs -x devtmpfs -x overlay; printf '\\036UPTIME\\n'; cat /proc/uptime; printf '\\036NETWORK\\n'; cat /proc/net/dev; printf '\\036PROCESSES\\n'; ps -eo comm,pcpu,rss --sort=-pcpu | head -n 15; printf '\\036COMPLETE\\n'"
    }
}

pub(crate) fn parse_linux_metrics_output(
    raw_text: &str,
    cpu_sample: &StdMutex<Option<(u64, u64)>>,
) -> Result<SystemMetrics, AppError> {
    let text = raw_text.replace("\r\n", "\n");
    let text = text.split("\u{1e}COMPLETE\n").next().unwrap_or_default();
    if !text.starts_with("\u{1e}HOST\n") || !text.contains("\u{1e}UPTIME\n") {
        return Err(AppError::Ssh(
            "服务器资源数据不完整，请确认 Linux 的 /proc 和 df 命令可用".into(),
        ));
    }
    let samples = text
        .lines()
        .filter(|line| line.starts_with("cpu "))
        .collect::<Vec<_>>();
    let normalized = text
        .lines()
        .filter(|line| !line.starts_with("cpu "))
        .collect::<Vec<_>>()
        .join("\n");
    let normalized = format!(
        "\u{1e}CPU\n{}\n{normalized}",
        samples.last().copied().unwrap_or_default()
    );
    let previous = if samples.len() > 1 {
        Some(cpu_times(samples[0])?)
    } else {
        *cpu_sample.lock().expect("监控锁不可用")
    };
    let last_cpu = samples.last().copied().unwrap_or_default();
    let metrics = parse_metrics(&normalized, previous)?;
    let (total, idle) = cpu_times(last_cpu)?;
    *cpu_sample.lock().expect("监控锁不可用") = Some((total, idle));
    Ok(metrics)
}

impl SessionManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(StdMutex::new(HashMap::new())),
            #[cfg(test)]
            agent_path: None,
        }
    }

    pub async fn connect(
        &self,
        profile: ConnectionProfile,
        password: Option<String>,
        expected_host_key: Option<String>,
    ) -> Result<String, AppError> {
        self.connect_with_timeout(profile, password, expected_host_key, 15)
            .await
    }

    pub async fn connect_with_timeout(
        &self,
        profile: ConnectionProfile,
        password: Option<String>,
        expected_host_key: Option<String>,
        timeout_secs: u64,
    ) -> Result<String, AppError> {
        let hop = RouteHop {
            profile,
            secret: password,
            expected_host_key,
            host_key_alias: None,
            proxy: None,
        };
        self.connect_route(vec![hop], timeout_secs, None).await
    }

    pub async fn connect_route(
        &self,
        route: Vec<RouteHop>,
        timeout_secs: u64,
        attempt: Option<&ConnectionAttempt>,
    ) -> Result<String, AppError> {
        self.connect_with_options(route, timeout_secs, attempt, RouteOptions::default())
            .await
    }

    pub async fn connect_with_options(
        &self,
        mut route: Vec<RouteHop>,
        timeout_secs: u64,
        attempt: Option<&ConnectionAttempt>,
        options: RouteOptions,
    ) -> Result<String, AppError> {
        if let Some((config, password)) = options.proxy {
            let target = route.last_mut().ok_or(AppError::InvalidRoute)?;
            target.proxy = Some(RouteProxy { config, password });
        }
        let opening = self.open_terminal(route, timeout_secs, attempt, options.agent_forward);
        if let Some(attempt) = attempt {
            tokio::select! {
                biased;
                _ = attempt.cancelled.notified() => Err(AppError::ConnectionCancelled),
                result = opening => result,
            }
        } else {
            opening.await
        }
    }

    async fn open_terminal(
        &self,
        route: Vec<RouteHop>,
        timeout_secs: u64,
        attempt: Option<&ConnectionAttempt>,
        agent_forward: bool,
    ) -> Result<String, AppError> {
        let id = Uuid::new_v4().to_string();
        let forwarded = ForwardedRegistry::default();
        let timeout = Duration::from_secs(timeout_secs.clamp(3, 120));
        let agent = if agent_forward {
            let id = route.last().ok_or(AppError::InvalidRoute)?.profile.id.clone();
            let grant = match attempt {
                Some(attempt) => attempt
                    .agent
                    .as_ref()
                    .filter(|(owner, _)| owner == &id)
                    .map(|(_, grant)| grant.clone())
                    .ok_or(AppError::ConnectionCancelled)?,
                None => agent::pending(),
            };
            Some((id, grant))
        } else {
            None
        };
        let permission = agent.as_ref().map(|(_, grant)| grant.subscribe());
        let (handle, upstream_handles) =
            route::open(route, timeout, attempt, forwarded.clone(), permission).await?;
        let terminal = tokio::time::timeout(timeout, async {
            let mut terminal = handle.channel_open_session().await?;
            terminal
                .request_pty(true, "xterm-256color", 120, 32, 0, 0, &[])
                .await?;
            wait_for_request(&mut terminal, "终端").await?;
            if let Some((_, grant)) = &agent {
                #[cfg(test)]
                let path = self.agent_path.clone().expect("use an isolated test agent");
                #[cfg(not(test))]
                let path = agent::system_path()?;
                agent::request(&handle, &mut terminal, grant, path).await?;
            }
            terminal.request_shell(true).await?;
            wait_for_request(&mut terminal, "Shell").await?;
            Ok::<_, AppError>(terminal)
        })
        .await
        .map_err(|_| AppError::Ssh("终端启动超时".into()))??;
        let (reader, writer) = terminal.split();
        let handle = Arc::new(Mutex::new(handle));
        // Keep the shell prompt until the command has returned and the first listener attaches.
        let (events, receiver) = broadcast::channel(512);
        let session = Arc::new(Session {
            handle,
            terminal: Mutex::new(Some(writer)),
            sftp: Mutex::new(None),
            events: events.clone(),
            initial_events: StdMutex::new(Some(receiver)),
            cpu_sample: StdMutex::new(None),
            forwarded,
            close_channel_only: false,
            upstream_handles,
            background: Arc::default(),
            agent,
        });
        self.sessions
            .lock()
            .expect("会话锁不可用")
            .insert(id.clone(), session);
        emit(&events, &id, SessionStatus::Connected, None);
        self.watch_terminal(id.clone(), reader, events);
        Ok(id)
    }

    fn watch_terminal(
        &self,
        id: String,
        reader: ChannelReadHalf,
        events: broadcast::Sender<SessionEvent>,
    ) {
        let sessions = Arc::downgrade(&self.sessions);
        tokio::spawn(async move {
            read_terminal(id.clone(), reader, events).await;
            let session = sessions
                .upgrade()
                .and_then(|map| map.lock().expect("会话锁不可用").remove(&id));
            if let Some(session) = session {
                session.shutdown().await;
            }
        });
    }

    pub fn subscribe(&self, id: &str) -> Result<broadcast::Receiver<SessionEvent>, AppError> {
        self.subscribe_events(id)
    }

    pub fn subscribe_events(
        &self,
        id: &str,
    ) -> Result<broadcast::Receiver<SessionEvent>, AppError> {
        let session = self.get(id)?;
        let initial = session
            .initial_events
            .lock()
            .expect("会话事件锁不可用")
            .take();
        Ok(initial.unwrap_or_else(|| session.events.subscribe()))
    }

    pub fn status(&self, id: &str) -> Result<SessionStatus, AppError> {
        self.get(id)?;
        Ok(SessionStatus::Connected)
    }

    pub async fn input(&self, id: &str, bytes: Vec<u8>) -> Result<(), AppError> {
        let session = self.get(id)?;
        let terminal = session.terminal.lock().await;
        let terminal = terminal.as_ref().ok_or(AppError::SessionNotFound)?;
        terminal.data_bytes(bytes).await?;
        Ok(())
    }

    pub async fn resize(&self, id: &str, columns: u32, rows: u32) -> Result<(), AppError> {
        if columns == 0 || rows == 0 {
            return Ok(());
        }
        let session = self.get(id)?;
        let terminal = session.terminal.lock().await;
        let terminal = terminal.as_ref().ok_or(AppError::SessionNotFound)?;
        terminal.window_change(columns, rows, 0, 0).await?;
        Ok(())
    }

    pub async fn open_docker_exec(
        &self,
        id: &str,
        container_id: &str,
    ) -> Result<(String, broadcast::Receiver<SessionEvent>), AppError> {
        crate::ops::validate_container_id(container_id)?;
        let parent = self.get(id)?;
        let mut channel = parent.open_channel().await?;
        channel
            .request_pty(true, "xterm-256color", 120, 32, 0, 0, &[])
            .await?;
        wait_for_request(&mut channel, "容器终端").await?;
        let command = format!(
            "docker exec -it {container_id} sh -lc 'command -v bash >/dev/null 2>&1 && exec bash || exec sh'"
        );
        channel.exec(true, command).await?;
        wait_for_request(&mut channel, "进入容器终端").await?;

        let (reader, writer) = channel.split();
        let (events, receiver) = broadcast::channel(512);
        let exec_id = Uuid::new_v4().to_string();
        let session = Arc::new(Session {
            handle: parent.handle.clone(),
            terminal: Mutex::new(Some(writer)),
            sftp: Mutex::new(None),
            events: events.clone(),
            initial_events: StdMutex::new(None),
            cpu_sample: StdMutex::new(None),
            forwarded: ForwardedRegistry::default(),
            close_channel_only: true,
            upstream_handles: Vec::new(),
            background: parent.background.clone(),
            agent: None,
        });
        self.sessions
            .lock()
            .expect("会话锁不可用")
            .insert(exec_id.clone(), session);
        emit(&events, &exec_id, SessionStatus::Connected, None);
        self.watch_terminal(exec_id.clone(), reader, events);
        Ok((exec_id, receiver))
    }

    pub(crate) fn revoke_agent(&self, profile_id: &str) {
        for session in self.sessions.lock().expect("会话锁不可用").values() {
            agent::revoke(&session.agent, profile_id);
        }
    }

    pub async fn disconnect(&self, id: &str) -> Result<(), AppError> {
        let session = self
            .sessions
            .lock()
            .expect("会话锁不可用")
            .remove(id)
            .ok_or(AppError::SessionNotFound)?;
        if session.close_channel_only {
            if let Some(writer) = session.terminal.lock().await.take() {
                let _ = writer.eof().await;
                let _ = writer.close().await;
            }
            emit(&session.events, id, SessionStatus::Closed, None);
            return Ok(());
        }
        session.shutdown().await;
        emit(&session.events, id, SessionStatus::Closed, None);
        Ok(())
    }

    pub async fn list_directory(&self, id: &str, path: &str) -> Result<Vec<RemoteEntry>, AppError> {
        validate_remote_path(path)?;
        let session = self.get(id)?;
        let sftp = self.sftp(&session).await?;
        let entries = sftp.read_dir(path).await?;
        let mut result = entries
            .map(|entry| {
                let metadata = entry.metadata();
                RemoteEntry {
                    name: entry.file_name(),
                    path: entry.path(),
                    is_dir: entry.file_type().is_dir(),
                    size: metadata.size.unwrap_or(0),
                    modified_at: metadata.mtime.map(i64::from),
                    permissions: metadata.permissions,
                }
            })
            .collect::<Vec<_>>();
        result.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(result)
    }

    pub async fn download_file(
        &self,
        id: &str,
        remote: &str,
        local: &str,
    ) -> Result<u64, AppError> {
        validate_remote_path(remote)?;
        let local = safe_local_file(local)?;
        if local.exists() {
            return Err(AppError::Validation(
                "本地目标已存在，请选择新的文件路径".into(),
            ));
        }
        let session = self.get(id)?;
        let sftp = self.sftp(&session).await?;
        let mut remote_file = sftp.open(remote).await?;
        let mut local_file = tokio::fs::File::create_new(&local).await?;
        let bytes = tokio::io::copy(&mut remote_file, &mut local_file).await?;
        local_file.flush().await?;
        remote_file.close().await?;
        Ok(bytes)
    }

    pub async fn upload_file(&self, id: &str, local: &str, remote: &str) -> Result<u64, AppError> {
        validate_remote_path(remote)?;
        let local = PathBuf::from(local);
        let metadata = tokio::fs::metadata(&local).await?;
        if !metadata.is_file() {
            return Err(AppError::Validation("只能上传普通文件".into()));
        }
        if self.sftp_exists(&self.get(id)?, remote).await? {
            return Err(AppError::Validation("远端目标已存在，未执行覆盖".into()));
        }
        let session = self.get(id)?;
        let sftp = self.sftp(&session).await?;
        let mut local_file = tokio::fs::File::open(local).await?;
        let mut remote_file = sftp
            .open_with_flags(
                remote,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            )
            .await?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut bytes = 0u64;
        loop {
            let n = tokio::io::AsyncReadExt::read(&mut local_file, &mut buf).await?;
            if n == 0 {
                break;
            }
            tokio::io::AsyncWriteExt::write_all(&mut remote_file, &buf[..n]).await?;
            bytes += n as u64;
        }
        remote_file.close().await?;
        Ok(bytes)
    }

    pub async fn resolve_remote_path(&self, id: &str, path: &str) -> Result<String, AppError> {
        validate_remote_path(path)?;
        let sftp = self.sftp_for(id).await?;
        let resolved = sftp.canonicalize(path).await?;
        Ok(resolved)
    }

    pub async fn read_text_file(&self, id: &str, remote: &str) -> Result<String, AppError> {
        validate_remote_path(remote)?;
        let session = self.get(id)?;
        let sftp = self.sftp(&session).await?;
        let metadata = sftp.metadata(remote).await?;
        if metadata.file_type().is_dir() {
            return Err(AppError::Validation("目录不能使用文本编辑器".into()));
        }
        if metadata.size.unwrap_or(0) > 1024 * 1024 {
            return Err(AppError::Validation(
                "快速查看仅支持不超过 1 MB 的文件，请下载后编辑".into(),
            ));
        }
        let mut file = sftp.open(remote).await?;
        let mut bytes = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut file, &mut bytes).await?;
        file.close().await?;
        if bytes.contains(&0) {
            return Err(AppError::Validation(
                "这是二进制文件，不能快速编辑，请下载后处理".into(),
            ));
        }
        String::from_utf8(bytes)
            .map_err(|_| AppError::Validation("仅支持 UTF-8 文本文件，请下载后编辑".into()))
    }

    pub async fn write_text_file(
        &self,
        id: &str,
        remote: &str,
        text: String,
    ) -> Result<(), AppError> {
        validate_remote_path(remote)?;
        if text.len() > 1024 * 1024 {
            return Err(AppError::Validation("编辑后的文件不能超过 1 MB".into()));
        }
        let session = self.get(id)?;
        let sftp = self.sftp(&session).await?;
        if !sftp.try_exists(remote).await? {
            return Err(AppError::Validation("远程文件已不存在，未执行保存".into()));
        }
        sftp.write(remote, text.as_bytes()).await?;
        Ok(())
    }

    pub async fn system_metrics(&self, id: &str) -> Result<SystemMetrics, AppError> {
        let session = self.get(id)?;
        let _permit = session.background.lock().await;
        let mut channel = session.open_channel().await?;
        let has_sample = session.cpu_sample.lock().expect("监控锁不可用").is_some();
        channel
            .exec(true, linux_metrics_command(has_sample))
            .await?;
        wait_for_request(&mut channel, "资源监控").await?;
        let mut output = Vec::new();
        let mut exit_status = None;
        let mut stderr = Vec::new();
        let mut complete = false;
        tokio::time::timeout(Duration::from_secs(10), async {
            while !complete {
                let Some(message) = channel.wait().await else {
                    break;
                };
                match message {
                    ChannelMsg::Data { data } => {
                        if output.len() + data.len() > 128 * 1024 {
                            return Err(AppError::Ssh("服务器监控输出异常".into()));
                        }
                        output.extend_from_slice(&data);
                        complete = output
                            .windows("\u{1e}COMPLETE\n".len())
                            .any(|window| window == "\u{1e}COMPLETE\n".as_bytes());
                    }
                    ChannelMsg::ExtendedData { data, .. } => {
                        let remaining = 4096usize.saturating_sub(stderr.len());
                        stderr.extend_from_slice(&data[..data.len().min(remaining)]);
                    }
                    ChannelMsg::ExitStatus {
                        exit_status: status,
                    } => exit_status = Some(status),
                    ChannelMsg::Eof | ChannelMsg::Close => break,
                    _ => {}
                }
            }
            Ok(())
        })
        .await
        .map_err(|_| AppError::Ssh("读取服务器资源超时".into()))??;
        if !complete {
            return Err(AppError::Ssh("服务器资源采集未完成，将自动重试".into()));
        }
        let text = String::from_utf8(output)
            .map_err(|_| AppError::Ssh("服务器监控数据格式错误".into()))?;
        if exit_status.is_some_and(|status| status != 0) {
            let detail = String::from_utf8_lossy(&stderr);
            return Err(AppError::Ssh(format!(
                "服务器资源采集失败：{}",
                detail.trim()
            )));
        }
        parse_linux_metrics_output(&text, &session.cpu_sample)
    }

    async fn sftp_exists(&self, session: &Arc<Session>, path: &str) -> Result<bool, AppError> {
        Ok(self.sftp(session).await?.try_exists(path).await?)
    }

    async fn sftp(&self, session: &Arc<Session>) -> Result<Arc<SftpSession>, AppError> {
        let mut slot = session.sftp.lock().await;
        if let Some(sftp) = slot.as_ref() {
            return Ok(sftp.clone());
        }
        let mut channel = session.open_channel().await?;
        channel.request_subsystem(true, "sftp").await?;
        wait_for_request(&mut channel, "SFTP").await?;
        let sftp = Arc::new(SftpSession::new(channel.into_stream()).await?);
        sftp.set_timeout(30);
        *slot = Some(sftp.clone());
        Ok(sftp)
    }

    pub async fn sftp_for(&self, id: &str) -> Result<Arc<SftpSession>, AppError> {
        let session = self.get(id)?;
        self.sftp(&session).await
    }

    pub async fn invalidate_sftp(&self, id: &str) {
        if let Ok(session) = self.get(id) {
            *session.sftp.lock().await = None;
        }
    }

    pub fn handle_for(&self, id: &str) -> Result<Arc<Mutex<ClientHandle>>, AppError> {
        Ok(self.get(id)?.handle.clone())
    }

    pub fn forwarded_for(&self, id: &str) -> Result<ForwardedRegistry, AppError> {
        Ok(self.get(id)?.forwarded.clone())
    }

    pub async fn exec_command(&self, id: &str, command: &str) -> Result<String, AppError> {
        let session = self.get(id)?;
        let _permit = session.background.lock().await;
        let mut channel = session.open_channel().await?;
        channel.exec(true, command.as_bytes()).await?;
        wait_for_request(&mut channel, "命令执行").await?;

        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut exit_status = None;
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some(message) = channel.wait().await {
                match message {
                    ChannelMsg::Data { data } => {
                        if stdout.len() + data.len() > 2 * 1024 * 1024 {
                            break;
                        }
                        stdout.extend_from_slice(&data);
                    }
                    ChannelMsg::ExtendedData { data, .. } => {
                        if stderr.len() + data.len() <= 32 * 1024 {
                            stderr.extend_from_slice(&data);
                        }
                    }
                    ChannelMsg::ExitStatus { exit_status: code } => exit_status = Some(code),
                    ChannelMsg::Eof | ChannelMsg::Close => break,
                    _ => {}
                }
            }
        })
        .await
        .map_err(|_| AppError::Ssh("远程命令执行超时".into()))?;

        if exit_status.is_some_and(|code| code != 0) && stdout.is_empty() && !stderr.is_empty() {
            return Err(AppError::Ssh(
                String::from_utf8_lossy(&stderr).trim().to_owned(),
            ));
        }
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    }

    pub async fn create_remote_file(&self, id: &str, path: &str) -> Result<(), AppError> {
        validate_remote_path(path)?;
        let sftp = self.sftp_for(id).await?;
        if sftp.try_exists(path).await? {
            return Err(AppError::Validation("目标文件已存在".into()));
        }
        let file = sftp
            .open_with_flags(
                path,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
            )
            .await?;
        file.close().await?;
        Ok(())
    }

    pub async fn create_remote_directory(&self, id: &str, path: &str) -> Result<(), AppError> {
        validate_remote_path(path)?;
        let sftp = self.sftp_for(id).await?;
        if sftp.try_exists(path).await? {
            return Err(AppError::Validation("目标目录已存在".into()));
        }
        sftp.create_dir(path).await?;
        Ok(())
    }

    pub async fn rename_remote_entry(
        &self,
        id: &str,
        old_path: &str,
        new_path: &str,
    ) -> Result<(), AppError> {
        validate_remote_path(old_path)?;
        validate_remote_path(new_path)?;
        let sftp = self.sftp_for(id).await?;
        if sftp.try_exists(new_path).await? {
            return Err(AppError::Validation("目标名称已存在".into()));
        }
        sftp.rename(old_path, new_path).await?;
        Ok(())
    }

    pub async fn delete_remote_entry(
        &self,
        id: &str,
        path: &str,
        recursive: bool,
    ) -> Result<(), AppError> {
        validate_remote_path(path)?;
        if path == "/" {
            return Err(AppError::Validation("禁止删除根目录 /".into()));
        }
        let sftp = self.sftp_for(id).await?;
        let meta = sftp.metadata(path).await?;
        if !meta.file_type().is_dir() {
            sftp.remove_file(path).await?;
            return Ok(());
        }
        if !recursive {
            sftp.remove_dir(path).await?;
            return Ok(());
        }
        delete_dir_recursive(&sftp, path).await
    }

    pub async fn get_remote_permissions(&self, id: &str, path: &str) -> Result<u32, AppError> {
        validate_remote_path(path)?;
        let sftp = self.sftp_for(id).await?;
        let meta = sftp.metadata(path).await?;
        Ok(meta.permissions.unwrap_or(0o644) & 0o7777)
    }

    pub async fn set_remote_permissions(
        &self,
        id: &str,
        path: &str,
        mode: u32,
    ) -> Result<(), AppError> {
        validate_remote_path(path)?;
        if mode > 0o7777 {
            return Err(AppError::Validation("权限值无效".into()));
        }
        let sftp = self.sftp_for(id).await?;
        let attrs = FileAttributes {
            permissions: Some(mode),
            ..Default::default()
        };
        sftp.set_metadata(path, attrs).await?;
        Ok(())
    }

    pub async fn backup_and_write_text_file(
        &self,
        id: &str,
        remote: &str,
        text: String,
        create_backup: bool,
    ) -> Result<(), AppError> {
        validate_remote_path(remote)?;
        if text.len() > 1024 * 1024 {
            return Err(AppError::Validation("编辑后的文件不能超过 1 MB".into()));
        }
        let session = self.get(id)?;
        let sftp = self.sftp(&session).await?;
        if !sftp.try_exists(remote).await? {
            return Err(AppError::Validation("远程文件已不存在，未执行保存".into()));
        }
        if create_backup {
            let mut src = sftp.open(remote).await?;
            let mut existing = Vec::new();
            tokio::io::AsyncReadExt::read_to_end(&mut src, &mut existing).await?;
            src.close().await?;
            let stamp = chrono::Utc::now().format("%Y%m%d%H%M%S");
            let backup_path = format!("{remote}.bak.{stamp}");
            if !sftp.try_exists(&backup_path).await? {
                let mut dst = sftp
                    .open_with_flags(
                        &backup_path,
                        OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                    )
                    .await?;
                dst.write_all(&existing).await?;
                dst.close().await?;
            }
        }
        sftp.write(remote, text.as_bytes()).await?;
        Ok(())
    }

    fn get(&self, id: &str) -> Result<Arc<Session>, AppError> {
        self.sessions
            .lock()
            .expect("会话锁不可用")
            .get(id)
            .cloned()
            .ok_or(AppError::SessionNotFound)
    }
}

async fn wait_for_request(
    channel: &mut russh::Channel<client::Msg>,
    name: &str,
) -> Result<(), AppError> {
    tokio::time::timeout(Duration::from_secs(8), async {
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Success => return Ok(()),
                ChannelMsg::Failure => return Err(AppError::Ssh(format!("服务器拒绝启动{name}"))),
                ChannelMsg::Eof | ChannelMsg::Close => {
                    return Err(AppError::Ssh(format!("{name}通道在启动前关闭")))
                }
                _ => {}
            }
        }
        Err(AppError::Ssh(format!("{name}通道已断开")))
    })
    .await
    .map_err(|_| AppError::Ssh(format!("{name}启动超时，请检查服务器配置")))?
}

fn section<'a>(text: &'a str, name: &str) -> &'a str {
    let marker = format!("\u{1e}{name}\n");
    let start = text.find(&marker).map_or(0, |index| index + marker.len());
    text[start..].split('\u{1e}').next().unwrap_or_default()
}

fn cpu_times(text: &str) -> Result<(u64, u64), AppError> {
    let values = text
        .lines()
        .find(|line| line.starts_with("cpu "))
        .and_then(|line| {
            line.split_whitespace()
                .skip(1)
                .map(|value| value.parse::<u64>().ok())
                .collect::<Option<Vec<_>>>()
        })
        .ok_or_else(|| AppError::Ssh("无法读取 CPU 数据".into()))?;
    let total = values.iter().sum();
    let idle = values.get(3).copied().unwrap_or(0) + values.get(4).copied().unwrap_or(0);
    Ok((total, idle))
}

fn parse_metrics(text: &str, previous: Option<(u64, u64)>) -> Result<SystemMetrics, AppError> {
    let (total, idle) = cpu_times(section(text, "CPU"))?;
    let cpu_percent = previous.and_then(|(old_total, old_idle)| {
        let elapsed = total.checked_sub(old_total)?;
        let idle_elapsed = idle.checked_sub(old_idle)?;
        (elapsed >= idle_elapsed).then(|| (elapsed - idle_elapsed) as f32 / elapsed as f32 * 100.0)
    });
    let mut memory = HashMap::new();
    for line in section(text, "MEMORY").lines() {
        let mut fields = line.split_whitespace();
        if let (Some(name), Some(value)) = (fields.next(), fields.next()) {
            if let Ok(value) = value.parse::<u64>() {
                memory.insert(name.trim_end_matches(':'), value * 1024);
            }
        }
    }
    let memory_total = *memory.get("MemTotal").unwrap_or(&0);
    let available = *memory
        .get("MemAvailable")
        .or_else(|| memory.get("MemFree"))
        .unwrap_or(&0);
    let memory_used = memory_total.saturating_sub(available);
    let swap_total = *memory.get("SwapTotal").unwrap_or(&0);
    let swap_used = swap_total.saturating_sub(*memory.get("SwapFree").unwrap_or(&0));
    let loads = section(text, "LOAD")
        .split_whitespace()
        .take(3)
        .map(|value| value.parse::<f32>().unwrap_or(0.0))
        .collect::<Vec<_>>();
    let disk = section(text, "DISK")
        .lines()
        .nth(1)
        .ok_or_else(|| AppError::Ssh("无法读取磁盘数据".into()))?;
    let disk_fields = disk.split_whitespace().collect::<Vec<_>>();
    let disk_total = disk_fields
        .get(1)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0)
        * 1024;
    let disk_used = disk_fields
        .get(2)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0)
        * 1024;
    let disk_percent = disk_fields
        .get(4)
        .and_then(|value| value.trim_end_matches('%').parse::<f32>().ok())
        .unwrap_or(0.0);
    let uptime_seconds = section(text, "UPTIME")
        .split_whitespace()
        .next()
        .and_then(|value| value.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let mut network_receive_bytes = 0;
    let mut network_transmit_bytes = 0;
    for line in section(text, "NETWORK").lines() {
        let Some((interface, values)) = line.split_once(':') else {
            continue;
        };
        if interface.trim() == "lo" {
            continue;
        }
        let values = values.split_whitespace().collect::<Vec<_>>();
        network_receive_bytes += values
            .first()
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        network_transmit_bytes += values
            .get(8)
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
    }
    let processes = section(text, "PROCESSES")
        .lines()
        .skip(1)
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let name = fields.next()?.to_owned();
            let cpu_percent = fields.next()?.parse().ok()?;
            let memory_bytes = fields.next()?.parse::<u64>().ok()? * 1024;
            Some(ProcessMetric {
                name,
                cpu_percent,
                memory_bytes,
            })
        })
        .take(12)
        .collect();
    let mounts = section(text, "MOUNTS")
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            if fields.len() < 6 {
                return None;
            }
            let total = fields[1].parse::<u64>().ok()? * 1024;
            let available = fields[3].parse::<u64>().ok()? * 1024;
            let percent = fields[4].trim_end_matches('%').parse().ok()?;
            Some(MountMetric {
                path: fields[5..].join(" "),
                available,
                total,
                percent,
            })
        })
        .take(12)
        .collect();
    Ok(SystemMetrics {
        hostname: section(text, "HOST").trim().to_owned(),
        system: section(text, "SYSTEM").trim().to_owned(),
        cpu_percent,
        memory_percent: percent(memory_used, memory_total),
        memory_used,
        memory_total,
        load_average: [
            loads.first().copied().unwrap_or(0.0),
            loads.get(1).copied().unwrap_or(0.0),
            loads.get(2).copied().unwrap_or(0.0),
        ],
        disk_percent,
        disk_used,
        disk_total,
        uptime_seconds,
        swap_percent: percent(swap_used, swap_total),
        swap_used,
        swap_total,
        network_receive_bytes,
        network_transmit_bytes,
        processes,
        mounts,
    })
}

fn percent(used: u64, total: u64) -> f32 {
    if total == 0 {
        0.0
    } else {
        used as f32 / total as f32 * 100.0
    }
}

#[cfg(test)]
mod metrics_tests {
    use super::*;

    #[test]
    fn parses_linux_resource_metrics() {
        let text = "\u{1e}HOST\nserver\n\u{1e}SYSTEM\nLinux 6.1 x86_64\n\u{1e}CPU\ncpu 100 0 100 700 100 0 0 0 0 0\n\u{1e}MEMORY\nMemTotal: 1000 kB\nMemAvailable: 250 kB\nSwapTotal: 500 kB\nSwapFree: 250 kB\n\u{1e}LOAD\n0.10 0.20 0.30 1/100 1\n\u{1e}DISK\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/root 1000 250 750 25% /\n\u{1e}MOUNTS\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/root 1000 250 750 25% /\n\u{1e}UPTIME\n3600.50 0.00\n\u{1e}NETWORK\neth0: 1024 0 0 0 0 0 0 0 2048 0 0 0 0 0 0 0\n\u{1e}PROCESSES\nCOMMAND %CPU RSS\nserver 12.5 128\n";
        let metrics = parse_metrics(text, Some((900, 700))).unwrap();
        assert_eq!(metrics.hostname, "server");
        assert_eq!(metrics.cpu_percent, Some(0.0));
        assert_eq!(metrics.memory_percent, 75.0);
        assert_eq!(metrics.disk_used, 250 * 1024);
        assert_eq!(metrics.uptime_seconds, 3600);
        assert_eq!(metrics.swap_percent, 50.0);
        assert_eq!(metrics.network_receive_bytes, 1024);
        assert_eq!(metrics.processes[0].name, "server");
        assert_eq!(metrics.mounts[0].path, "/");
        let busy = text.replace("cpu 100 0 100 700", "cpu 150 0 100 700");
        let busy_percent = parse_metrics(&busy, Some((900, 700)))
            .unwrap()
            .cpu_percent
            .unwrap();
        assert!((busy_percent - 100.0 / 3.0).abs() < 0.001);
    }
}

async fn read_terminal(
    id: String,
    mut terminal: ChannelReadHalf,
    events: broadcast::Sender<SessionEvent>,
) {
    const MAX_BATCH_BYTES: usize = 64 * 1024;
    const COALESCE_WINDOW: Duration = Duration::from_millis(8);

    let mut pending: Vec<u8> = Vec::new();
    let mut deadline: Option<tokio::time::Instant> = None;

    let flush = |pending: &mut Vec<u8>, deadline: &mut Option<tokio::time::Instant>| {
        if !pending.is_empty() {
            let chunk = std::mem::take(pending);
            let _ = events.send(SessionEvent::Output {
                session_id: id.clone(),
                data: BASE64.encode(chunk),
            });
        }
        *deadline = None;
    };

    loop {
        let msg = if let Some(target_time) = deadline {
            tokio::select! {
                biased;
                msg = terminal.wait() => msg,
                _ = tokio::time::sleep_until(target_time) => {
                    flush(&mut pending, &mut deadline);
                    continue;
                }
            }
        } else {
            terminal.wait().await
        };

        match msg {
            Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                if pending.is_empty() && data.len() < 256 {
                    let _ = events.send(SessionEvent::Output {
                        session_id: id.clone(),
                        data: BASE64.encode(&data),
                    });
                    continue;
                }
                pending.extend_from_slice(&data);
                if pending.len() >= MAX_BATCH_BYTES {
                    flush(&mut pending, &mut deadline);
                } else if deadline.is_none() {
                    deadline = Some(tokio::time::Instant::now() + COALESCE_WINDOW);
                }
            }
            Some(ChannelMsg::Eof) | Some(ChannelMsg::Close) | None => {
                flush(&mut pending, &mut deadline);
                emit(
                    &events,
                    &id,
                    SessionStatus::Closed,
                    Some("远端会话已关闭".into()),
                );
                break;
            }
            _ => {}
        }
    }
}

fn emit(
    events: &broadcast::Sender<SessionEvent>,
    id: &str,
    status: SessionStatus,
    message: Option<String>,
) {
    let _ = events.send(SessionEvent::Status {
        session_id: id.to_owned(),
        status,
        message,
    });
}

fn public_key_openssh(key: &PublicKey) -> Result<String, AppError> {
    key.to_openssh()
        .map_err(|error| AppError::Ssh(format!("主机密钥格式错误：{error}")))
}

pub fn host_key_fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

pub async fn discover_host_key(host: &str, port: u16) -> Result<HostKeyInfo, AppError> {
    let timeout = Duration::from_secs(12);
    let stream = route::first_stream(host, port, timeout).await?;
    let (verify, presented) = oneshot::channel();
    let handler = ClientHandler {
        agent: None,
        pinned: None,
        verify: Some(verify),
        forwarded: ForwardedRegistry::default(),
    };
    let connection = client::connect_stream(Arc::default(), stream, handler);
    tokio::select! {
        result = connection => Err(result.err().unwrap_or(AppError::HostKeyUnknown)),
        key = presented => Ok(key.map_err(|_| AppError::HostKeyUnknown)?.0),
        _ = tokio::time::sleep(timeout) => Err(AppError::Ssh("读取主机密钥超时".into())),
    }
}

fn host_key_info(key: &PublicKey, actual: &str) -> HostKeyInfo {
    HostKeyInfo {
        code: "host_key_confirmation",
        algorithm: key.algorithm().to_string(),
        fingerprint: host_key_fingerprint(key),
        host_key: actual.to_owned(),
        changed: false,
        previous_fingerprint: None,
    }
}

pub(crate) fn load_private_key(
    path: &str,
    passphrase: Option<&str>,
) -> Result<russh::keys::PrivateKey, AppError> {
    let normalized = passphrase.filter(|value| !value.is_empty());
    russh::keys::load_secret_key(path, normalized).map_err(|error| match error {
        russh::keys::Error::KeyIsEncrypted
        | russh::keys::Error::SshKey(ssh_key::Error::Encrypted) => AppError::PassphraseRequired,
        russh::keys::Error::IO(io_err) => {
            AppError::Credential(format!("私钥读取失败：{io_err}"))
        }
        other if normalized.is_some() => match other {
            russh::keys::Error::SshKey(
                ssh_key::Error::Crypto
                | ssh_key::Error::FormatEncoding
                | ssh_key::Error::Encoding(_),
            )
            | russh::keys::Error::Unpad(_)
            | russh::keys::Error::Pad(_)
            | russh::keys::Error::Pkcs8(_)
            | russh::keys::Error::KeyIsCorrupt => AppError::PassphraseInvalid,
            _ => AppError::Credential(format!("私钥读取失败：{other}")),
        },
        other => AppError::Credential(format!("私钥读取失败：{other}")),
    })
}

pub(crate) fn validate_remote_path(path: &str) -> Result<(), AppError> {
    if path.is_empty() || path.contains('\0') || path.split('/').any(|part| part == "..") {
        return Err(AppError::Validation("远端路径无效".into()));
    }
    Ok(())
}

async fn delete_dir_recursive(sftp: &SftpSession, path: &str) -> Result<(), AppError> {
    let mut stack = vec![(path.to_owned(), false)];
    while let Some((current, visited)) = stack.pop() {
        if visited {
            sftp.remove_dir(&current).await?;
            continue;
        }
        stack.push((current.clone(), true));
        for entry in sftp.read_dir(&current).await? {
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let child = entry.path();
            if entry.file_type().is_dir() {
                stack.push((child, false));
            } else {
                sftp.remove_file(&child).await?;
            }
        }
    }
    Ok(())
}

fn safe_local_file(path: &str) -> Result<PathBuf, AppError> {
    let path = PathBuf::from(path);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| AppError::Validation("本地文件路径无效".into()))?;
    if name == "." || name == ".." || path.parent().is_none() {
        return Err(AppError::Validation("本地文件路径无效".into()));
    }
    let parent = path.parent().expect("已检查父目录");
    if !parent.is_dir() {
        return Err(AppError::Validation("本地目标目录不存在".into()));
    }
    if path.symlink_metadata().is_ok() {
        return Err(AppError::Validation("本地目标已存在，未执行覆盖".into()));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_remote_traversal() {
        assert!(validate_remote_path("/etc/../shadow").is_err());
        assert!(validate_remote_path("/var/log").is_ok());
    }

    #[test]
    fn rejects_existing_local_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("existing.txt");
        std::fs::write(&path, "preserve").unwrap();
        assert!(safe_local_file(path.to_str().unwrap()).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "preserve");
    }

    #[test]
    fn loads_encrypted_and_unencrypted_private_keys() {
        let directory = tempfile::tempdir().unwrap();
        let raw_key =
            russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
                .unwrap();

        let plain_path = directory.path().join("id_ed25519_plain");
        let plain_pem = raw_key.to_openssh(ssh_key::LineEnding::LF).unwrap();
        std::fs::write(&plain_path, &*plain_pem).unwrap();
        assert!(load_private_key(plain_path.to_str().unwrap(), None).is_ok());

        let encrypted_key = raw_key.encrypt(&mut rand::rng(), "vault-pass-123").unwrap();
        let encrypted_path = directory.path().join("id_ed25519_enc");
        let encrypted_pem = encrypted_key.to_openssh(ssh_key::LineEnding::LF).unwrap();
        std::fs::write(&encrypted_path, &*encrypted_pem).unwrap();

        assert!(matches!(
            load_private_key(encrypted_path.to_str().unwrap(), None),
            Err(AppError::PassphraseRequired)
        ));
        assert!(matches!(
            load_private_key(encrypted_path.to_str().unwrap(), Some("")),
            Err(AppError::PassphraseRequired)
        ));
        assert!(matches!(
            load_private_key(encrypted_path.to_str().unwrap(), Some("wrong-pass")),
            Err(AppError::PassphraseInvalid)
        ));
        let loaded = load_private_key(encrypted_path.to_str().unwrap(), Some("vault-pass-123"));
        assert!(loaded.is_ok());
        assert_eq!(loaded.unwrap().public_key(), raw_key.public_key());
    }
}
