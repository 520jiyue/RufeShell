use std::{collections::HashMap, net::SocketAddr, sync::{Arc, Mutex as StdMutex}, time::Duration};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use finalpowershell_lib::{
    discover_remote_host_key, host_key_fingerprint, ConnectionProfile, SessionEvent, SessionManager,
    sessions::{AuthReply, ConnectionAttempt, RouteHop}, AuthKind, HostKeyStore, domain::AppError,
};
use russh::{
    MethodKind, MethodSet,
    server::{Auth, ChannelOpenHandle, Msg, Server as _, Session},
    Channel, ChannelId, Pty,
};
use russh_sftp::protocol::{
    Attrs, Data, File, FileAttributes, Handle, Name, OpenFlags, SftpHandle, Status, StatusCode,
    Version,
};
use tokio::{
    io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
    time::timeout,
};

#[derive(Clone)]
struct TestServer;

impl russh::server::Server for TestServer {
    type Handler = TestHandler;

    fn new_client(&mut self, _: Option<SocketAddr>) -> Self::Handler {
        TestHandler::default()
    }
}

#[derive(Default)]
struct TestHandler {
    channels: Arc<Mutex<HashMap<ChannelId, Channel<Msg>>>>,
    terminal_channels: Arc<Mutex<HashMap<ChannelId, ()>>>,
    interactive_round: u8,
    terminal_only: bool,
}

