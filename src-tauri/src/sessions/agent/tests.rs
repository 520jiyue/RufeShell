// The Tauri build script links the Common Controls v6 manifest only into app binaries.
#[cfg(all(windows, target_env = "msvc"))]
#[link(name = "resource")]
extern "C" {}

use super::*;
use crate::{
    domain::{AuthKind, ConnectionDraft, ConnectionProfile},
    sessions::{ConnectionAttempt, RouteHop, RouteOptions, SessionManager},
    HostKeyStore,
};
use russh::{
    server::{self, Auth, ChannelOpenHandle, Msg, Session},
    ChannelId, Pty,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
};

struct TestServer {
    approve: bool,
    requests: Arc<AtomicUsize>,
    terminal: Option<Channel<Msg>>,
    target: Option<u16>,
}

impl server::Handler for TestServer {
    type Error = anyhow::Error;
    async fn auth_password(&mut self, _: &str, _: &str) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn auth_keyboard_interactive(
        &mut self,
        _: &str,
        _: &str,
        _: Option<server::Response<'_>>,
    ) -> Result<Auth, Self::Error> {
        Ok(Auth::Accept)
    }

    async fn data(
        &mut self,
        id: ChannelId,
        bytes: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self
            .terminal
            .as_ref()
            .is_some_and(|channel| channel.id() == id)
        {
            session.data(id, bytes.to_vec())?;
        }
        Ok(())
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        self.terminal = Some(channel);
        reply.accept().await;
        Ok(())
    }
    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }
    async fn agent_request(
        &mut self,
        channel: ChannelId,
        _: &mut Session,
    ) -> Result<bool, Self::Error> {
        assert_eq!(self.terminal.as_ref().unwrap().id(), channel);
        self.requests.fetch_add(1, Ordering::SeqCst);
        Ok(self.approve)
    }
    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }
    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        _: &str,
        port: u32,
        _: &str,
        _: u32,
        reply: ChannelOpenHandle,
        _: &mut Session,
    ) -> Result<(), Self::Error> {
        let target = self.target.unwrap();
        assert_eq!(port, u32::from(target));
        let mut stream = TcpStream::connect(("127.0.0.1", target)).await?;
        reply.accept().await;
        tokio::spawn(async move {
            let _ = copy_bidirectional(&mut channel.into_stream(), &mut stream).await;
        });
        Ok(())
    }
}

async fn host(
    id: &str,
    approve: bool,
    target: Option<u16>,
) -> (
    RouteHop,
    oneshot::Receiver<server::Handle>,
    Arc<AtomicUsize>,
) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let public = key.public_key().to_openssh().unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let handler = TestServer {
        approve,
        requests: requests.clone(),
        terminal: None,
        target,
    };
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let config = Arc::new(server::Config {
            keys: vec![key],
            ..Default::default()
        });
        let (socket, _) = listener.accept().await.unwrap();
        let session = server::run_stream(config, socket, handler).await.unwrap();
        let _ = tx.send(session.handle());
        let _ = session.await;
    });
    let hop = RouteHop {
        profile: ConnectionProfile::with_id(
            id.into(),
            ConnectionDraft {
                name: id.into(),
                host: "127.0.0.1".into(),
                port,
                username: "sample".into(),
                auth: AuthKind::Password,
                private_key_path: None,
            },
        )
        .unwrap(),
        secret: Some("fixture".into()),
        expected_host_key: Some(public),
        host_key_alias: None,
        proxy: None,
    };
    (hop, rx, requests)
}

// A synthetic agent implements only session binding and an empty identity list.
async fn serve_agent(mut socket: impl AsyncRead + AsyncWrite + Unpin) {
    let size = socket.read_u32().await.unwrap();
    assert!(size < 4096);
    let mut binding = vec![0; size as usize];
    socket.read_exact(&mut binding).await.unwrap();
    assert!(binding.starts_with(b"\x1b\0\0\0\x18session-bind@openssh.com"));
    assert_eq!(binding.last(), Some(&1));
    socket.write_all(&[0, 0, 0, 1, 6]).await.unwrap();
    // Preflight connections close immediately after binding.
    if socket.read_u32().await.is_ok() {
        assert_eq!(socket.read_u8().await.unwrap(), 11);
        socket
            .write_all(&[0, 0, 0, 5, 12, 0, 0, 0, 0])
            .await
            .unwrap();
        assert!(socket.read_u8().await.is_err());
    }
}

