use crate::domain::AppError;
use russh::{
    client,
    keys::agent::{
        client::{AgentClient, AgentStream},
        AgentSessionBinding,
    },
    Channel, ChannelOpenFailure,
};
use std::time::Duration;
use tokio::{io::copy_bidirectional, sync::watch, time::timeout};

type Agent = AgentClient<Box<dyn AgentStream + Send + Unpin>>;
pub(super) type Grant = watch::Sender<Option<AgentSessionBinding>>;
pub(super) type Permission = watch::Receiver<Option<AgentSessionBinding>>;

async fn local_agent() -> Result<Agent, AppError> {
    #[cfg(windows)]
    let connection = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent");
    #[cfg(unix)]
    let connection = AgentClient::connect_env();
    timeout(Duration::from_secs(3), connection)
        .await
        .map_err(|_| AppError::Credential("SSH Agent timeout".into()))?
        .map(|client| client.dynamic())
        .map_err(|e| AppError::Credential(format!("SSH Agent · {e}")))
}

async fn bind(binding: &AgentSessionBinding) -> Result<Agent, AppError> {
    let mut agent = local_agent().await?;
    // Bind the forwarding destination before requesting identities or relaying traffic.
    // Older system agents answer with SSH_AGENT_FAILURE for this extension.
    match timeout(Duration::from_secs(3), agent.bind_session(binding, true)).await {
        Ok(Ok(())) | Ok(Err(russh::keys::Error::AgentFailure)) => Ok(agent),
        Ok(Err(err)) => Err(AppError::Credential(format!("SSH Agent · {err}"))),
        Err(_) => Err(AppError::Credential(
            "SSH Agent session binding timeout".into(),
        )),
    }
}

pub(super) async fn request(
    handle: &super::ClientHandle,
    terminal: &mut Channel<client::Msg>,
    grant: &Grant,
) -> Result<(), AppError> {
    let binding = handle
        .agent_session_binding()
        .ok_or_else(|| AppError::Ssh("SSH Agent session binding unavailable".into()))?;
    drop(bind(binding).await?);
    terminal.agent_forward(true).await?;
    super::wait_for_request(terminal, "SSH Agent").await?;
    grant.send_replace(Some(binding.clone()));
    Ok(())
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
    let Some(binding) = permission.borrow_and_update().clone() else {
        reply
            .reject(ChannelOpenFailure::AdministrativelyProhibited)
            .await;
        return;
    };
    tokio::spawn(async move {
        let Ok(agent) = bind(&binding).await else {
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
        let mut remote = channel.into_stream();
        let mut local = agent.into_inner();
        tokio::select! {
            biased;
            _ = permission.changed() => (),
            _ = copy_bidirectional(&mut remote, &mut local) => (),
        }
    });
}