impl russh::server::Handler for TestHandler {
    type Error = anyhow::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        if user == "twofactor" && password == "first-factor" {
            return Ok(Auth::Reject {
                proceed_with_methods: Some(MethodSet::from(&[MethodKind::KeyboardInteractive][..])),
                partial_success: true,
            });
        }
        if user == "integration" && password == "temporary-test-password" {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::Reject {
                proceed_with_methods: None,
                partial_success: false,
            })
        }
    }

    async fn auth_keyboard_interactive(
        &mut self,
        user: &str,
        _submethods: &str,
        response: Option<russh::server::Response<'_>>,
    ) -> Result<Auth, Self::Error> {
        if user == "interactive" {
            let answers = response.map(|items| items.map(|a| a.to_vec()).collect::<Vec<_>>());
            self.interactive_round += 1;
            return Ok(match (self.interactive_round, answers) {
                (1, None) => Auth::Partial {
                    name: "Banner".into(),
                    instructions: "Please wait".into(),
                    prompts: vec![].into(),
                },
                (2, Some(items)) if items.is_empty() => Auth::Partial {
                    name: "Verification".into(),
                    instructions: "Answer both".into(),
                    prompts: vec![("Account".into(), true), ("Code".into(), false)].into(),
                },
                (3, Some(items)) if items == [b"local".to_vec(), b"654321".to_vec()] => {
                    Auth::Accept
                }
                _ => Auth::reject(),
            });
        }
        if user != "twofactor" {
            return Ok(Auth::reject());
        }
        let prompt = match self.interactive_round {
            0 => "Challenge code: ",
            _ => "One-time password: ",
        };
        if let Some(mut response) = response {
            let answer = response.next().unwrap_or_default();
            if self.interactive_round == 0 && answer.as_ref() == b"challenge-ok" {
                self.interactive_round = 1;
                return Ok(Auth::Partial {
                    name: "Second factor".into(),
                    instructions: "Enter the current code".into(),
                    prompts: vec![("One-time password: ".into(), false)].into(),
                });
            }
            if self.interactive_round == 1 && answer.as_ref() == b"654321" {
                return Ok(Auth::Accept);
            }
            return Ok(Auth::reject());
        }
        Ok(Auth::Partial {
            name: "First factor".into(),
            instructions: "Complete both prompts".into(),
            prompts: vec![(prompt.into(), false)].into(),
        })
    }

    async fn auth_publickey(
        &mut self,
        user: &str,
        _public_key: russh::server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        if user == "integration" {
            Ok(Auth::Accept)
        } else {
            Ok(Auth::Reject {
                proceed_with_methods: None,
                partial_success: false,
            })
        }
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.terminal_only && !self.channels.lock().await.is_empty() {
            reply.reject(russh::ChannelOpenFailure::ResourceShortage).await;
            return Ok(());
        }
        self.channels.lock().await.insert(channel.id(), channel);
        reply.accept().await;
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        _term: &str,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.terminal_channels.lock().await.insert(channel, ());
        session.channel_success(channel)?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        session.data(channel, b"local-test-shell\r\n".to_vec())?;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !self.terminal_channels.lock().await.contains_key(&channel) {
            return Ok(());
        }
        let mut response = b"echo: ".to_vec();
        response.extend_from_slice(data);
        session.data(channel, response)?;
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        _col_width: u32,
        _row_height: u32,
        _pix_width: u32,
        _pix_height: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        Ok(())
    }

    async fn exec_request(
        &mut self,
        channel: ChannelId,
        _command: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.terminal_channels.lock().await.insert(channel, ());
        session.channel_success(channel)?;
        session.data(channel, b"\x1eHOST\nlocal-test\n\x1eSYSTEM\nLinux 6.1 x86_64\n\x1eCPU\ncpu 100 0 100 700 100 0 0 0 0 0\n\x1eMEMORY\nMemTotal: 1000 kB\nMemAvailable: 250 kB\nSwapTotal: 500 kB\nSwapFree: 250 kB\n\x1eLOAD\n0.10 0.20 0.30 1/100 1\n\x1eDISK\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/root 1000 250 750 25% /\n\x1eMOUNTS\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/root 1000 250 750 25% /\n\x1eUPTIME\n3600.50 0.00\n\x1eNETWORK\nInter-| Receive | Transmit\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets errs drop fifo colls carrier compressed\n eth0: 1024 0 0 0 0 0 0 0 2048 0 0 0 0 0 0 0\n\x1ePROCESSES\nCOMMAND %CPU RSS\nserver 12.5 128\nshell 2.5 64\n\x1eCOMPLETE\n".to_vec())?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host_to_connect: &str,
        port_to_connect: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if !matches!(
            host_to_connect,
            "inside.invalid" | "second.invalid" | "127.0.0.1"
        ) {
            reply
                .reject(russh::ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        let remote =
            match tokio::net::TcpStream::connect(("127.0.0.1", port_to_connect as u16)).await {
                Ok(remote) => remote,
                Err(_) => {
                    reply.reject(russh::ChannelOpenFailure::ConnectFailed).await;
                    return Ok(());
                }
            };
        reply.accept().await;
        tokio::spawn(async move {
            let mut remote = remote;
            let mut channel = channel.into_stream();
            let _ = copy_bidirectional(&mut remote, &mut channel).await;
        });
        Ok(())
    }

    async fn subsystem_request(
        &mut self,
        channel: ChannelId,
        name: &str,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if name != "sftp" {
            session.channel_failure(channel)?;
            return Ok(());
        }
        let channel = self
            .channels
            .lock()
            .await
            .remove(&channel)
            .expect("SFTP channel exists");
        session.channel_success(channel.id())?;
        russh_sftp::server::run(channel.into_stream(), TestSftp::default()).await;
        Ok(())
    }
}

#[derive(Default)]
struct TestSftp {
    listed: bool,
    files: Arc<StdMutex<HashMap<String, Vec<u8>>>>,
    open_handles: Arc<StdMutex<HashMap<Vec<u8>, String>>>,
}

impl russh_sftp::server::Handler for TestSftp {
    type Error = StatusCode;

    fn unimplemented(&self) -> Self::Error {
        StatusCode::OpUnsupported
    }

    async fn init(&mut self, _: u32, _: HashMap<String, String>) -> Result<Version, Self::Error> {
        let mut version = Version::new();
        version
            .extensions
            .insert("fsync@openssh.com".into(), "1".into());
        Ok(version)
    }

    async fn close(&mut self, id: u32, handle: SftpHandle) -> Result<Status, Self::Error> {
        self.open_handles.lock().unwrap().remove(handle.as_bytes());
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: "Ok".into(),
            language_tag: "en-US".into(),
        })
    }

    async fn opendir(&mut self, id: u32, path: String) -> Result<Handle, Self::Error> {
        Ok(Handle {
            id,
            handle: path.into(),
        })
    }

    async fn readdir(&mut self, id: u32, _: SftpHandle) -> Result<Name, Self::Error> {
        if self.listed {
            return Err(StatusCode::Eof);
        }
        self.listed = true;
        let mut attributes = FileAttributes::default();
        attributes.set_dir(true);
        let directory = File::new("docs", attributes);
        Ok(Name {
            id,
            files: vec![directory],
        })
    }

    async fn realpath(&mut self, id: u32, path: String) -> Result<Name, Self::Error> {
        let resolved = if path == "." {
            "/home/integration"
        } else {
            path.as_str()
        };
        Ok(Name {
            id,
            files: vec![File::dummy(resolved)],
        })
    }

    async fn stat(&mut self, id: u32, path: String) -> Result<Attrs, Self::Error> {
        let files = self.files.lock().unwrap();
        let data = files.get(&path).ok_or(StatusCode::NoSuchFile)?;
        let mut attrs = FileAttributes {
            size: Some(data.len() as u64),
            ..Default::default()
        };
        attrs.set_regular(true);
        Ok(Attrs { id, attrs })
    }

    async fn open(
        &mut self,
        id: u32,
        path: String,
        pflags: OpenFlags,
        _attrs: FileAttributes,
    ) -> Result<Handle, Self::Error> {
        let mut files = self.files.lock().unwrap();
        if pflags.contains(OpenFlags::CREATE) {
            if pflags.contains(OpenFlags::EXCLUDE) && files.contains_key(&path) {
                return Err(StatusCode::Failure);
            }
            if pflags.contains(OpenFlags::TRUNCATE) || !files.contains_key(&path) {
                files.insert(path.clone(), Vec::new());
            }
        } else if !files.contains_key(&path) {
            return Err(StatusCode::NoSuchFile);
        }
        let handle_id = format!("h-{id}");
        self.open_handles
            .lock()
            .unwrap()
            .insert(handle_id.as_bytes().to_vec(), path);
        Ok(Handle {
            id,
            handle: handle_id.into(),
        })
    }

    async fn write(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        data: Vec<u8>,
    ) -> Result<Status, Self::Error> {
        let path = self
            .open_handles
            .lock()
            .unwrap()
            .get(handle.as_bytes())
            .cloned()
            .ok_or(StatusCode::Failure)?;
        let mut files = self.files.lock().unwrap();
        let buf = files.entry(path).or_default();
        let start = offset as usize;
        let end = start + data.len();
        if buf.len() < end {
            buf.resize(end, 0);
        }
        buf[start..end].copy_from_slice(&data);
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: "Ok".into(),
            language_tag: "en-US".into(),
        })
    }

    async fn remove(&mut self, id: u32, filename: String) -> Result<Status, Self::Error> {
        if self.files.lock().unwrap().remove(&filename).is_none() {
            return Err(StatusCode::NoSuchFile);
        }
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: "Ok".into(),
            language_tag: "en-US".into(),
        })
    }

    async fn rename(
        &mut self,
        id: u32,
        oldpath: String,
        newpath: String,
    ) -> Result<Status, Self::Error> {
        let mut files = self.files.lock().unwrap();
        let data = files.remove(&oldpath).ok_or(StatusCode::NoSuchFile)?;
        files.insert(newpath, data);
        Ok(Status {
            id,
            status_code: StatusCode::Ok,
            error_message: "Ok".into(),
            language_tag: "en-US".into(),
        })
    }

    async fn read(
        &mut self,
        id: u32,
        handle: SftpHandle,
        offset: u64,
        len: u32,
    ) -> Result<Data, Self::Error> {
        let path = self
            .open_handles
            .lock()
            .unwrap()
            .get(handle.as_bytes())
            .cloned()
            .ok_or(StatusCode::Eof)?;
        let files = self.files.lock().unwrap();
        let Some(buf) = files.get(&path) else {
            return Err(StatusCode::Eof);
        };
        let start = offset as usize;
        if start >= buf.len() {
            return Err(StatusCode::Eof);
        }
        let end = (start + len as usize).min(buf.len());
        Ok(Data {
            id,
            data: buf[start..end].to_vec(),
        })
    }
}

