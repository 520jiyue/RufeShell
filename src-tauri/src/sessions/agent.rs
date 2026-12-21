use crate::domain::AppError;
use russh::{
    client,
    keys::agent::{
        client::{AgentClient, AgentStream},
        AgentSessionBinding,
    },
    Channel, ChannelOpenFailure,
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{copy_bidirectional, AsyncRead, AsyncWrite},
    sync::{watch, Semaphore},
    time::timeout,
};

const MAX_AGENT_CHANNELS: usize = 32;

type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;
pub(super) type Grant = watch::Sender<Access>;
pub(super) type Permission = watch::Receiver<Access>;

#[derive(Clone)]
pub(super) enum Access {
    Pending,
    Active(AgentSessionBinding, PathBuf, Arc<Semaphore>),
    Revoked,
}

pub(super) fn pending() -> Grant {
    watch::channel(Access::Pending).0
}

pub(super) fn revoke(agent: &Option<(String, Grant)>, profile_id: &str) {
    if let Some((owner, grant)) = agent {
        if owner == profile_id {
            grant.send_replace(Access::Revoked);
        }
    }
}

#[cfg(not(test))]
pub(super) fn system_path() -> Result<PathBuf, AppError> {
    #[cfg(windows)]
    return Ok(PathBuf::from(r"\\.\pipe\openssh-ssh-agent"));
    #[cfg(unix)]
    std::env::var_os("SSH_AUTH_SOCK")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or(AppError::AgentUnavailable)
}

async fn local_agent(path: &Path) -> Result<Agent, AppError> {
    #[cfg(windows)]
    let connection = AgentClient::connect_named_pipe(path);
    #[cfg(unix)]
    let connection = AgentClient::connect_uds(path);
    timeout(Duration::from_secs(3), connection)
        .await
        .map_err(|_| AppError::AgentUnavailable)?
        .map(|client| client.dynamic())
        .map_err(|_| AppError::AgentUnavailable)
}

async fn bind(binding: &AgentSessionBinding, path: &Path) -> Result<Agent, AppError> {
    let mut agent = local_agent(path).await?;
    // Bind the forwarding destination before requesting identities or relaying traffic.
    // Older system agents answer with SSH_AGENT_FAILURE for this extension.
    match timeout(Duration::from_secs(3), agent.bind_session(binding, true)).await {
        Ok(Ok(())) | Ok(Err(russh::keys::Error::AgentFailure)) => Ok(agent),
        _ => Err(AppError::AgentUnavailable),
    }
}

pub(super) async fn request(
    handle: &super::ClientHandle,
    terminal: &mut Channel<client::Msg>,
    grant: &Grant,
    path: PathBuf,
) -> Result<(), AppError> {
    let mut permission = grant.subscribe();
    if !matches!(*permission.borrow(), Access::Pending) {
        return Err(AppError::ConnectionCancelled);
    }
    let binding = handle
        .agent_session_binding()
        .ok_or(AppError::AgentUnavailable)?;
    tokio::select! {
        biased;
        _ = permission.changed() => return Err(AppError::ConnectionCancelled),
        result = async {
            drop(bind(binding, &path).await?);
            terminal.agent_forward(true).await?;
            super::wait_for_request(terminal, "SSH Agent").await.map_err(|_| AppError::AgentRejected)
        } => result?,
    }
    if !grant.send_if_modified(|access| {
        if !matches!(access, Access::Pending) {
            return false;
        }
        *access = Access::Active(binding.clone(), path, Arc::new(Semaphore::new(MAX_AGENT_CHANNELS)));
        true
    }) {
        return Err(AppError::ConnectionCancelled);
    }
    Ok(())
}

async fn relay<R, L>(mut remote: R, mut local: L, mut permission: Permission)
where
    R: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    L: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    tokio::select! {
        biased;
        _ = permission.changed() => (),
        _ = copy_bidirectional(&mut remote, &mut local) => (),
    }
}

pub(super) async fn accept(
    permission: Option<&Permission>,
    channel: Channel<client::Msg>,
    reply: client::ChannelOpenHandle,
) {
    let Some(mut permission) = permission.cloned() else {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        return;
    };
    let Access::Active(binding, path, channels) = permission.borrow_and_update().clone() else {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        return;
    };
    let Ok(permit) = channels.try_acquire_owned() else {
        reply.reject(ChannelOpenFailure::ResourceShortage).await;
        return;
    };
    tokio::spawn(async move {
        let _permit = permit;
        let agent = tokio::select! {
            biased;
            _ = permission.changed() => {
                reply.reject(ChannelOpenFailure::AdministrativelyProhibited).await;
                return;
            }
            result = bind(&binding, &path) => result,
        };
        let Ok(agent) = agent else {
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return;
        };
        if permission.has_changed().unwrap_or(true) {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return;
        }
        reply.accept().await;
        relay(channel.into_stream(), agent.into_inner(), permission).await;
    });
}

#[cfg(test)]
mod tests;