fn endpoint(dir: &Path) -> PathBuf {
    #[cfg(windows)]
    return PathBuf::from(format!(
        r"\\.\pipe\rufeshell-test-{}",
        dir.file_name().unwrap().to_string_lossy()
    ));
    #[cfg(unix)]
    dir.join("agent.sock")
}

fn start_agent(path: PathBuf, count: usize) -> tokio::task::JoinHandle<()> {
    #[cfg(windows)]
    let mut listener = tokio::net::windows::named_pipe::ServerOptions::new()
        .first_pipe_instance(true)
        .create(&path)
        .unwrap();
    #[cfg(unix)]
    let listener = tokio::net::UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        let mut tasks = Vec::new();
        for _ in 0..count {
            #[cfg(windows)]
            let socket = {
                listener.connect().await.unwrap();
                let next = tokio::net::windows::named_pipe::ServerOptions::new()
                    .create(&path)
                    .unwrap();
                std::mem::replace(&mut listener, next)
            };
            #[cfg(unix)]
            let socket = listener.accept().await.unwrap().0;
            tasks.push(tokio::spawn(serve_agent(socket)));
        }
        for task in tasks {
            task.await.unwrap();
        }
    })
}

fn enabled() -> RouteOptions {
    RouteOptions {
        agent_forward: true,
        ..Default::default()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tauri_saved_sessions_receive_ordered_input_and_revoke_agent_on_save() {
    use crate::{AppState, SessionEvent, Store, WorkbenchState, WorkbenchStore};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use serde_json::json;
    use tauri::{
        ipc::{CallbackFn, InvokeBody},
        test,
        webview::InvokeRequest,
    };

    let dir = tempfile::tempdir().unwrap();
    let path = endpoint(dir.path());
    let agent = start_agent(path.clone(), 2);
    let mut manager = SessionManager::new();
    manager.agent_path = Some(path);
    let sessions = Arc::new(manager);
    let store = Store::open(dir.path().into()).unwrap();
    let host_keys = Arc::new(HostKeyStore::open(dir.path().into()).unwrap());
    let (first, server, requests) = host("alpha", true, None).await;
    let (second, _, other_requests) = host("beta", true, None).await;
    for mut hop in [first, second] {
        hop.profile.auth = AuthKind::KeyboardInteractive;
        host_keys
            .save(
                &hop.profile.host,
                hop.profile.port,
                hop.expected_host_key.as_ref().unwrap(),
            )
            .unwrap();
        store.upsert(hop.profile).unwrap();
    }
    let app = test::mock_builder()
        .manage(AppState {
            store,
            workbench: WorkbenchStore::open(dir.path().into()).unwrap(),
            host_keys,
            sessions: sessions.clone(),
            attempts: Default::default(),
            local_pty: Default::default(),
            transfers: Default::default(),
            forwards: Default::default(),
            tray_items: Default::default(),
            instance_guard: Default::default(),
        })
        .invoke_handler(tauri::generate_handler![
            crate::save_workbench_state,
            crate::load_workbench_state,
            crate::update_connection,
            crate::connect_saved,
            crate::terminal_input,
            crate::disconnect
        ])
        .build(test::mock_context(test::noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let invoke = |cmd: &str, body| {
        test::get_ipc_response(
            &window,
            InvokeRequest {
                cmd: cmd.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: InvokeBody::Json(body),
                headers: Default::default(),
                invoke_key: test::INVOKE_KEY.into(),
            },
        )
    };
    let mut wb = WorkbenchState::default();
    wb.connection_meta
        .entry("alpha".into())
        .or_default()
        .agent_forward = true;
    invoke("save_workbench_state", json!({"workbenchState":wb})).unwrap();
    let mut targets = Vec::new();
    for profile in ["alpha", "beta"] {
        let payload = json!({
            "profileId": profile,
            "timeoutSecs": 5,
            "attemptId": profile,
            "challenges": "__CHANNEL__:9",
        });
        let id = invoke("connect_saved", payload)
            .unwrap()
            .deserialize::<String>()
            .unwrap();
        let events = sessions.subscribe_events(&id).unwrap();
        targets.push((id, events));
    }
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    assert_eq!(other_requests.load(Ordering::SeqCst), 0);
    let server = server.await.unwrap();
    let socket = timeout(Duration::from_secs(3), server.channel_open_agent())
        .await
        .unwrap()
        .unwrap();
    let mut client = AgentClient::connect(socket.into_stream());
    assert!(client.request_identities().await.unwrap().is_empty());
    wb.connection_meta.get_mut("alpha").unwrap().agent_forward = false;
    invoke("save_workbench_state", json!({"workbenchState":wb})).unwrap();
    timeout(Duration::from_secs(3), agent)
        .await
        .unwrap()
        .unwrap();
    assert!(server.channel_open_agent().await.is_err());
    for data in ["hostname\r", "a", "b", "\u{1b}[A", "测试", "\r"] {
        for (id, _) in &targets {
            invoke("terminal_input", json!({"sessionId":id, "data":data})).unwrap();
        }
    }
    for (id, mut events) in targets {
        let expected = "hostname\rab\u{1b}[A测试\r".as_bytes();
        let mut echoed = Vec::new();
        timeout(Duration::from_secs(3), async {
            while echoed.len() < expected.len() {
                if let SessionEvent::Output { data, .. } = events.recv().await.unwrap() {
                    echoed.extend(STANDARD.decode(data).unwrap());
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(echoed, expected);
        invoke("disconnect", json!({"sessionId":id})).unwrap();
        let err = invoke("terminal_input", json!({"sessionId":id, "data":"ignored"}))
            .err()
            .unwrap();
        assert_eq!(err["code"], "session_not_found");
    }

    wb.connection_meta.get_mut("alpha").unwrap().agent_forward = true;
    invoke("save_workbench_state", json!({"workbenchState":wb})).unwrap();
    let changed = json!({"id":"alpha", "draft": {
        "name":"alpha", "host":"changed.invalid", "port":22,
        "username":"sample", "auth":"keyboard_interactive"
    }});
    invoke("update_connection", changed).unwrap();
    let saved = invoke("load_workbench_state", json!({}))
        .unwrap()
        .deserialize::<WorkbenchState>()
        .unwrap();
    assert!(!saved.connection_meta["alpha"].agent_forward);
}

#[tokio::test]
async fn only_authorized_target_can_open_parallel_channels_until_revoked_or_disconnected() {
    for revoke in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = endpoint(dir.path());
        let agent = start_agent(path.clone(), 3);
        let mut manager = SessionManager::new();
        manager.agent_path = Some(path);
        let (target, server, requests) = host("app", true, None).await;
        let (jump, gateway, jump_requests) = host("gateway", true, Some(target.profile.port)).await;
        let id = manager
            .connect_with_options(vec![jump, target], 5, None, enabled())
            .await
            .unwrap();
        let server = server.await.unwrap();
        let gateway = gateway.await.unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        assert_eq!(jump_requests.load(Ordering::SeqCst), 0);
        let (other, other_server, other_requests) = host("other", true, None).await;
        let other_id = manager.connect_route(vec![other], 5, None).await.unwrap();
        let other_server = other_server.await.unwrap();
        assert_eq!(other_requests.load(Ordering::SeqCst), 0);
        timeout(Duration::from_secs(5), async {
            assert!(gateway.channel_open_agent().await.is_err());
            assert!(other_server.channel_open_agent().await.is_err());
            manager.revoke_agent("other");
            let (first, second) =
                tokio::try_join!(server.channel_open_agent(), server.channel_open_agent()).unwrap();
            let mut first = AgentClient::connect(first.into_stream());
            let mut second = AgentClient::connect(second.into_stream());
            let (a, b) =
                tokio::try_join!(first.request_identities(), second.request_identities()).unwrap();
            assert!(a.is_empty() && b.is_empty());
            if revoke {
                manager.revoke_agent("app");
                assert!(server.channel_open_agent().await.is_err());
                assert!(manager.status(&id).is_ok());
            } else {
                manager.disconnect(&id).await.unwrap();
            }
            agent.await.unwrap();
            assert!(first.request_identities().await.is_err());
            assert!(second.request_identities().await.is_err());
        })
        .await
        .expect("agent channels and local sockets must close");
        if revoke {
            manager.disconnect(&id).await.unwrap();
        }
        manager.disconnect(&other_id).await.unwrap();
    }
}

#[tokio::test]
async fn agent_unavailable_rejected_or_revoked_while_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let path = endpoint(dir.path());
    let mut manager = SessionManager::new();
    manager.agent_path = Some(path.clone());
    let (target, _, requests) = host("app", true, None).await;
    let error = manager
        .connect_with_options(vec![target], 5, None, enabled())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::AgentUnavailable));
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    let (target, _, requests) = host("app", true, None).await;
    let keys = Arc::new(HostKeyStore::open(dir.path().into()).unwrap());
    let mut attempt = ConnectionAttempt::new(tauri::ipc::Channel::new(|_| Ok(())), keys);
    attempt.allow_agent("app");
    attempt.revoke_agent("app");
    let error = manager
        .connect_with_options(vec![target], 5, Some(&attempt), enabled())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::ConnectionCancelled));
    assert_eq!(requests.load(Ordering::SeqCst), 0);

    let agent = start_agent(path, 1);
    let (target, _, requests) = host("app", false, None).await;
    let error = manager
        .connect_with_options(vec![target], 5, None, enabled())
        .await
        .unwrap_err();
    assert!(matches!(error, AppError::AgentRejected));
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    timeout(Duration::from_secs(3), agent)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tauri_connection_save_update_delete_and_export_are_atomic() {
    use crate::{AppState, ConnectionProfile, Store, WorkbenchState, WorkbenchStore};
    use serde_json::json;
    use tauri::{
        ipc::{CallbackFn, InvokeBody},
        test,
        webview::InvokeRequest,
    };

    let dir = tempfile::tempdir().unwrap();
    let app = test::mock_builder()
        .manage(AppState {
            store: Store::open(dir.path().into()).unwrap(),
            workbench: WorkbenchStore::open(dir.path().into()).unwrap(),
            host_keys: Arc::new(HostKeyStore::open(dir.path().into()).unwrap()),
            sessions: Arc::new(SessionManager::new()),
            attempts: Default::default(),
            local_pty: Default::default(),
            transfers: Default::default(),
            forwards: Default::default(),
            tray_items: Default::default(),
            instance_guard: Default::default(),
        })
        .invoke_handler(tauri::generate_handler![
            crate::list_connections,
            crate::save_connection,
            crate::update_connection,
            crate::delete_connection,
            crate::export_connections,
            crate::load_workbench_state
        ])
        .build(test::mock_context(test::noop_assets()))
        .unwrap();
    let window = tauri::WebviewWindowBuilder::new(&app, "main", Default::default())
        .build()
        .unwrap();
    let invoke = |cmd: &str, body| {
        test::get_ipc_response(
            &window,
            InvokeRequest {
                cmd: cmd.into(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: if cfg!(windows) {
                    "http://tauri.localhost"
                } else {
                    "tauri://localhost"
                }
                .parse()
                .unwrap(),
                body: InvokeBody::Json(body),
                headers: Default::default(),
                invoke_key: test::INVOKE_KEY.into(),
            },
        )
    };

    // 1. Saving a connection with a dangling jump ID or invalid proxy must fail without writing anything.
    let bad_route = json!({
        "draft": {
            "name": "Orphan Target",
            "host": "target.invalid",
            "port": 22,
            "username": "ops",
            "auth": "keyboard_interactive",
            "private_key_path": null
        },
        "password": null,
        "meta": {
            "jump_profile_ids": ["non-existent-jump"],
            "agent_forward": false,
            "proxy": null
        },
        "proxyPassword": null
    });
    let err = invoke("save_connection", bad_route).err().unwrap();
    assert_eq!(err["code"], "invalid_route");

    let bad_proxy = json!({
        "draft": {
            "name": "Bad Proxy",
            "host": "target.invalid",
            "port": 22,
            "username": "ops",
            "auth": "keyboard_interactive",
            "private_key_path": null
        },
        "password": null,
        "meta": {
            "jump_profile_ids": [],
            "agent_forward": false,
            "proxy": { "kind": "http", "host": "proxy.invalid", "port": 0, "username": "" }
        },
        "proxyPassword": null
    });
    let err = invoke("save_connection", bad_proxy).err().unwrap();
    assert_eq!(err["code"], "validation");

    let profiles = invoke("list_connections", json!({}))
        .unwrap()
        .deserialize::<Vec<ConnectionProfile>>()
        .unwrap();
    assert!(profiles.is_empty(), "failed saves must not leave orphan profiles");
    let wb = invoke("load_workbench_state", json!({}))
        .unwrap()
        .deserialize::<WorkbenchState>()
        .unwrap();
    assert!(wb.connection_meta.is_empty());

    // 2. Atomically save Bastion and Target referencing Bastion + upstream proxy.
    let bastion = invoke(
        "save_connection",
        json!({
            "draft": {
                "name": "Bastion",
                "host": "bastion.invalid",
                "port": 22,
                "username": "ops",
                "auth": "keyboard_interactive",
                "private_key_path": null
            },
            "password": null,
            "meta": {
                "group": "Infra",
                "jump_profile_ids": [],
                "agent_forward": false,
                "proxy": null
            },
            "proxyPassword": null
        }),
    )
    .unwrap()
    .deserialize::<ConnectionProfile>()
    .unwrap();

    let target = invoke(
        "save_connection",
        json!({
            "draft": {
                "name": "Prod API",
                "host": "api.internal",
                "port": 22,
                "username": "deploy",
                "auth": "keyboard_interactive",
                "private_key_path": null
            },
            "password": null,
            "meta": {
                "group": "Prod",
                "jump_profile_ids": [bastion.id],
                "host_key_alias": "prod-api-key",
                "agent_forward": false,
                "proxy": { "kind": "socks5", "host": "127.0.0.1", "port": 1080, "username": "" }
            },
            "proxyPassword": null
        }),
    )
    .unwrap()
    .deserialize::<ConnectionProfile>()
    .unwrap();

    let wb = invoke("load_workbench_state", json!({}))
        .unwrap()
        .deserialize::<WorkbenchState>()
        .unwrap();
    assert_eq!(
        wb.connection_meta[&target.id].jump_profile_ids,
        vec![bastion.id.clone()]
    );
    assert_eq!(
        wb.connection_meta[&target.id].proxy.as_ref().unwrap().port,
        1080
    );

    // 3. Updating Bastion to create an indirect cycle (Bastion -> Target -> Bastion) must be rejected atomically.
    let cycle_err = invoke(
        "update_connection",
        json!({
            "id": bastion.id,
            "draft": {
                "name": "Bastion Renamed",
                "host": "bastion.invalid",
                "port": 22,
                "username": "ops",
                "auth": "keyboard_interactive",
                "private_key_path": null
            },
            "password": null,
            "meta": {
                "group": "Infra",
                "jump_profile_ids": [target.id],
                "agent_forward": false,
                "proxy": null
            },
            "proxyPassword": null
        }),
    )
    .err()
    .unwrap();
    assert_eq!(cycle_err["code"], "invalid_route");
    let profiles = invoke("list_connections", json!({}))
        .unwrap()
        .deserialize::<Vec<ConnectionProfile>>()
        .unwrap();
    assert_eq!(
        profiles.iter().find(|p| p.id == bastion.id).unwrap().name,
        "Bastion"
    );

    // 4. Deleting Bastion and exporting must return a clear error naming "Prod API" without writing a broken bundle.
    invoke("delete_connection", json!({ "id": bastion.id })).unwrap();
    let export_path = dir.path().join("export.json");
    let export_err = invoke(
        "export_connections",
        json!({ "path": export_path.to_string_lossy() }),
    )
    .err()
    .unwrap();
    assert_eq!(export_err["code"], "validation");
    assert!(export_err["detail"]
        .as_str()
        .unwrap_or("")
        .contains("Prod API"));
    assert!(!export_path.exists());
}