#[tokio::test]
async fn terminal_round_trip_and_sftp_listing_work_together() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let host_key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let host_key_openssh = host_key.public_key().to_openssh().unwrap();
    let expected_fingerprint = host_key_fingerprint(host_key.public_key());
    let config = Arc::new(russh::server::Config {
        keys: vec![host_key],
        auth_rejection_time: Duration::from_millis(10),
        inactivity_timeout: Some(Duration::from_secs(60)),
        ..Default::default()
    });
    let server_task = tokio::spawn(async move {
        let mut test_server = TestServer;
        test_server.run_on_socket(config, &listener).await
    });
    let discovered = discover_remote_host_key("127.0.0.1", port).await.unwrap();
    assert_eq!(discovered.host_key, host_key_openssh);
    assert_eq!(discovered.fingerprint, expected_fingerprint);

    let manager = SessionManager::new();
    let profile = ConnectionProfile {
        id: "local-only".into(),
        name: "Local test".into(),
        host: "127.0.0.1".into(),
        port,
        username: "integration".into(),
        auth: finalpowershell_lib::AuthKind::Password,
        private_key_path: None,
        updated_at: 0,
    };
    let previous_key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let changed = manager
        .connect(
            profile.clone(),
            None,
            Some(previous_key.public_key().to_openssh().unwrap()),
        )
        .await
        .unwrap_err();
    let changed = serde_json::to_value(changed).unwrap();
    assert_eq!(changed["code"], "host_key_confirmation");
    assert_eq!(changed["changed"], true);
    assert_eq!(changed["fingerprint"], expected_fingerprint);
    assert_eq!(
        changed["previous_fingerprint"],
        host_key_fingerprint(previous_key.public_key())
    );

    let session_id = manager
        .connect(
            profile,
            Some("temporary-test-password".into()),
            Some(host_key_openssh.clone()),
        )
        .await
        .unwrap();
    // The UI can subscribe after the server has already sent its prompt.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut events = manager.subscribe(&session_id).unwrap();
    let initial = timeout(Duration::from_secs(5), async {
        loop {
            if let SessionEvent::Output { data, .. } = events.recv().await.unwrap() {
                let text = String::from_utf8(BASE64.decode(data).unwrap()).unwrap();
                if text.contains("local-test-shell") {
                    break;
                }
            }
        }
    })
    .await;
    assert!(initial.is_ok(), "terminal receives initial shell output");

    manager.input(&session_id, b"ping".to_vec()).await.unwrap();
    manager.resize(&session_id, 100, 40).await.unwrap();
    let echo = timeout(Duration::from_secs(5), async {
        loop {
            if let SessionEvent::Output { data, .. } = events.recv().await.unwrap() {
                let text = String::from_utf8(BASE64.decode(data).unwrap()).unwrap();
                if text.contains("echo: ping") {
                    break;
                }
            }
        }
    })
    .await;
    assert!(
        echo.is_ok(),
        "terminal input returns through the split channel"
    );

    let entries = manager.list_directory(&session_id, "/").await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "docs");
    assert!(entries[0].is_dir);
    let metrics = manager.system_metrics(&session_id).await.unwrap();
    assert_eq!(metrics.hostname, "local-test");
    assert_eq!(metrics.memory_percent, 75.0);
    let second_session_id = manager
        .connect(
            ConnectionProfile {
                id: "local-second".into(),
                name: "Second local test".into(),
                host: "127.0.0.1".into(),
                port,
                username: "integration".into(),
                auth: finalpowershell_lib::AuthKind::Password,
                private_key_path: None,
                updated_at: 0,
            },
            Some("temporary-test-password".into()),
            Some(host_key_openssh.clone()),
        )
        .await
        .unwrap();
    manager.input(&session_id, b"first".to_vec()).await.unwrap();
    manager
        .input(&second_session_id, b"second".to_vec())
        .await
        .unwrap();
    assert_eq!(
        manager
            .list_directory(&second_session_id, "/")
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        manager
            .system_metrics(&second_session_id)
            .await
            .unwrap()
            .hostname,
        "local-test"
    );

    let key_dir = tempfile::tempdir().unwrap();
    let client_key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519)
            .unwrap()
            .encrypt(&mut rand::rng(), "key-secret-42")
            .unwrap();
    let key_path = key_dir.path().join("id_ed25519");
    let pem = client_key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .unwrap();
    std::fs::write(&key_path, &*pem).unwrap();

    let key_profile = ConnectionProfile {
        id: "local-key".into(),
        name: "Key local test".into(),
        host: "127.0.0.1".into(),
        port,
        username: "integration".into(),
        auth: finalpowershell_lib::AuthKind::PrivateKey,
        private_key_path: Some(key_path.to_string_lossy().into_owned()),
        updated_at: 0,
    };
    assert!(manager
        .connect(key_profile.clone(), None, Some(host_key_openssh.clone()))
        .await
        .is_err());
    let key_session_id = manager
        .connect(
            key_profile,
            Some("key-secret-42".into()),
            Some(host_key_openssh),
        )
        .await
        .unwrap();
    assert_eq!(
        manager
            .system_metrics(&key_session_id)
            .await
            .unwrap()
            .hostname,
        "local-test"
    );

    assert_eq!(
        manager
            .resolve_remote_path(&key_session_id, ".")
            .await
            .unwrap(),
        "/home/integration"
    );
    let upload_src = key_dir.path().join("hello.txt");
    std::fs::write(&upload_src, b"hello rufeshell sftp").unwrap();
    let uploaded = manager
        .upload_file(
            &key_session_id,
            upload_src.to_str().unwrap(),
            "/home/integration/hello.txt",
        )
        .await
        .unwrap();
    assert_eq!(uploaded, 20);
    let download_dst = key_dir.path().join("downloaded.txt");
    let downloaded = manager
        .download_file(
            &key_session_id,
            "/home/integration/hello.txt",
            download_dst.to_str().unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(downloaded, 20);
    assert_eq!(
        std::fs::read(&download_dst).unwrap(),
        b"hello rufeshell sftp"
    );

    manager.disconnect(&key_session_id).await.unwrap();
    manager.disconnect(&second_session_id).await.unwrap();
    manager.disconnect(&session_id).await.unwrap();
    server_task.abort();
    let _ = server_task.await;
}

async fn spawn_local_server() -> (u16, String, tokio::task::JoinHandle<std::io::Result<()>>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let host_key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let openssh_key = host_key.public_key().to_openssh().unwrap();
    let config = Arc::new(russh::server::Config {
        keys: vec![host_key],
        auth_rejection_time: Duration::from_millis(10),
        inactivity_timeout: Some(Duration::from_secs(60)),
        ..Default::default()
    });
    let task = tokio::spawn(async move {
        let mut server = TestServer;
        server.run_on_socket(config, &listener).await
    });
    (port, openssh_key, task)
}

fn profile(id: &str, name: &str, port: u16, username: &str) -> ConnectionProfile {
    ConnectionProfile {
        id: id.into(),
        name: name.into(),
        host: "127.0.0.1".into(),
        port,
        username: username.into(),
        auth: finalpowershell_lib::AuthKind::Password,
        private_key_path: None,
        updated_at: 0,
    }
}

fn hop(id: &str, host: &str, port: u16, key: Option<&str>) -> RouteHop {
    let mut profile = profile(id, id, port, "integration");
    profile.host = host.to_owned();
    RouteHop {
        profile,
        expected_host_key: key.map(str::to_owned),
        secret: Some("temporary-test-password".into()),
        host_key_alias: None,
        proxy: None,
    }
}

fn challenges(
    keys: Arc<HostKeyStore>,
) -> (
    ConnectionAttempt,
    tokio::sync::mpsc::UnboundedReceiver<serde_json::Value>,
) {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    let channel = tauri::ipc::Channel::new(move |message| {
        tx.send(message.deserialize().unwrap()).unwrap();
        Ok(())
    });
    (ConnectionAttempt::new(channel, keys), rx)
}

fn answer(
    attempt: &ConnectionAttempt,
    message: &serde_json::Value,
    answers: &[&str],
    remember: bool,
) {
    let id = message["challenge_id"].as_str().unwrap();
    let reply = AuthReply {
        responses: answers.iter().map(|s| s.to_string()).collect(),
        remember,
    };
    attempt.answer(id, reply).unwrap();
    assert!(attempt
        .answer(
            id,
            AuthReply {
                responses: vec![],
                remember: false
            }
        )
        .is_err());
}

#[tokio::test]
async fn upstream_proxy_tunnels_the_first_jump_and_background_channels() {
    use finalpowershell_lib::{proxy::{ProxyConfig, ProxyKind}, sessions::RouteOptions};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (port, key, gateway) = spawn_local_server().await;
    let (inner_port, inner_key, target) = spawn_local_server().await;
    let manager = SessionManager::new();
    for kind in [ProxyKind::Http, ProxyKind::Socks5] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = ProxyConfig {
            kind: kind.clone(), host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(), username: String::new(),
        };
        let relay = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            match kind {
                ProxyKind::Http => {
                    let mut header = Vec::new();
                    while !header.ends_with(b"\r\n\r\n") {
                        header.push(stream.read_u8().await.unwrap());
                    }
                    assert!(header.starts_with(format!("CONNECT gateway.invalid:{port} ").as_bytes()));
                    stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                }
                ProxyKind::Socks5 => {
                    let mut greeting = [0;3];
                    stream.read_exact(&mut greeting).await.unwrap();
                    assert_eq!(greeting, [5,1,0]);
                    stream.write_all(&[5,0]).await.unwrap();
                    let mut request = [0;20];
                    stream.read_exact(&mut request).await.unwrap();
                    assert_eq!(&request[..5], &[5,1,0,3,15]);
                    assert_eq!(&request[5..], b"gateway.invalid");
                    assert_eq!(stream.read_u16().await.unwrap(),port);
                    stream.write_all(&[5,0,0,1,127,0,0,1,0,22]).await.unwrap();
                }
            }
            let mut remote = tokio::net::TcpStream::connect(("127.0.0.1",port)).await.unwrap();
            let _ = copy_bidirectional(&mut stream, &mut remote).await;
        });
        let route = vec![hop("gw", "gateway.invalid", port, Some(&key)),
            hop("app", "inside.invalid", inner_port, Some(&inner_key))];
        let options = RouteOptions {proxy: Some((proxy, None)), ..Default::default()};
        let id = manager.connect_with_options(route,5,None,options).await.unwrap();
        assert_eq!(manager.system_metrics(&id).await.unwrap().hostname,"local-test");
        assert_eq!(manager.list_directory(&id,"/").await.unwrap()[0].name,"docs");
        manager.disconnect(&id).await.unwrap();
        timeout(Duration::from_secs(5),relay).await.unwrap().unwrap();
    }
    gateway.abort();
    target.abort();
}

#[tokio::test]
async fn proxy_jump_verifies_each_key_over_the_route_and_reuses_channels() {
    let (target_port, target_key, target_task) = spawn_local_server().await;
    let (first_port, first_key, first_task) = spawn_local_server().await;
    let (second_port, second_key, second_task) = spawn_local_server().await;
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(HostKeyStore::open(dir.path().to_owned()).unwrap());
    keys.save("inner", second_port, &first_key).unwrap();
    let (attempt, mut prompts) = challenges(keys.clone());
    let manager = SessionManager::new();
    let mut second = hop("jump2", "second.invalid", second_port, Some(&first_key));
    second.host_key_alias = Some("inner".into());
    let route = vec![
        hop("jump1", "127.0.0.1", first_port, None),
        second,
        hop("target", "inside.invalid", target_port, None),
    ];
    let verify = async {
        for (i, key) in [&first_key, &second_key, &target_key]
            .into_iter()
            .enumerate()
        {
            let msg = prompts.recv().await.unwrap();
            assert_eq!(msg["kind"], "host_key");
            assert_eq!(msg["hop"], i + 1);
            assert_eq!(msg["total"], 3);
            assert_eq!(msg["key"]["host_key"], *key);
            assert_eq!(msg["key"]["changed"], i == 1);
            if i == 1 {
                assert_eq!(msg["host_key_alias"], "inner");
                assert_eq!(
                    msg["key"]["previous_fingerprint"],
                    host_key_fingerprint(
                        &russh::keys::PublicKey::from_openssh(&first_key).unwrap()
                    )
                );
            }
            answer(&attempt, &msg, &[], i != 2);
        }
    };
    let id = timeout(Duration::from_secs(12), async {
        let (result, ()) = tokio::join!(manager.connect_route(route, 5, Some(&attempt)), verify);
        result.unwrap()
    })
    .await
    .unwrap();
    assert_eq!(keys.get("127.0.0.1", first_port), Some(first_key.clone()));
    assert_eq!(keys.get("inner", second_port), Some(second_key.clone()));
    assert!(keys.get("inside.invalid", target_port).is_none());
    let (metrics, ops, listing) = tokio::join!(
        manager.system_metrics(&id),
        manager.exec_command(&id, "hostname"),
        manager.list_directory(&id, "/")
    );
    assert_eq!(metrics.unwrap().hostname, "local-test");
    assert!(ops.unwrap().contains("local-test"));
    assert_eq!(listing.unwrap()[0].name, "docs");
    manager.disconnect(&id).await.unwrap();
    assert!(manager.handle_for(&id).is_err());
    let first = || hop("jump1", "127.0.0.1", first_port, Some(&first_key));
    let target = || hop("target", "inside.invalid", target_port, Some(&target_key));
    let new_id = manager
        .connect_route(vec![first(), target()], 5, None)
        .await
        .unwrap();
    assert_ne!(id, new_id);
    manager.disconnect(&new_id).await.unwrap();
    let wrong_key = hop("jump1", "127.0.0.1", first_port, Some(&target_key));
    assert!(matches!(
        manager
            .connect_route(vec![wrong_key, target()], 5, None)
            .await,
        Err(AppError::HostKeyConfirmation(_))
    ));
    let denied = hop("denied", "blocked.invalid", target_port, Some(&target_key));
    assert!(matches!(
        manager.connect_route(vec![first(), denied], 5, None).await,
        Err(AppError::Ssh(_))
    ));
    assert!(matches!(
        manager.connect_route(vec![first(), first()], 5, None).await,
        Err(AppError::InvalidRoute)
    ));
    first_task.abort();
    second_task.abort();
    target_task.abort();
}

#[tokio::test]
async fn upstream_proxy_tunnels_the_first_proxy_jump_hop() {
    let (target_port, target_key, target_task) = spawn_local_server().await;
    let (jump_port, jump_key, jump_task) = spawn_local_server().await;
    let proxy_listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let proxy_port = proxy_listener.local_addr().unwrap().port();
    let (request_tx, request_rx) = tokio::sync::oneshot::channel();
    let proxy_task = tokio::spawn(async move {
        let (mut client, _) = proxy_listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(client.read_u8().await.unwrap());
        }
        request_tx
            .send(String::from_utf8(request).unwrap())
            .unwrap();
        let mut upstream = TcpStream::connect(("127.0.0.1", jump_port)).await.unwrap();
        client
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await
            .unwrap();
        let _ = copy_bidirectional(&mut client, &mut upstream).await;
    });

    let manager = SessionManager::new();
    let mut target = hop("target", "inside.invalid", target_port, Some(&target_key));
    target.proxy = Some(finalpowershell_lib::sessions::RouteProxy {
        config: finalpowershell_lib::proxy::ProxyConfig {
            kind: finalpowershell_lib::proxy::ProxyKind::Http,
            host: "127.0.0.1".into(),
            port: proxy_port,
            username: String::new(),
        },
        password: None,
    });
    let session_id = manager
        .connect_route(
            vec![hop("jump", "127.0.0.1", jump_port, Some(&jump_key)), target],
            5,
            None,
        )
        .await
        .unwrap();
    let request = timeout(Duration::from_secs(3), request_rx)
        .await
        .unwrap()
        .unwrap();
    assert!(request.starts_with(&format!("CONNECT 127.0.0.1:{jump_port} HTTP/1.1\r\n")));
    assert_eq!(
        manager.list_directory(&session_id, "/").await.unwrap()[0].name,
        "docs"
    );
    manager.disconnect(&session_id).await.unwrap();
    proxy_task.await.unwrap();
    jump_task.abort();
    target_task.abort();
}

#[tokio::test]
async fn keyboard_interactive_multiple_rounds_zero_and_mixed_prompts() {
    let (port, key, server) = spawn_local_server().await;
    let manager = SessionManager::new();
    let dir = tempfile::tempdir().unwrap();
    let keys = Arc::new(HostKeyStore::open(dir.path().to_owned()).unwrap());
    for name in ["twofactor", "interactive"] {
        let (attempt, mut prompts) = challenges(keys.clone());
        let mut target = hop(name, "127.0.0.1", port, Some(&key));
        target.profile.username = name.into();
        target.secret = None;
        if name == "interactive" {
            target.profile.auth = AuthKind::KeyboardInteractive;
        }
        let respond = async {
            if name == "twofactor" {
                let msg = prompts.recv().await.unwrap();
                assert_eq!(msg["kind"], "credential");
                answer(&attempt, &msg, &["first-factor"], false);
                let msg = prompts.recv().await.unwrap();
                assert_eq!(msg["name"], "First factor");
                answer(&attempt, &msg, &["challenge-ok"], false);
            }
            let msg = prompts.recv().await.unwrap();
            assert_eq!(msg["kind"], "interactive");
            if name == "twofactor" {
                assert_eq!(msg["name"], "Second factor");
                answer(&attempt, &msg, &["654321"], false);
            } else {
                assert_eq!(msg["prompts"][0]["echo"], true);
                assert_eq!(msg["prompts"][1]["echo"], false);
                assert!(attempt
                    .answer(
                        msg["challenge_id"].as_str().unwrap(),
                        AuthReply {
                            responses: vec![],
                            remember: false
                        }
                    )
                    .is_err());
                answer(&attempt, &msg, &["local", "654321"], false);
            }
        };
        let id = timeout(Duration::from_secs(10), async {
            let (result, ()) = tokio::join!(
                manager.connect_route(vec![target], 5, Some(&attempt)),
                respond
            );
            result.unwrap()
        })
        .await
        .unwrap();
        assert_eq!(
            manager.system_metrics(&id).await.unwrap().hostname,
            "local-test"
        );
        manager.disconnect(&id).await.unwrap();
    }
    server.abort();
}

#[tokio::test]
async fn cancelling_a_challenge_stops_the_route() {
    let (port, key, server) = spawn_local_server().await;
    let dir = tempfile::tempdir().unwrap();
    let (attempt, mut prompts) =
        challenges(Arc::new(HostKeyStore::open(dir.path().to_owned()).unwrap()));
    let manager = SessionManager::new();
    let mut target = hop("target", "127.0.0.1", port, Some(&key));
    target.profile.auth = AuthKind::KeyboardInteractive;
    target.profile.username = "interactive".into();
    let cancel = async {
        let msg = prompts.recv().await.unwrap();
        attempt.cancelled.notify_one();
        msg
    };
    let (result, msg) = timeout(Duration::from_secs(6), async {
        tokio::join!(
            manager.connect_route(vec![target], 5, Some(&attempt)),
            cancel
        )
    })
    .await
    .unwrap();
    assert!(matches!(result, Err(AppError::ConnectionCancelled)));
    assert!(attempt
        .answer(
            msg["challenge_id"].as_str().unwrap(),
            AuthReply {
                responses: vec!["".into(), "".into()],
                remember: false
            }
        )
        .is_err());
    server.abort();
}

// Each listener accepts exactly one transport. Finishing the handler proves
// that neither the client nor a direct-tcpip channel kept the parent alive.
async fn single_transport(terminal_only: bool) -> (u16, String, tokio::task::JoinHandle<()>) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let key =
        russh::keys::PrivateKey::random(&mut rand::rng(), russh::keys::Algorithm::Ed25519).unwrap();
    let public_key = key.public_key().to_openssh().unwrap();
    let task = tokio::spawn(async move {
        let config = Arc::new(russh::server::Config {
            keys: vec![key],
            ..Default::default()
        });
        let (socket, _) = listener.accept().await.unwrap();
        let handler = TestHandler {
            terminal_only,
            ..Default::default()
        };
        let session = russh::server::run_stream(config, socket, handler)
            .await
            .unwrap();
        let _ = session.await;
    });
    (port, public_key, task)
}

#[tokio::test]
async fn jump_transport_closes_after_cancellation_and_channel_quota_failure() {
    for cancel in [true, false] {
        let (port, key, parent) = single_transport(false).await;
        let (target_port, target_key, child) = single_transport(true).await;
        let jump = hop("jump", "127.0.0.1", port, Some(&key));
        let mut target = hop("target", "inside.invalid", target_port, Some(&target_key));
        let manager = SessionManager::new();
        if cancel {
            let dir = tempfile::tempdir().unwrap();
            let (attempt, mut prompts) =
                challenges(Arc::new(HostKeyStore::open(dir.path().into()).unwrap()));
            target.profile.auth = AuthKind::KeyboardInteractive;
            target.profile.username = "interactive".into();
            let cancel_auth = async {
                let prompt = prompts.recv().await.unwrap();
                assert_eq!(prompt["hop"], 2);
                attempt.cancelled.notify_one();
            };
            let (result, ()) = timeout(Duration::from_secs(8), async {
                tokio::join!(
                    manager.connect_route(vec![jump, target], 5, Some(&attempt)),
                    cancel_auth
                )
            })
            .await
            .unwrap();
            assert!(matches!(result, Err(AppError::ConnectionCancelled)));
        } else {
            let id = manager
                .connect_route(vec![jump, target], 5, None)
                .await
                .unwrap();
            let mut events = manager.subscribe(&id).unwrap();
            assert!(manager.system_metrics(&id).await.is_err());
            assert!(manager.exec_command(&id, "hostname").await.is_err());
            assert!(manager.sftp_for(&id).await.is_err());
            manager.input(&id, b"alive".to_vec()).await.unwrap();
            timeout(Duration::from_secs(3), async {
                loop {
                    if let SessionEvent::Output { data, .. } = events.recv().await.unwrap() {
                        if BASE64.decode(data).unwrap().ends_with(b"echo: alive") {
                            break;
                        }
                    }
                }
            })
            .await
            .unwrap();
            manager.disconnect(&id).await.unwrap();
        }
        timeout(Duration::from_secs(4), async {
            parent.await.unwrap();
            child.await.unwrap();
        })
        .await
        .expect("both server transports must shut down");
    }
}

#[cfg(windows)]
#[test]
fn windows_credential_store_round_trip() {
    let id = format!("codex-temporary-test-{}", uuid::Uuid::new_v4());
    finalpowershell_lib::credential_round_trip_test(&id, "temporary-not-a-real-password").unwrap();
}
