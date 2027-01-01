use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::Serialize;
use tokio::sync::broadcast;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, Serialize)]
pub struct ElevationStatus {
    pub is_elevated: bool,
    pub uac_split_token: bool,
    pub can_deelevate: bool,
}

use crate::{
    domain::{
        AppError, FileLockReport, ListeningPort, LocalShellKind, ProcessDetail,
        SessionStatus, SystemMetrics,
    },
    sessions::{linux_metrics_command, parse_linux_metrics_output, SessionEvent},
};

struct LocalSessionEntry {
    kind: LocalShellKind,
    ops_enabled: bool,
    pty: Arc<LocalPtySession>,
    cpu_sample: Mutex<Option<(u64, u64)>>,
}

#[derive(Clone)]
pub struct LocalPtyManager {
    sessions: Arc<Mutex<HashMap<String, Arc<LocalSessionEntry>>>>,
}

impl Default for LocalPtyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalPtyManager {
    pub fn new() -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn spawn(&self, kind: LocalShellKind) -> Result<(String, broadcast::Receiver<SessionEvent>), AppError> {
        self.spawn_with_elevation(kind, false)
    }

    pub fn spawn_elevated(
        &self,
        kind: LocalShellKind,
    ) -> Result<(String, broadcast::Receiver<SessionEvent>), AppError> {
        self.spawn_with_elevation(kind, !is_process_elevated())
    }

    fn spawn_with_elevation(
        &self,
        kind: LocalShellKind,
        elevated_bridge: bool,
    ) -> Result<(String, broadcast::Receiver<SessionEvent>), AppError> {
        let id = format!("local-{}", Uuid::new_v4());
        let (events, receiver) = broadcast::channel(512);
        let session = if elevated_bridge {
            spawn_elevated_bridge_session(id.clone(), kind, events.clone())?
        } else {
            spawn_conpty(id.clone(), kind, events.clone())?
        };
        let entry = Arc::new(LocalSessionEntry {
            kind,
            ops_enabled: true,
            pty: Arc::new(session),
            cpu_sample: Mutex::new(None),
        });
        self.sessions
            .lock()
            .expect("本地终端锁不可用")
            .insert(id.clone(), entry);
        let _ = events.send(SessionEvent::Status {
            session_id: id.clone(),
            status: SessionStatus::Connected,
            message: None,
        });
        Ok((id, receiver))
    }

    pub fn input(&self, id: &str, bytes: &[u8]) -> Result<(), AppError> {
        let entry = self.get(id)?;
        entry.pty.write_input(bytes)
    }

    pub fn resize(&self, id: &str, columns: u32, rows: u32) -> Result<(), AppError> {
        if columns == 0 || rows == 0 {
            return Ok(());
        }
        let entry = self.get(id)?;
        entry.pty.resize(columns as i16, rows as i16)
    }

    pub fn disconnect(&self, id: &str) -> Result<(), AppError> {
        let entry = self
            .sessions
            .lock()
            .expect("本地终端锁不可用")
            .remove(id)
            .ok_or(AppError::SessionNotFound)?;
        entry.pty.close();
        let _ = entry.pty.events().send(SessionEvent::Status {
            session_id: id.to_owned(),
            status: SessionStatus::Closed,
            message: None,
        });
        Ok(())
    }

    pub fn contains(&self, id: &str) -> bool {
        self.sessions
            .lock()
            .expect("本地终端锁不可用")
            .contains_key(id)
    }

    pub fn session_kind(&self, id: &str) -> Option<LocalShellKind> {
        self.sessions
            .lock()
            .expect("本地终端锁不可用")
            .get(id)
            .filter(|entry| entry.ops_enabled)
            .map(|entry| entry.kind)
    }

    pub fn spawn_wsl_docker_exec(
        &self,
        distro: Option<&str>,
        container_id: &str,
    ) -> Result<(String, broadcast::Receiver<SessionEvent>), AppError> {
        crate::ops::validate_container_id(container_id)?;
        let id = format!("local-{}", Uuid::new_v4());
        let (events, receiver) = broadcast::channel(512);
        let session = platform::spawn_wsl_docker_exec(
            id.clone(),
            distro,
            container_id,
            events.clone(),
        )?;
        let entry = Arc::new(LocalSessionEntry {
            kind: LocalShellKind::Wsl,
            ops_enabled: false,
            pty: Arc::new(session),
            cpu_sample: Mutex::new(None),
        });
        self.sessions
            .lock()
            .expect("本地终端锁不可用")
            .insert(id.clone(), entry);
        let _ = events.send(SessionEvent::Status {
            session_id: id.clone(),
            status: SessionStatus::Connected,
            message: None,
        });
        Ok((id, receiver))
    }

    pub async fn wsl_system_metrics(
        &self,
        id: &str,
        distro: Option<&str>,
    ) -> Result<SystemMetrics, AppError> {
        let entry = self.get(id)?;
        if entry.kind != LocalShellKind::Wsl || !entry.ops_enabled {
            return Err(AppError::Validation("仅本地 WSL 会话支持 Linux 遥测".into()));
        }
        let has_sample = entry.cpu_sample.lock().expect("监控锁不可用").is_some();
        let raw = exec_wsl_command(distro, linux_metrics_command(has_sample)).await?;
        parse_linux_metrics_output(&raw, &entry.cpu_sample)
    }

    fn get(&self, id: &str) -> Result<Arc<LocalSessionEntry>, AppError> {
        self.sessions
            .lock()
            .expect("本地终端锁不可用")
            .get(id)
            .cloned()
            .ok_or(AppError::SessionNotFound)
    }
}

pub async fn exec_wsl_command(distro: Option<&str>, command: &str) -> Result<String, AppError> {
    platform::exec_wsl_command(distro, command).await
}

pub async fn list_wsl_distros() -> Result<Vec<String>, AppError> {
    platform::list_wsl_distros().await
}

pub async fn list_windows_processes() -> Result<Vec<ProcessDetail>, AppError> {
    platform::list_windows_processes().await
}

pub async fn kill_windows_process(pid: u32, force: bool) -> Result<(), AppError> {
    platform::kill_windows_process(pid, force).await
}

pub async fn list_windows_listening_ports() -> Result<Vec<ListeningPort>, AppError> {
    platform::list_windows_listening_ports().await
}

pub async fn detect_windows_file_locks(path: String) -> Result<FileLockReport, AppError> {
    platform::detect_windows_file_locks(path).await
}

pub fn reveal_local_path(path: &str) -> Result<(), AppError> {
    let trimmed = path.trim().trim_matches('"');
    if trimmed.is_empty() {
        return Err(AppError::Validation("路径不能为空".into()));
    }
    let target = std::path::Path::new(trimmed);
    if !target.exists() {
        return Err(AppError::Validation(format!("路径不存在：{trimmed}")));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = std::process::Command::new("explorer.exe");
        if target.is_file() {
            cmd.arg(format!("/select,{}", trimmed));
        } else {
            cmd.arg(trimmed);
        }
        cmd.creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| AppError::Io(format!("打开资源管理器失败：{e}")))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("open");
        if target.is_file() {
            cmd.arg("-R").arg(trimmed);
        } else {
            cmd.arg(trimmed);
        }
        cmd.spawn()
            .map_err(|e| AppError::Io(format!("打开 Finder 失败：{e}")))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let open_dir = if target.is_file() {
            target.parent().unwrap_or(target)
        } else {
            target
        };
        std::process::Command::new("xdg-open")
            .arg(open_dir)
            .spawn()
            .map_err(|e| AppError::Io(format!("打开文件管理器失败：{e}")))?;
        Ok(())
    }
}

pub fn is_process_elevated() -> bool {
    platform::is_process_elevated()
}

pub fn elevation_status() -> ElevationStatus {
    platform::elevation_status()
}

pub fn relaunch_as_admin() -> Result<(), AppError> {
    platform::relaunch_as_admin()
}

pub fn relaunch_as_standard() -> Result<(), AppError> {
    platform::relaunch_as_standard()
}

pub fn maybe_run_elevated_pty_bridge() -> Option<i32> {
    platform::maybe_run_elevated_pty_bridge()
}

#[cfg(windows)]
mod platform {
    use super::*;
    use crate::domain::FileLockHolder;
    use std::{
        ffi::c_void,
        fs::File,
        io::{self, Read, Write},
        os::windows::{
            ffi::OsStrExt,
            io::{AsRawHandle, FromRawHandle, RawHandle},
            process::CommandExt,
        },
        path::{Path, PathBuf},
        ptr,
        sync::{
            atomic::{AtomicBool, Ordering},
            OnceLock,
        },
        time::{Duration, Instant},
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, LocalFree, ERROR_ACCESS_DENIED, ERROR_CANCELLED,
            ERROR_INSUFFICIENT_BUFFER, ERROR_INVALID_OWNER, ERROR_MORE_DATA, ERROR_PIPE_CONNECTED,
            ERROR_PRIVILEGE_NOT_HELD, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, TokenElevation,
            TokenElevationType, TokenElevationTypeDefault, TokenPrimary, TokenUser,
            PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_DUPLICATE, TOKEN_ELEVATION,
            TOKEN_QUERY, TOKEN_USER,
        },
        Storage::FileSystem::{
            CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, OPEN_EXISTING,
        },
        System::{
            Console::{
                ClosePseudoConsole, CreatePseudoConsole, FreeConsole, ResizePseudoConsole, COORD,
                HPCON,
            },
            Pipes::{
                CreateNamedPipeW, CreatePipe, DisconnectNamedPipe, GetNamedPipeClientProcessId,
                GetNamedPipeServerProcessId, PeekNamedPipe, PIPE_READMODE_BYTE,
                PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
            },
            RestartManager::{
                RmConsole, RmCritical, RmEndSession, RmExplorer, RmGetList, RmMainWindow,
                RmOtherWindow, RmRegisterResources, RmService, RmStartSession, CCH_RM_SESSION_KEY,
                RM_PROCESS_INFO,
            },
            Threading::{
                CreateProcessW, CreateProcessWithTokenW, DeleteProcThreadAttributeList,
                GetCurrentProcess, GetProcessId, InitializeProcThreadAttributeList, OpenProcess,
                OpenProcessToken, QueryFullProcessImageNameW, TerminateProcess,
                UpdateProcThreadAttribute, EXTENDED_STARTUPINFO_PRESENT,
                LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
                PROCESS_QUERY_LIMITED_INFORMATION, PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
                STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW,
            },
        },
        UI::Shell::{ShellExecuteExW, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW},
    };

    #[link(name = "user32", kind = "raw-dylib")]
    extern "system" {
        fn GetShellWindow() -> HANDLE;
        fn GetWindowThreadProcessId(hwnd: HANDLE, lpdw_process_id: *mut u32) -> u32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn ConnectNamedPipe(h_named_pipe: HANDLE, lp_overlapped: *mut c_void) -> i32;
    }

    const SW_HIDE: i32 = 0;
    const SW_SHOWNORMAL: i32 = 1;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const PIPE_ACCESS_INBOUND: u32 = 1;
    const PIPE_ACCESS_OUTBOUND: u32 = 2;
    const GENERIC_READ_ACCESS: u32 = 0x8000_0000;
    const GENERIC_WRITE_ACCESS: u32 = 0x4000_0000;

    const FRAME_OUTPUT: u8 = 1;
    const FRAME_CLOSED: u8 = 2;
    const FRAME_INPUT: u8 = 1;
    const FRAME_RESIZE: u8 = 2;
    const FRAME_CLOSE: u8 = 3;
    const BRIDGE_ARG: &str = "--pty-bridge";

    fn to_wide(value: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
        value.as_ref().encode_wide().chain(Some(0)).collect()
    }

    fn token_is_elevated(token: HANDLE) -> bool {
        unsafe {
            let mut elevation = TOKEN_ELEVATION { TokenIsElevated: 0 };
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevation,
                (&mut elevation as *mut TOKEN_ELEVATION).cast(),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut ret_len,
            );
            ok != 0 && elevation.TokenIsElevated != 0
        }
    }

    fn token_has_split_uac(token: HANDLE) -> bool {
        unsafe {
            let mut elevation_type = TokenElevationTypeDefault;
            let mut ret_len = 0u32;
            let ok = GetTokenInformation(
                token,
                TokenElevationType,
                (&mut elevation_type as *mut i32).cast(),
                std::mem::size_of::<i32>() as u32,
                &mut ret_len,
            );
            ok != 0 && elevation_type != TokenElevationTypeDefault
        }
    }

    pub fn is_process_elevated() -> bool {
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return false;
            }
            let elevated = token_is_elevated(token);
            CloseHandle(token);
            elevated
        }
    }

    fn acquire_standard_shell_primary_token() -> Result<RawHandleGuard, AppError> {
        const MAXIMUM_ALLOWED_ACCESS: u32 = 0x0200_0000;
        unsafe {
            let shell_hwnd = GetShellWindow();
            if shell_hwnd.is_null() {
                return Err(AppError::Validation("未找到桌面 Shell 窗口，无法降权切换".into()));
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(shell_hwnd, &mut pid);
            if pid == 0 {
                return Err(AppError::Io("无法获取桌面 Shell 进程 PID".into()));
            }
            let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if proc_handle.is_null() {
                return Err(AppError::Io("无法打开桌面 Shell 进程".into()));
            }
            let _proc_guard = RawHandleGuard(proc_handle);

            let mut shell_token: HANDLE = ptr::null_mut();
            if OpenProcessToken(proc_handle, TOKEN_DUPLICATE | TOKEN_QUERY, &mut shell_token) == 0 {
                return Err(AppError::Io("无法读取桌面 Shell 用户令牌".into()));
            }
            let _shell_token_guard = RawHandleGuard(shell_token);

            if token_is_elevated(shell_token) {
                return Err(AppError::Validation(
                    "当前桌面环境本身运行于管理员会话（可能已关闭 UAC 或使用内置管理员账户），无法降权为标准用户"
                        .into(),
                ));
            }

            let mut primary_token: HANDLE = ptr::null_mut();
            if DuplicateTokenEx(
                shell_token,
                MAXIMUM_ALLOWED_ACCESS,
                ptr::null(),
                SecurityImpersonation,
                TokenPrimary,
                &mut primary_token,
            ) == 0
            {
                return Err(AppError::Io(format!(
                    "复制标准用户令牌失败：{}",
                    io::Error::last_os_error()
                )));
            }
            Ok(RawHandleGuard(primary_token))
        }
    }

    pub fn elevation_status() -> ElevationStatus {
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return ElevationStatus {
                    is_elevated: false,
                    uac_split_token: true,
                    can_deelevate: false,
                };
            }
            let _token_guard = RawHandleGuard(token);
            let is_elevated = token_is_elevated(token);
            let uac_split_token = token_has_split_uac(token);
            let can_deelevate =
                is_elevated && uac_split_token && acquire_standard_shell_primary_token().is_ok();
            ElevationStatus {
                is_elevated,
                uac_split_token,
                can_deelevate,
            }
        }
    }

    pub fn relaunch_as_standard() -> Result<(), AppError> {
        if !is_process_elevated() {
            return Ok(());
        }
        let primary_token = acquire_standard_shell_primary_token()?;
        let exe = std::env::current_exe()
            .map_err(|err| AppError::Io(format!("无法获取当前程序路径：{err}")))?;
        let exe_w = to_wide(exe.as_os_str());
        let cwd_w = std::env::current_dir()
            .ok()
            .map(|dir| to_wide(dir.as_os_str()));

        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut proc_info = PROCESS_INFORMATION::default();

        let ok = unsafe {
            CreateProcessWithTokenW(
                primary_token.0,
                0,
                exe_w.as_ptr(),
                ptr::null_mut(),
                0,
                ptr::null(),
                cwd_w.as_ref().map_or(ptr::null(), |dir| dir.as_ptr()),
                &startup,
                &mut proc_info,
            )
        };
        if ok == 0 {
            return Err(AppError::Io(format!(
                "以标准权限重启失败：{}",
                io::Error::last_os_error()
            )));
        }
        unsafe {
            CloseHandle(proc_info.hThread);
            CloseHandle(proc_info.hProcess);
        }
        Ok(())
    }

    fn shell_execute_runas(
        exe: &std::ffi::OsStr,
        params: Option<&std::ffi::OsStr>,
        cwd: Option<&std::ffi::OsStr>,
        show_cmd: i32,
    ) -> Result<Option<(RawHandleGuard, u32)>, AppError> {
        let verb_w = to_wide("runas");
        let file_w = to_wide(exe);
        let params_w = params.map(to_wide);
        let cwd_w = cwd.map(to_wide);

        let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS;
        info.lpVerb = verb_w.as_ptr();
        info.lpFile = file_w.as_ptr();
        info.lpParameters = params_w.as_ref().map_or(ptr::null(), |p| p.as_ptr());
        info.lpDirectory = cwd_w.as_ref().map_or(ptr::null(), |d| d.as_ptr());
        info.nShow = show_cmd;

        let ok = unsafe { ShellExecuteExW(&mut info) };
        if ok != 0 {
            let child = if !info.hProcess.is_null() && info.hProcess != INVALID_HANDLE_VALUE {
                let proc_guard = RawHandleGuard(info.hProcess);
                let pid = unsafe { GetProcessId(proc_guard.0) };
                (pid != 0).then_some((proc_guard, pid))
            } else {
                None
            };
            return Ok(child);
        }

        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED || code == ERROR_ACCESS_DENIED {
            return Err(AppError::Validation("已取消管理员授权，或权限请求被拒绝".into()));
        }
        Err(AppError::Io(format!(
            "以管理员权限启动失败（系统错误 {code}）"
        )))
    }

    pub fn relaunch_as_admin() -> Result<(), AppError> {
        if is_process_elevated() {
            return Ok(());
        }
        let exe = std::env::current_exe()
            .map_err(|err| AppError::Io(format!("无法获取当前程序路径：{err}")))?;
        let cwd = std::env::current_dir().ok();
        let _ = shell_execute_runas(
            exe.as_os_str(),
            None,
            cwd.as_deref().map(std::path::Path::as_os_str),
            SW_SHOWNORMAL,
        )?;
        Ok(())
    }

    pub fn resolve_shell_spec(kind: LocalShellKind) -> (&'static str, &'static str) {
        static HAS_PWSH: OnceLock<bool> = OnceLock::new();
        match kind {
            LocalShellKind::PowerShell => {
                let has_pwsh = *HAS_PWSH.get_or_init(|| {
                    std::process::Command::new("pwsh.exe")
                        .arg("--version")
                        .creation_flags(CREATE_NO_WINDOW)
                        .output()
                        .is_ok()
                });
                if has_pwsh {
                    ("pwsh.exe", "-NoLogo")
                } else {
                    ("powershell.exe", "-NoLogo")
                }
            }
            LocalShellKind::Cmd => ("cmd.exe", ""),
            LocalShellKind::Wsl => ("wsl.exe", "--cd ~"),
        }
    }

    fn shell_kind_slug(kind: LocalShellKind) -> &'static str {
        match kind {
            LocalShellKind::PowerShell => "power_shell",
            LocalShellKind::Cmd => "cmd",
            LocalShellKind::Wsl => "wsl",
        }
    }

    fn parse_shell_kind_slug(slug: &str) -> Option<LocalShellKind> {
        match slug {
            "power_shell" => Some(LocalShellKind::PowerShell),
            "cmd" => Some(LocalShellKind::Cmd),
            "wsl" => Some(LocalShellKind::Wsl),
            _ => None,
        }
    }

    fn pipe_paths(bridge_id: &str) -> (String, String) {
        (
            format!(r"\\.\pipe\rufeshell-pty-{bridge_id}-out"),
            format!(r"\\.\pipe\rufeshell-pty-{bridge_id}-in"),
        )
    }

    fn write_frame(writer: &mut impl Write, tag: u8, payload: &[u8]) -> io::Result<()> {
        let mut header = [0u8; 5];
        header[0] = tag;
        header[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        writer.write_all(&header)?;
        if !payload.is_empty() {
            writer.write_all(payload)?;
        }
        writer.flush()
    }

    fn read_frame(reader: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
        let mut header = [0u8; 5];
        match reader.read_exact(&mut header) {
            Ok(()) => {}
            Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(err) => return Err(err),
        }
        let len = u32::from_le_bytes([header[1], header[2], header[3], header[4]]) as usize;
        if len > 8 * 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "桥接帧长度异常",
            ));
        }
        let mut payload = vec![0u8; len];
        if len > 0 {
            reader.read_exact(&mut payload)?;
        }
        Ok(Some((header[0], payload)))
    }

    struct RawHandleGuard(HANDLE);
    unsafe impl Send for RawHandleGuard {}

    impl RawHandleGuard {
        fn into_file(self) -> File {
            let h = self.0;
            std::mem::forget(self);
            unsafe { File::from_raw_handle(h as RawHandle) }
        }
    }

    impl Drop for RawHandleGuard {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    struct LocalMemGuard(HLOCAL);

    impl Drop for LocalMemGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    LocalFree(self.0);
                }
                self.0 = ptr::null_mut();
            }
        }
    }

    pub(super) fn current_user_sid_string() -> Result<String, AppError> {
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                return Err(AppError::Io(format!(
                    "无法读取当前进程用户令牌：{}",
                    io::Error::last_os_error()
                )));
            }
            let _token_guard = RawHandleGuard(token);

            let mut needed = 0u32;
            let _ = GetTokenInformation(token, TokenUser, ptr::null_mut(), 0, &mut needed);
            if needed == 0 {
                return Err(AppError::Io("无法获取当前用户 SID 长度".into()));
            }

            // TOKEN_USER starts with a pointer, so its backing buffer needs pointer alignment.
            let mut buf = vec![0usize; (needed as usize).div_ceil(std::mem::size_of::<usize>())];
            if GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            ) == 0
            {
                return Err(AppError::Io(format!(
                    "无法读取当前用户 SID：{}",
                    io::Error::last_os_error()
                )));
            }

            let token_user = &*(buf.as_ptr().cast::<TOKEN_USER>());
            let mut sid_ptr: *mut u16 = ptr::null_mut();
            if ConvertSidToStringSidW(token_user.User.Sid, &mut sid_ptr) == 0 || sid_ptr.is_null() {
                return Err(AppError::Io(format!(
                    "无法格式化当前用户 SID：{}",
                    io::Error::last_os_error()
                )));
            }
            let _sid_guard = LocalMemGuard(sid_ptr.cast());

            let mut len = 0usize;
            while *sid_ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(sid_ptr, len);
            Ok(String::from_utf16_lossy(slice))
        }
    }

    fn build_pipe_security_descriptor(with_mandatory_label: bool) -> Result<LocalMemGuard, AppError> {
        let user_sid = current_user_sid_string()?;
        // Protected DACL: restrict pipe access strictly to SYSTEM, Built-in Administrators
        // (for elevated UAC bridge child), and the current user SID. Add Medium integrity
        // No-Write-Up SACL so Low-integrity / sandboxed processes cannot write to the pipe.
        let sddl = if with_mandatory_label {
            format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user_sid})S:(ML;;NW;;;ME)")
        } else {
            format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{user_sid})")
        };
        let sddl_w = to_wide(&sddl);
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl_w.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(AppError::Io(format!(
                "构建管理员终端管道安全描述符失败：{}",
                io::Error::last_os_error()
            )));
        }
        Ok(LocalMemGuard(sd))
    }

    fn create_named_pipe_with_sd(
        wide_name: &[u16],
        access: u32,
        sd: &LocalMemGuard,
    ) -> Result<RawHandleGuard, u32> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: 0,
        };
        let handle = unsafe {
            CreateNamedPipeW(
                wide_name.as_ptr(),
                access | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                0,
                &sa,
            )
        };
        if handle == INVALID_HANDLE_VALUE || handle.is_null() {
            Err(unsafe { GetLastError() })
        } else {
            Ok(RawHandleGuard(handle))
        }
    }

    fn create_single_pipe(name: &str, access: u32) -> Result<RawHandleGuard, AppError> {
        let wide = to_wide(name);
        let sd_with_ml = build_pipe_security_descriptor(true)?;
        match create_named_pipe_with_sd(&wide, access, &sd_with_ml) {
            Ok(guard) => Ok(guard),
            Err(code) if code == ERROR_PRIVILEGE_NOT_HELD || code == ERROR_INVALID_OWNER => {
                let sd_dacl_only = build_pipe_security_descriptor(false)?;
                create_named_pipe_with_sd(&wide, access, &sd_dacl_only).map_err(|err_code| {
                    AppError::Io(format!(
                        "创建管理员终端通信管道失败：{}",
                        io::Error::from_raw_os_error(err_code as i32)
                    ))
                })
            }
            Err(code) => Err(AppError::Io(format!(
                "创建管理员终端通信管道失败：{}",
                io::Error::from_raw_os_error(code as i32)
            ))),
        }
    }

    fn normalize_windows_path(path: &Path) -> String {
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let raw = resolved.to_string_lossy();
        raw.strip_prefix(r"\\?\")
            .unwrap_or(&raw)
            .to_ascii_lowercase()
    }

    fn process_image_path(pid: u32) -> Result<PathBuf, u32> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return Err(GetLastError());
            }
            let _proc_guard = RawHandleGuard(handle);

            let mut capacity = 1024usize;
            loop {
                let mut buf = vec![0u16; capacity];
                let mut len = buf.len() as u32;
                let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len);
                if ok != 0 {
                    buf.truncate(len as usize);
                    return Ok(PathBuf::from(String::from_utf16_lossy(&buf)));
                }
                let err = GetLastError();
                if err == ERROR_INSUFFICIENT_BUFFER && capacity < 32768 {
                    capacity *= 2;
                    continue;
                }
                return Err(err);
            }
        }
    }

    fn verify_peer_executable(peer_pid: u32, allow_access_denied: bool) -> Result<(), AppError> {
        let current_exe = std::env::current_exe()
            .map_err(|err| AppError::Io(format!("无法获取当前程序路径：{err}")))?;
        match process_image_path(peer_pid) {
            Ok(peer_exe) => {
                if normalize_windows_path(&peer_exe) != normalize_windows_path(&current_exe) {
                    return Err(AppError::Validation(
                        "拒绝未授权进程连接到管理员终端桥接管道".into(),
                    ));
                }
                Ok(())
            }
            Err(code) if allow_access_denied && code == ERROR_ACCESS_DENIED => Ok(()),
            Err(code) => Err(AppError::Validation(format!(
                "无法校验管理员终端桥接对端进程身份（系统错误 {code}）"
            ))),
        }
    }

    pub(super) fn verify_pipe_client_pid(
        pipe_handle: HANDLE,
        expected_pid: Option<u32>,
    ) -> Result<u32, AppError> {
        let mut client_pid = 0u32;
        let ok = unsafe { GetNamedPipeClientProcessId(pipe_handle, &mut client_pid) };
        if ok == 0 || client_pid == 0 {
            return Err(AppError::Validation(
                "无法识别管理员终端管道客户端进程".into(),
            ));
        }
        if let Some(expected) = expected_pid {
            if client_pid != expected {
                return Err(AppError::Validation(format!(
                    "管理员终端管道客户端 PID 校验失败（预期 {expected}，实际 {client_pid}）"
                )));
            }
        }
        // When `expected_pid` already matches the exact PID returned by `ShellExecuteExW`,
        // an over-the-shoulder UAC admin process may return ERROR_ACCESS_DENIED to
        // OpenProcess from a standard user token; otherwise require exact image match.
        verify_peer_executable(client_pid, expected_pid.is_some())?;
        Ok(client_pid)
    }

    pub(super) fn verify_pipe_server_pid(
        pipe_handle: HANDLE,
        expected_pid: Option<u32>,
    ) -> Result<u32, AppError> {
        let mut server_pid = 0u32;
        let ok = unsafe { GetNamedPipeServerProcessId(pipe_handle, &mut server_pid) };
        if ok == 0 || server_pid == 0 {
            return Err(AppError::Validation(
                "无法识别管理员终端管道服务端进程".into(),
            ));
        }
        if let Some(expected) = expected_pid {
            if server_pid != expected {
                return Err(AppError::Validation(format!(
                    "管理员终端管道服务端 PID 校验失败（预期 {expected}，实际 {server_pid}）"
                )));
            }
        }
        verify_peer_executable(server_pid, false)?;
        Ok(server_pid)
    }

    fn connect_pipe_with_timeout(
        guard: RawHandleGuard,
        name: &str,
        wake_access: u32,
        timeout: Duration,
        expected_client_pid: Option<u32>,
    ) -> Result<(File, u32), AppError> {
        let (tx, rx) = std::sync::mpsc::channel();

        std::thread::spawn(move || {
            // The worker owns the handle through the blocking call, even on timeout.
            let ok = unsafe { ConnectNamedPipe(guard.0, ptr::null_mut()) };
            let code = unsafe { GetLastError() };
            if ok != 0 || code == ERROR_PIPE_CONNECTED {
                let _ = tx.send(Ok(guard));
            } else {
                let _ = tx.send(Err(format!("管道连接失败（系统错误 {code}）")));
            }
        });

        match rx.recv_timeout(timeout) {
            Ok(Ok(guard)) => match verify_pipe_client_pid(guard.0, expected_client_pid) {
                Ok(client_pid) => Ok((guard.into_file(), client_pid)),
                Err(err) => {
                    unsafe {
                        let _ = DisconnectNamedPipe(guard.0);
                    }
                    Err(err)
                }
            },
            Ok(Err(msg)) => Err(AppError::Io(msg)),
            Err(_) => {
                let wide = to_wide(name);
                let dummy = unsafe {
                    CreateFileW(
                        wide.as_ptr(),
                        wake_access,
                        0,
                        ptr::null(),
                        OPEN_EXISTING,
                        0,
                        ptr::null_mut(),
                    )
                };
                if dummy != INVALID_HANDLE_VALUE && !dummy.is_null() {
                    unsafe { CloseHandle(dummy) };
                }
                Err(AppError::Io("等待管理员终端桥接响应超时".into()))
            }
        }
    }

    fn open_pipe_client(name: &str, access: u32, timeout: Duration) -> Result<File, AppError> {
        let wide = to_wide(name);
        let start = Instant::now();
        loop {
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    access,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE && !handle.is_null() {
                return Ok(unsafe { File::from_raw_handle(handle as RawHandle) });
            }
            if start.elapsed() >= timeout {
                return Err(AppError::Io(format!(
                    "无法连接终端管道 {name}：{}",
                    io::Error::last_os_error()
                )));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    struct HandleBox(HANDLE);
    unsafe impl Send for HandleBox {}
    unsafe impl Sync for HandleBox {}

    pub(super) struct ConPtyInner {
        hpc: HPCON,
        in_write: HANDLE,
        process_handle: HANDLE,
        closed: bool,
    }
    unsafe impl Send for ConPtyInner {}

    impl ConPtyInner {
        fn write_input(&self, bytes: &[u8]) -> Result<(), AppError> {
            if self.closed {
                return Err(AppError::SessionNotFound);
            }
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    self.in_write,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if ok == 0 {
                return Err(AppError::Io("写入本地终端失败".into()));
            }
            Ok(())
        }

        fn resize(&self, cols: i16, rows: i16) -> Result<(), AppError> {
            if self.closed {
                return Ok(());
            }
            let size = COORD {
                X: cols.max(20),
                Y: rows.max(5),
            };
            let hr = unsafe { ResizePseudoConsole(self.hpc, size) };
            if hr != 0 {
                return Err(AppError::Io(format!("调整本地终端尺寸失败: {hr}")));
            }
            Ok(())
        }

        fn close(&mut self) {
            if self.closed {
                return;
            }
            self.closed = true;
            unsafe {
                ClosePseudoConsole(self.hpc);
                CloseHandle(self.in_write);
                TerminateProcess(self.process_handle, 0);
                CloseHandle(self.process_handle);
            }
        }
    }

    pub(super) struct BridgeSession {
        in_pipe: Mutex<Option<File>>,
        closed: AtomicBool,
        events: broadcast::Sender<SessionEvent>,
    }

    pub enum LocalPtySession {
        InProcess {
            inner: Mutex<ConPtyInner>,
            events: broadcast::Sender<SessionEvent>,
        },
        Bridge(BridgeSession),
    }

    impl LocalPtySession {
        pub fn events(&self) -> &broadcast::Sender<SessionEvent> {
            match self {
                Self::InProcess { events, .. } => events,
                Self::Bridge(bridge) => &bridge.events,
            }
        }

        pub fn write_input(&self, bytes: &[u8]) -> Result<(), AppError> {
            match self {
                Self::InProcess { inner, .. } => inner.lock().expect("PTY 锁不可用").write_input(bytes),
                Self::Bridge(bridge) => {
                    if bridge.closed.load(Ordering::Acquire) {
                        return Err(AppError::SessionNotFound);
                    }
                    let mut guard = bridge.in_pipe.lock().expect("桥接管道锁不可用");
                    let file = guard.as_mut().ok_or(AppError::SessionNotFound)?;
                    write_frame(file, FRAME_INPUT, bytes)
                        .map_err(|_| AppError::Io("写入管理员终端失败".into()))
                }
            }
        }

        pub fn resize(&self, cols: i16, rows: i16) -> Result<(), AppError> {
            match self {
                Self::InProcess { inner, .. } => inner.lock().expect("PTY 锁不可用").resize(cols, rows),
                Self::Bridge(bridge) => {
                    if bridge.closed.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let mut guard = bridge.in_pipe.lock().expect("桥接管道锁不可用");
                    let Some(file) = guard.as_mut() else {
                        return Ok(());
                    };
                    let mut payload = [0u8; 4];
                    payload[0..2].copy_from_slice(&cols.max(20).to_le_bytes());
                    payload[2..4].copy_from_slice(&rows.max(5).to_le_bytes());
                    let _ = write_frame(file, FRAME_RESIZE, &payload);
                    Ok(())
                }
            }
        }

        pub fn close(&self) {
            match self {
                Self::InProcess { inner, .. } => inner.lock().expect("PTY 锁不可用").close(),
                Self::Bridge(bridge) => {
                    if bridge.closed.swap(true, Ordering::AcqRel) {
                        return;
                    }
                    let mut guard = bridge.in_pipe.lock().expect("桥接管道锁不可用");
                    if let Some(mut file) = guard.take() {
                        let _ = write_frame(&mut file, FRAME_CLOSE, &[]);
                    }
                }
            }
        }
    }

    impl Drop for LocalPtySession {
        fn drop(&mut self) {
            self.close();
        }
    }

    fn shell_command_line(kind: LocalShellKind) -> Vec<u16> {
        let (exe, args) = resolve_shell_spec(kind);
        let cmd = if args.is_empty() {
            exe.to_owned()
        } else {
            format!("{exe} {args}")
        };
        to_wide(&cmd)
    }

    fn spawn_conpty_core<F, E>(
        kind: LocalShellKind,
        on_output: F,
        on_exit: E,
    ) -> Result<ConPtyInner, AppError>
    where
        F: FnMut(&[u8]) + Send + 'static,
        E: FnOnce() + Send + 'static,
    {
        spawn_conpty_core_cmdline(shell_command_line(kind), on_output, on_exit)
    }

    fn spawn_conpty_core_cmdline<F, E>(
        mut cmdline: Vec<u16>,
        mut on_output: F,
        on_exit: E,
    ) -> Result<ConPtyInner, AppError>
    where
        F: FnMut(&[u8]) + Send + 'static,
        E: FnOnce() + Send + 'static,
    {
        let mut in_read: HANDLE = INVALID_HANDLE_VALUE;
        let mut in_write: HANDLE = INVALID_HANDLE_VALUE;
        let mut out_read: HANDLE = INVALID_HANDLE_VALUE;
        let mut out_write: HANDLE = INVALID_HANDLE_VALUE;

        unsafe {
            if CreatePipe(&mut in_read, &mut in_write, ptr::null(), 0) == 0 {
                return Err(AppError::Io("无法创建输入管道".into()));
            }
            if CreatePipe(&mut out_read, &mut out_write, ptr::null(), 0) == 0 {
                CloseHandle(in_read);
                CloseHandle(in_write);
                return Err(AppError::Io("无法创建输出管道".into()));
            }

            let mut hpc: HPCON = 0;
            let size = COORD { X: 120, Y: 32 };
            let hr = CreatePseudoConsole(size, in_read, out_write, 0, &mut hpc);
            if hr != 0 {
                CloseHandle(in_read);
                CloseHandle(in_write);
                CloseHandle(out_read);
                CloseHandle(out_write);
                return Err(AppError::Io(format!("创建 ConPTY 失败: {hr:#x}")));
            }

            let mut attr_size = 0usize;
            InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut attr_size);
            let mut attr_buf = vec![0u8; attr_size];
            let attr_list = attr_buf.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;

            if InitializeProcThreadAttributeList(attr_list, 1, 0, &mut attr_size) == 0 {
                ClosePseudoConsole(hpc);
                CloseHandle(in_read);
                CloseHandle(in_write);
                CloseHandle(out_read);
                CloseHandle(out_write);
                return Err(AppError::Io("初始化进程属性列表失败".into()));
            }

            if UpdateProcThreadAttribute(
                attr_list,
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                hpc as *const c_void,
                std::mem::size_of::<HPCON>(),
                ptr::null_mut(),
                ptr::null(),
            ) == 0
            {
                DeleteProcThreadAttributeList(attr_list);
                ClosePseudoConsole(hpc);
                CloseHandle(in_read);
                CloseHandle(in_write);
                CloseHandle(out_read);
                CloseHandle(out_write);
                return Err(AppError::Io("绑定 ConPTY 属性失败".into()));
            }

            let mut startup = STARTUPINFOEXW::default();
            startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
            startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
            startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
            startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
            startup.lpAttributeList = attr_list;

            let mut proc_info = PROCESS_INFORMATION::default();
            let working_dir = std::env::var_os("USERPROFILE").map(to_wide);

            let created = CreateProcessW(
                ptr::null(),
                cmdline.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                0,
                EXTENDED_STARTUPINFO_PRESENT,
                ptr::null(),
                working_dir.as_ref().map_or(ptr::null(), |dir| dir.as_ptr()),
                &startup.StartupInfo,
                &mut proc_info,
            );

            DeleteProcThreadAttributeList(attr_list);
            CloseHandle(in_read);
            CloseHandle(out_write);

            if created == 0 {
                let err = std::io::Error::last_os_error();
                ClosePseudoConsole(hpc);
                CloseHandle(in_write);
                CloseHandle(out_read);
                return Err(AppError::Io(format!("启动本地终端失败：{err}")));
            }

            CloseHandle(proc_info.hThread);

            let out_read_box = HandleBox(out_read);
            std::thread::spawn(move || {
                const MAX_BATCH: usize = 64 * 1024;
                let handle = out_read_box;
                let mut buf = [0u8; 32 * 1024];
                let mut batch = Vec::with_capacity(8 * 1024);
                loop {
                    let mut read = 0u32;
                    let ok = ReadFile(
                        handle.0,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut read,
                        ptr::null_mut(),
                    );
                    if ok == 0 || read == 0 {
                        break;
                    }
                    batch.extend_from_slice(&buf[..read as usize]);
                    while batch.len() < MAX_BATCH {
                        let mut avail = 0u32;
                        if PeekNamedPipe(
                            handle.0,
                            ptr::null_mut(),
                            0,
                            ptr::null_mut(),
                            &mut avail,
                            ptr::null_mut(),
                        ) == 0
                            || avail == 0
                        {
                            break;
                        }
                        let to_read = (avail as usize)
                            .min(buf.len())
                            .min(MAX_BATCH.saturating_sub(batch.len()));
                        if to_read == 0 {
                            break;
                        }
                        let mut more = 0u32;
                        if ReadFile(
                            handle.0,
                            buf.as_mut_ptr(),
                            to_read as u32,
                            &mut more,
                            ptr::null_mut(),
                        ) == 0
                            || more == 0
                        {
                            break;
                        }
                        batch.extend_from_slice(&buf[..more as usize]);
                    }
                    on_output(&batch);
                    batch.clear();
                }
                CloseHandle(handle.0);
                on_exit();
            });

            Ok(ConPtyInner {
                hpc,
                in_write,
                process_handle: proc_info.hProcess,
                closed: false,
            })
        }
    }

    pub fn spawn_conpty(
        id: String,
        kind: LocalShellKind,
        events: broadcast::Sender<SessionEvent>,
    ) -> Result<LocalPtySession, AppError> {
        spawn_conpty_with_cmdline(id, shell_command_line(kind), events)
    }

    pub fn spawn_wsl_docker_exec(
        id: String,
        distro: Option<&str>,
        container_id: &str,
        events: broadcast::Sender<SessionEvent>,
    ) -> Result<LocalPtySession, AppError> {
        let normalized_distro = distro
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(|value| {
                let valid = validate_wsl_distro(value)?;
                if valid.contains('"') || valid.contains('\\') {
                    return Err(AppError::Validation("WSL 发行版名称无效".into()));
                }
                Ok(valid)
            })
            .transpose()?;
        let mut cmd = String::from("wsl.exe");
        if let Some(name) = normalized_distro {
            cmd.push_str(&format!(" -d \"{name}\""));
        }
        cmd.push_str(&format!(
            " -e docker exec -it {container_id} sh -lc \"command -v bash >/dev/null 2>&1 && exec bash || exec sh\""
        ));
        spawn_conpty_with_cmdline(id, to_wide(&cmd), events)
    }

    fn spawn_conpty_with_cmdline(
        id: String,
        cmdline: Vec<u16>,
        events: broadcast::Sender<SessionEvent>,
    ) -> Result<LocalPtySession, AppError> {
        let out_events = events.clone();
        let out_id = id.clone();
        let exit_events = events.clone();
        let exit_id = id;
        let inner = spawn_conpty_core_cmdline(
            cmdline,
            move |bytes| {
                let _ = out_events.send(SessionEvent::Output {
                    session_id: out_id.clone(),
                    data: BASE64.encode(bytes),
                });
            },
            move || {
                let _ = exit_events.send(SessionEvent::Status {
                    session_id: exit_id,
                    status: SessionStatus::Closed,
                    message: Some("本地终端已退出".into()),
                });
            },
        )?;
        Ok(LocalPtySession::InProcess {
            inner: Mutex::new(inner),
            events,
        })
    }

    pub fn spawn_elevated_bridge_session(
        id: String,
        kind: LocalShellKind,
        events: broadcast::Sender<SessionEvent>,
    ) -> Result<LocalPtySession, AppError> {
        let bridge_id = Uuid::new_v4().simple().to_string();
        let (out_name, in_name) = pipe_paths(&bridge_id);
        let out_guard = create_single_pipe(&out_name, PIPE_ACCESS_INBOUND)?;
        let in_guard = create_single_pipe(&in_name, PIPE_ACCESS_OUTBOUND)?;

        let exe = std::env::current_exe()
            .map_err(|err| AppError::Io(format!("无法获取当前程序路径：{err}")))?;
        let params = format!("{BRIDGE_ARG} {bridge_id} {}", shell_kind_slug(kind));
        let cwd = std::env::var_os("USERPROFILE");

        let child_proc = shell_execute_runas(
            exe.as_os_str(),
            Some(std::ffi::OsStr::new(&params)),
            cwd.as_deref(),
            SW_HIDE,
        )?;
        let expected_pid = child_proc.as_ref().map(|(_, pid)| *pid);

        let (out_file, peer_pid) = connect_pipe_with_timeout(
            out_guard,
            &out_name,
            GENERIC_WRITE_ACCESS,
            Duration::from_secs(12),
            expected_pid,
        )?;
        let (in_file, _in_pid) = connect_pipe_with_timeout(
            in_guard,
            &in_name,
            GENERIC_READ_ACCESS,
            Duration::from_secs(6),
            Some(peer_pid),
        )?;
        drop(child_proc);

        spawn_bridge_reader(id, out_file, events.clone());
        Ok(LocalPtySession::Bridge(BridgeSession {
            in_pipe: Mutex::new(Some(in_file)),
            closed: AtomicBool::new(false),
            events,
        }))
    }

    fn spawn_bridge_reader(id: String, mut out_file: File, events: broadcast::Sender<SessionEvent>) {
        std::thread::spawn(move || {
            let mut close_msg: Option<String> = None;
            loop {
                match read_frame(&mut out_file) {
                    Ok(Some((FRAME_OUTPUT, payload))) => {
                        let _ = events.send(SessionEvent::Output {
                            session_id: id.clone(),
                            data: BASE64.encode(&payload),
                        });
                    }
                    Ok(Some((FRAME_CLOSED, payload))) => {
                        let msg = String::from_utf8_lossy(&payload).trim().to_owned();
                        if !msg.is_empty() {
                            close_msg = Some(msg);
                        }
                        break;
                    }
                    Ok(Some(_)) => {}
                    Ok(None) | Err(_) => break,
                }
            }
            let _ = events.send(SessionEvent::Status {
                session_id: id,
                status: SessionStatus::Closed,
                message: close_msg.or_else(|| Some("管理员本地终端已退出".into())),
            });
        });
    }

    pub fn run_pty_bridge_worker(bridge_id: &str, kind: LocalShellKind) -> Result<(), AppError> {
        let (out_name, in_name) = pipe_paths(bridge_id);
        let out_file = open_pipe_client(&out_name, GENERIC_WRITE_ACCESS, Duration::from_secs(5))?;
        let server_pid = verify_pipe_server_pid(out_file.as_raw_handle() as HANDLE, None)?;
        let mut in_file = open_pipe_client(&in_name, GENERIC_READ_ACCESS, Duration::from_secs(5))?;
        let _ = verify_pipe_server_pid(in_file.as_raw_handle() as HANDLE, Some(server_pid))?;

        let out_writer = Arc::new(Mutex::new(out_file));
        let out_writer_data = out_writer.clone();
        let out_writer_exit = out_writer.clone();

        let pty = match spawn_conpty_core(
            kind,
            move |bytes| {
                if let Ok(mut w) = out_writer_data.lock() {
                    let _ = write_frame(&mut *w, FRAME_OUTPUT, bytes);
                }
            },
            move || {
                if let Ok(mut w) = out_writer_exit.lock() {
                    let _ = write_frame(&mut *w, FRAME_CLOSED, "管理员本地终端已退出".as_bytes());
                }
            },
        ) {
            Ok(inner) => Arc::new(Mutex::new(inner)),
            Err(err) => {
                if let Ok(mut w) = out_writer.lock() {
                    let _ = write_frame(&mut *w, FRAME_CLOSED, err.to_string().as_bytes());
                }
                return Err(err);
            }
        };

        while let Ok(Some((tag, payload))) = read_frame(&mut in_file) {
            match tag {
                FRAME_INPUT => {
                    if let Ok(guard) = pty.lock() {
                        if guard.write_input(&payload).is_err() {
                            break;
                        }
                    }
                }
                FRAME_RESIZE if payload.len() >= 4 => {
                    let cols = i16::from_le_bytes([payload[0], payload[1]]);
                    let rows = i16::from_le_bytes([payload[2], payload[3]]);
                    if let Ok(guard) = pty.lock() {
                        let _ = guard.resize(cols, rows);
                    }
                }
                FRAME_CLOSE => break,
                _ => {}
            }
        }

        if let Ok(mut guard) = pty.lock() {
            guard.close();
        }
        Ok(())
    }

    fn looks_like_utf16_le(bytes: &[u8]) -> bool {
        bytes.starts_with(&[0xFF, 0xFE]) || bytes.iter().skip(1).step_by(2).any(|&b| b == 0)
    }

    pub(super) fn decode_wsl_bytes(bytes: &[u8]) -> String {
        if looks_like_utf16_le(bytes) {
            let slice = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
            let units = slice
                .as_chunks::<2>()
                .0
                .iter()
                .map(|chunk| u16::from_le_bytes(*chunk))
                .collect::<Vec<_>>();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(bytes).into_owned()
        }
    }

    pub(super) fn decode_wsl_list_output(bytes: &[u8]) -> Vec<String> {
        decode_wsl_bytes(bytes)
            .lines()
            .map(|line| {
                line.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}' || c == '\0')
            })
            .filter(|line| !line.is_empty() && !line.eq_ignore_ascii_case("docker-desktop-data"))
            .map(str::to_owned)
            .collect()
    }

    fn validate_wsl_distro(distro: &str) -> Result<&str, AppError> {
        let trimmed = distro.trim();
        if trimmed.is_empty()
            || trimmed.len() > 128
            || trimmed.chars().any(|c| c.is_control() || c == '\0')
        {
            return Err(AppError::Validation("WSL 发行版名称无效".into()));
        }
        Ok(trimmed)
    }

    pub async fn list_wsl_distros() -> Result<Vec<String>, AppError> {
        let mut cmd = tokio::process::Command::new("wsl.exe");
        cmd.args(["-l", "-q"])
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let output = tokio::time::timeout(Duration::from_secs(6), cmd.output())
            .await
            .map_err(|_| AppError::Io("读取 WSL 发行版列表超时".into()))?
            .map_err(|err| AppError::Io(format!("无法启动 wsl.exe：{err}")))?;
        if !output.status.success() {
            return Ok(Vec::new());
        }
        Ok(decode_wsl_list_output(&output.stdout))
    }

    pub async fn exec_wsl_command(distro: Option<&str>, command: &str) -> Result<String, AppError> {
        let normalized_distro = distro
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(validate_wsl_distro)
            .transpose()?;

        let mut cmd = tokio::process::Command::new("wsl.exe");
        cmd.creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        if let Some(name) = normalized_distro {
            cmd.args(["-d", name]);
        }
        cmd.args(["-e", "sh", "-lc", command]);

        let output = tokio::time::timeout(Duration::from_secs(15), cmd.output())
            .await
            .map_err(|_| AppError::Io("WSL 命令执行超时".into()))?
            .map_err(|err| AppError::Io(format!("执行 WSL 命令失败：{err}")))?;

        if !output.status.success() {
            if output.stdout.is_empty() && !output.stderr.is_empty() {
                return Err(AppError::Io(
                    decode_wsl_bytes(&output.stderr).trim().to_owned(),
                ));
            }
            if !output.stdout.is_empty() && looks_like_utf16_le(&output.stdout) {
                return Err(AppError::Io(
                    decode_wsl_bytes(&output.stdout).trim().to_owned(),
                ));
            }
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    async fn run_hidden_command(exe: &str, args: &[&str]) -> Result<std::process::Output, AppError> {
        let mut cmd = tokio::process::Command::new(exe);
        cmd.args(args)
            .creation_flags(CREATE_NO_WINDOW)
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        tokio::time::timeout(Duration::from_secs(10), cmd.output())
            .await
            .map_err(|_| AppError::Io(format!("执行命令 {exe} 超时")))?
            .map_err(|err| AppError::Io(format!("无法执行 {exe}：{err}")))
    }

    pub(super) fn parse_windows_tasklist_csv(text: &str) -> Vec<ProcessDetail> {
        let mut processes = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let cols = line
                .split("\",\"")
                .map(|part| part.trim_matches('"'))
                .collect::<Vec<_>>();
            if cols.len() < 5 {
                continue;
            }
            let Ok(pid) = cols[1].trim().parse::<u32>() else {
                continue;
            };
            let digits = cols[4]
                .chars()
                .filter(|c| c.is_ascii_digit())
                .collect::<String>();
            let memory_bytes = digits.parse::<u64>().unwrap_or(0) * 1024;
            processes.push(ProcessDetail {
                pid,
                user: cols[2].trim().to_owned(),
                cpu_percent: 0.0,
                memory_bytes,
                stat: format!("#{}", cols[3].trim()),
                command: cols[0].trim().to_owned(),
            });
        }
        processes.sort_by(|a, b| b.memory_bytes.cmp(&a.memory_bytes).then_with(|| a.pid.cmp(&b.pid)));
        processes
    }

    pub(super) fn parse_windows_netstat(
        text: &str,
        pid_names: &HashMap<u32, String>,
    ) -> Vec<ListeningPort> {
        let mut seen = std::collections::HashSet::new();
        let mut ports = Vec::new();
        for line in text.lines() {
            let cols = line.split_whitespace().collect::<Vec<_>>();
            if cols.len() < 4 {
                continue;
            }
            let proto = cols[0].to_ascii_uppercase();
            let (local_addr, pid_str) = match proto.as_str() {
                "TCP" if cols.len() >= 5 && cols[3].eq_ignore_ascii_case("LISTENING") => {
                    (cols[1], cols[4])
                }
                "UDP" => (cols[1], cols[cols.len() - 1]),
                _ => continue,
            };
            let Some((host_part, port_str)) = local_addr.rsplit_once(':') else {
                continue;
            };
            let Ok(port) = port_str.parse::<u16>() else {
                continue;
            };
            let pid = pid_str.parse::<u32>().ok();
            let process_name = pid
                .and_then(|id| pid_names.get(&id))
                .cloned()
                .unwrap_or_default();
            let key = (proto.clone(), host_part.to_owned(), port, pid);
            if !seen.insert(key) {
                continue;
            }
            ports.push(ListeningPort {
                protocol: proto,
                local_address: host_part.to_owned(),
                port,
                pid,
                process_name,
            });
        }
        ports.sort_by(|a, b| {
            a.port
                .cmp(&b.port)
                .then_with(|| a.protocol.cmp(&b.protocol))
                .then_with(|| a.local_address.cmp(&b.local_address))
        });
        ports
    }

    pub async fn list_windows_processes() -> Result<Vec<ProcessDetail>, AppError> {
        let output = run_hidden_command("tasklist.exe", &["/FO", "CSV", "/NH"]).await?;
        if !output.status.success() {
            return Err(AppError::Io("读取 Windows 进程列表失败".into()));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(parse_windows_tasklist_csv(&text))
    }

    pub async fn kill_windows_process(pid: u32, force: bool) -> Result<(), AppError> {
        if pid <= 4 {
            return Err(AppError::Validation("禁止结束 PID <= 4 的系统关键进程".into()));
        }
        let pid_str = pid.to_string();
        let args: Vec<&str> = if force {
            vec!["/F", "/PID", &pid_str]
        } else {
            vec!["/PID", &pid_str]
        };
        let output = run_hidden_command("taskkill.exe", &args).await?;
        if !output.status.success() {
            let err = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            let out = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            let detail = if !err.is_empty() { err } else { out };
            return Err(AppError::Io(if detail.is_empty() {
                format!("结束进程 {pid} 失败（可能需要管理员权限）")
            } else {
                detail
            }));
        }
        Ok(())
    }

    pub async fn list_windows_listening_ports() -> Result<Vec<ListeningPort>, AppError> {
        let (netstat_res, tasklist_res) = tokio::join!(
            run_hidden_command("netstat.exe", &["-ano"]),
            run_hidden_command("tasklist.exe", &["/FO", "CSV", "/NH"])
        );
        let netstat_out = netstat_res?;
        if !netstat_out.status.success() {
            return Err(AppError::Io("读取 Windows 网络端口状态失败".into()));
        }
        let mut pid_names = HashMap::new();
        if let Ok(task_out) = tasklist_res {
            let task_text = String::from_utf8_lossy(&task_out.stdout);
            for proc_item in parse_windows_tasklist_csv(&task_text) {
                pid_names.insert(proc_item.pid, proc_item.command);
            }
        }
        let netstat_text = String::from_utf8_lossy(&netstat_out.stdout);
        Ok(parse_windows_netstat(&netstat_text, &pid_names))
    }

    const MAX_LOCK_SCAN_FILES: usize = 500;
    const MAX_MATCHED_PATHS_PER_PID: usize = 20;

    struct RmSessionGuard(u32);

    impl Drop for RmSessionGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RmEndSession(self.0);
            }
        }
    }

    fn utf16_array_to_string(buf: &[u16]) -> String {
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..len]).trim().to_owned()
    }

    fn rm_app_type_label(app_type: i32) -> (&'static str, bool) {
        if app_type == RmMainWindow {
            ("main_window", false)
        } else if app_type == RmOtherWindow {
            ("other_window", false)
        } else if app_type == RmService {
            ("service", false)
        } else if app_type == RmExplorer {
            ("explorer", true)
        } else if app_type == RmConsole {
            ("console", false)
        } else if app_type == RmCritical {
            ("critical", true)
        } else {
            ("unknown", false)
        }
    }

    fn query_rm_processes(paths: &[PathBuf]) -> Result<Vec<RM_PROCESS_INFO>, u32> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        let mut session_handle: u32 = 0;
        let mut session_key = [0u16; (CCH_RM_SESSION_KEY as usize) + 1];
        let start_err = unsafe { RmStartSession(&mut session_handle, 0, session_key.as_mut_ptr()) };
        if start_err != 0 {
            return Err(start_err);
        }
        let _guard = RmSessionGuard(session_handle);

        let wide_paths: Vec<Vec<u16>> = paths.iter().map(to_wide).collect();
        let ptrs: Vec<*const u16> = wide_paths.iter().map(|w| w.as_ptr()).collect();

        for chunk in ptrs.chunks(100) {
            let reg_err = unsafe {
                RmRegisterResources(
                    session_handle,
                    chunk.len() as u32,
                    chunk.as_ptr(),
                    0,
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                )
            };
            if reg_err != 0 {
                return Err(reg_err);
            }
        }

        let mut needed: u32 = 0;
        let mut reboot_reasons: u32 = 0;
        for _ in 0..3 {
            let mut count: u32 = 0;
            let probe = unsafe {
                RmGetList(
                    session_handle,
                    &mut needed,
                    &mut count,
                    std::ptr::null_mut(),
                    &mut reboot_reasons,
                )
            };
            if probe == 0 {
                return Ok(Vec::new());
            }
            if probe != ERROR_MORE_DATA {
                return Err(probe);
            }
            let alloc = (needed as usize).max(1);
            let mut apps = vec![RM_PROCESS_INFO::default(); alloc];
            let mut filled = alloc as u32;
            let err = unsafe {
                RmGetList(
                    session_handle,
                    &mut needed,
                    &mut filled,
                    apps.as_mut_ptr(),
                    &mut reboot_reasons,
                )
            };
            if err == 0 {
                apps.truncate(filled as usize);
                return Ok(apps);
            }
            if err != ERROR_MORE_DATA {
                return Err(err);
            }
        }
        Err(ERROR_MORE_DATA)
    }

    fn collect_directory_files(root: &Path) -> (Vec<PathBuf>, bool) {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

        let mut files = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        let mut incomplete = false;
        while let Some(dir) = stack.pop() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                incomplete = true;
                continue;
            };
            for entry in entries {
                let Ok(entry) = entry else {
                    incomplete = true;
                    continue;
                };
                let Ok(metadata) = entry.metadata() else {
                    incomplete = true;
                    continue;
                };
                // Junctions can loop back to a parent even when is_symlink() is false.
                if metadata.is_symlink() || (metadata.is_dir()
                    && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
                {
                    incomplete = true;
                    continue;
                }
                let path = entry.path();
                if metadata.is_dir() {
                    stack.push(path);
                } else if metadata.is_file() {
                    if files.len() >= MAX_LOCK_SCAN_FILES {
                        return (files, true);
                    }
                    files.push(path);
                }
            }
        }
        (files, incomplete)
    }

    fn attribute_locked_files(
        slice: &[PathBuf],
        matched: &mut HashMap<u32, Vec<String>>,
        budget: &mut usize,
    ) {
        if slice.is_empty() || *budget == 0 {
            return;
        }
        // Limit Restart Manager calls even when one PID holds hundreds of files.
        *budget -= 1;
        let Ok(holders) = query_rm_processes(slice) else {
            return;
        };
        if holders.iter().all(|info| {
            matched.get(&info.Process.dwProcessId)
                .is_some_and(|paths| paths.len() >= MAX_MATCHED_PATHS_PER_PID)
        }) {
            return;
        }
        if slice.len() == 1 {
            let file_path = slice[0].to_string_lossy().into_owned();
            for info in holders {
                let pid = info.Process.dwProcessId;
                let list = matched.entry(pid).or_default();
                if list.len() < MAX_MATCHED_PATHS_PER_PID && !list.contains(&file_path) {
                    list.push(file_path.clone());
                }
            }
            return;
        }
        let mid = slice.len() / 2;
        attribute_locked_files(&slice[..mid], matched, budget);
        attribute_locked_files(&slice[mid..], matched, budget);
    }

    pub async fn detect_windows_file_locks(path: String) -> Result<FileLockReport, AppError> {
        let trimmed = path.trim().trim_matches('"').to_owned();
        if trimmed.is_empty() {
            return Err(AppError::Validation("请输入要检测的文件或文件夹路径".into()));
        }
        tokio::task::spawn_blocking(move || {
            let target = std::path::absolute(&trimmed)
                .map_err(|err| AppError::Validation(err.to_string()))?;
            if !target.exists() {
                return Err(AppError::Validation(format!("路径不存在：{trimmed}")));
            }
            let is_dir = target.is_dir();
            let (files, truncated) = if is_dir {
                collect_directory_files(&target)
            } else {
                (vec![target.clone()], false)
            };

            let raw_holders = if files.is_empty() {
                Vec::new()
            } else {
                match query_rm_processes(&files) {
                    Ok(list) => list,
                    Err(code) if code == ERROR_ACCESS_DENIED => {
                        return Err(AppError::Io("访问受限，请切换到管理员权限后重试检测。".into()));
                    }
                    Err(code) => {
                        return Err(AppError::Io(format!(
                            "调用 Windows Restart Manager 检测占用失败（错误码 {code}）"
                        )));
                    }
                }
            };

            let mut matched_by_pid: HashMap<u32, Vec<String>> = HashMap::new();
            if files.len() > 1 && !raw_holders.is_empty() {
                let mut budget = 100usize;
                // The initial query already covered the root of the search tree.
                let (left, right) = files.split_at(files.len() / 2);
                attribute_locked_files(left, &mut matched_by_pid, &mut budget);
                attribute_locked_files(right, &mut matched_by_pid, &mut budget);
            } else if !raw_holders.is_empty() {
                let target_str = files[0].to_string_lossy().into_owned();
                for info in &raw_holders {
                    matched_by_pid
                        .entry(info.Process.dwProcessId)
                        .or_default()
                        .push(target_str.clone());
                }
            }

            let mut dedup: HashMap<u32, FileLockHolder> = HashMap::new();
            for info in raw_holders {
                let pid = info.Process.dwProcessId;
                if dedup.contains_key(&pid) {
                    continue;
                }
                let (app_type, critical) = rm_app_type_label(info.ApplicationType);
                let service_raw = utf16_array_to_string(&info.strServiceShortName);
                let service_name = if service_raw.is_empty() {
                    None
                } else {
                    Some(service_raw)
                };
                let executable_path = process_image_path(pid)
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned());
                let raw_name = utf16_array_to_string(&info.strAppName);
                let name = if !raw_name.is_empty() {
                    raw_name
                } else if let Some(exe) = &executable_path {
                    std::path::Path::new(exe)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("PID {pid}"))
                } else {
                    format!("PID {pid}")
                };
                let matched_paths = matched_by_pid.remove(&pid).unwrap_or_default();
                dedup.insert(
                    pid,
                    FileLockHolder {
                        pid,
                        name,
                        app_type: app_type.into(),
                        service_name,
                        executable_path,
                        user: None,
                        fd: None,
                        matched_paths,
                        critical: critical || pid <= 4,
                    },
                );
            }

            let mut holders: Vec<FileLockHolder> = dedup.into_values().collect();
            holders.sort_by_cached_key(|holder| (holder.name.to_lowercase(), holder.pid));

            Ok(FileLockReport {
                target_path: target.to_string_lossy().into_owned(),
                is_dir,
                scanned_files: files.len(),
                truncated,
                source: "restart_manager".into(),
                holders,
            })
        })
        .await
        .map_err(|e| AppError::Io(format!("检测任务异常：{e}")))?
    }

    pub fn maybe_run_elevated_pty_bridge() -> Option<i32> {
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            if arg == BRIDGE_ARG {
                let Some(bridge_id) = args.next() else {
                    return Some(2);
                };
                let Some(kind_slug) = args.next() else {
                    return Some(2);
                };
                if bridge_id.is_empty()
                    || bridge_id.len() > 64
                    || !bridge_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    return Some(2);
                }
                let Some(kind) = parse_shell_kind_slug(&kind_slug) else {
                    return Some(2);
                };
                unsafe {
                    let _ = FreeConsole();
                }
                return Some(match run_pty_bridge_worker(&bridge_id, kind) {
                    Ok(()) => 0,
                    Err(_) => 1,
                });
            }
        }
        None
    }

    #[cfg(test)]
    pub fn test_bridge_round_trip() -> String {
        let bridge_id = Uuid::new_v4().simple().to_string();
        let (out_name, in_name) = pipe_paths(&bridge_id);
        let out_guard = create_single_pipe(&out_name, PIPE_ACCESS_INBOUND).expect("out pipe");
        let in_guard = create_single_pipe(&in_name, PIPE_ACCESS_OUTBOUND).expect("in pipe");

        let worker_id = bridge_id.clone();
        let worker = std::thread::spawn(move || {
            let _ = run_pty_bridge_worker(&worker_id, LocalShellKind::Cmd);
        });

        let current_pid = std::process::id();
        let (out_file, peer_pid) = connect_pipe_with_timeout(
            out_guard,
            &out_name,
            GENERIC_WRITE_ACCESS,
            Duration::from_secs(5),
            Some(current_pid),
        )
        .expect("connect out");
        let (in_file, in_pid) = connect_pipe_with_timeout(
            in_guard,
            &in_name,
            GENERIC_READ_ACCESS,
            Duration::from_secs(5),
            Some(peer_pid),
        )
        .expect("connect in");
        assert_eq!(peer_pid, current_pid);
        assert_eq!(in_pid, current_pid);

        let (events, mut rx) = broadcast::channel(256);
        let session_id = "test-bridge".to_owned();
        spawn_bridge_reader(session_id.clone(), out_file, events.clone());
        let session = LocalPtySession::Bridge(BridgeSession {
            in_pipe: Mutex::new(Some(in_file)),
            closed: AtomicBool::new(false),
            events,
        });

        let _ = session.resize(100, 30);
        let _ = session.write_input(b"echo BRIDGE_OK\r\n");

        let start = Instant::now();
        let mut collected = String::new();
        while start.elapsed() < Duration::from_secs(4) {
            match rx.try_recv() {
                Ok(SessionEvent::Output { data, .. }) => {
                    let bytes = BASE64.decode(data).unwrap_or_default();
                    collected.push_str(&String::from_utf8_lossy(&bytes));
                    if collected.contains("BRIDGE_OK") {
                        break;
                    }
                }
                Ok(SessionEvent::Status {
                    status: SessionStatus::Closed,
                    ..
                }) => break,
                _ => std::thread::sleep(Duration::from_millis(30)),
            }
        }

        session.close();
        let _ = worker.join();
        collected
    }

    #[cfg(test)]
    pub fn test_pipe_security_and_pid_rejection() {
        let sid = current_user_sid_string().expect("current user SID");
        assert!(sid.starts_with("S-1-"), "expected Windows SID, got {sid}");

        let bridge_id = Uuid::new_v4().simple().to_string();
        let (pipe_name, _) = pipe_paths(&bridge_id);
        let guard = create_single_pipe(&pipe_name, PIPE_ACCESS_INBOUND).expect("hardened pipe");

        let file = open_pipe_client(&pipe_name, GENERIC_WRITE_ACCESS, Duration::from_secs(3))
            .expect("client connect");
        let handle = file.as_raw_handle() as HANDLE;
        let server_pid =
            verify_pipe_server_pid(handle, Some(std::process::id())).expect("matching server pid");
        assert_eq!(server_pid, std::process::id());
        let wrong_pid = std::process::id().wrapping_add(1);
        assert!(verify_pipe_server_pid(handle, Some(wrong_pid)).is_err());
        let rejected = connect_pipe_with_timeout(
            guard,
            &pipe_name,
            GENERIC_WRITE_ACCESS,
            Duration::from_secs(3),
            Some(wrong_pid),
        );
        assert!(
            matches!(rejected, Err(AppError::Validation(_))),
            "mismatched client pid must be rejected by pipe server"
        );
    }
}

#[cfg(not(windows))]
mod platform {
    use super::*;

    pub fn is_process_elevated() -> bool {
        false
    }

    pub fn elevation_status() -> ElevationStatus {
        ElevationStatus {
            is_elevated: false,
            uac_split_token: true,
            can_deelevate: false,
        }
    }

    pub fn relaunch_as_admin() -> Result<(), AppError> {
        Err(AppError::Validation("仅 Windows 支持以管理员权限重启".into()))
    }

    pub fn relaunch_as_standard() -> Result<(), AppError> {
        Err(AppError::Validation("仅 Windows 支持切换标准权限重启".into()))
    }

    pub async fn list_wsl_distros() -> Result<Vec<String>, AppError> {
        Ok(Vec::new())
    }

    pub async fn exec_wsl_command(_distro: Option<&str>, _command: &str) -> Result<String, AppError> {
        Err(AppError::Validation("仅 Windows 支持本地 WSL 命令".into()))
    }

    pub async fn list_windows_processes() -> Result<Vec<ProcessDetail>, AppError> {
        Err(AppError::Validation("仅 Windows 支持本机进程面板".into()))
    }

    pub async fn kill_windows_process(_pid: u32, _force: bool) -> Result<(), AppError> {
        Err(AppError::Validation("仅 Windows 支持结束本机进程".into()))
    }

    pub async fn list_windows_listening_ports() -> Result<Vec<ListeningPort>, AppError> {
        Err(AppError::Validation("仅 Windows 支持本机端口排查".into()))
    }

    pub async fn detect_windows_file_locks(_path: String) -> Result<FileLockReport, AppError> {
        Err(AppError::Validation("仅 Windows 支持 Restart Manager 本地文件占用检测".into()))
    }

    pub fn maybe_run_elevated_pty_bridge() -> Option<i32> {
        None
    }

    pub struct LocalPtySession {
        pub events: broadcast::Sender<SessionEvent>,
    }

    impl LocalPtySession {
        pub fn events(&self) -> &broadcast::Sender<SessionEvent> {
            &self.events
        }

        pub fn write_input(&self, _bytes: &[u8]) -> Result<(), AppError> {
            Err(AppError::Validation("仅 Windows 支持本地 ConPTY".into()))
        }

        pub fn resize(&self, _cols: i16, _rows: i16) -> Result<(), AppError> {
            Ok(())
        }

        pub fn close(&self) {}
    }

    pub fn spawn_conpty(
        _id: String,
        _kind: LocalShellKind,
        _events: broadcast::Sender<SessionEvent>,
    ) -> Result<LocalPtySession, AppError> {
        Err(AppError::Validation("当前平台不支持本地 ConPTY".into()))
    }

    pub fn spawn_elevated_bridge_session(
        _id: String,
        _kind: LocalShellKind,
        _events: broadcast::Sender<SessionEvent>,
    ) -> Result<LocalPtySession, AppError> {
        Err(AppError::Validation("仅 Windows 支持管理员权限内置终端".into()))
    }

    pub fn spawn_wsl_docker_exec(
        _id: String,
        _distro: Option<&str>,
        _container_id: &str,
        _events: broadcast::Sender<SessionEvent>,
    ) -> Result<LocalPtySession, AppError> {
        Err(AppError::Validation("仅 Windows 支持 WSL 容器终端".into()))
    }
}

use platform::{spawn_conpty, spawn_elevated_bridge_session, LocalPtySession};

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn cmd_conpty_captures_output_cleanly() {
        let mgr = LocalPtyManager::new();
        let (id, mut rx) = mgr.spawn(LocalShellKind::Cmd).expect("spawn cmd");
        let start = std::time::Instant::now();
        let mut out = String::new();
        while start.elapsed() < std::time::Duration::from_secs(3) {
            match rx.try_recv() {
                Ok(SessionEvent::Output { data, .. }) => {
                    let bytes = BASE64.decode(data).unwrap_or_default();
                    out.push_str(&String::from_utf8_lossy(&bytes));
                    if out.contains("Microsoft") || out.contains('>') {
                        break;
                    }
                }
                Ok(SessionEvent::Status {
                    status: SessionStatus::Closed,
                    ..
                }) => {
                    break;
                }
                Err(tokio::sync::broadcast::error::TryRecvError::Empty) => {
                    std::thread::sleep(std::time::Duration::from_millis(40));
                }
                _ => {}
            }
        }
        let _ = mgr.disconnect(&id);
        assert!(
            !out.is_empty(),
            "ConPTY should capture local shell output instead of leaking to parent stdio"
        );
    }

    #[test]
    fn shell_resolution_and_elevation_check_succeed() {
        let status = elevation_status();
        assert_eq!(status.is_elevated, is_process_elevated());
        if !status.is_elevated {
            assert!(!status.can_deelevate);
        }
        let (pwsh_exe, pwsh_args) = platform::resolve_shell_spec(LocalShellKind::PowerShell);
        assert!(pwsh_exe == "pwsh.exe" || pwsh_exe == "powershell.exe");
        assert_eq!(pwsh_args, "-NoLogo");
        assert_eq!(platform::resolve_shell_spec(LocalShellKind::Cmd), ("cmd.exe", ""));
        assert_eq!(platform::resolve_shell_spec(LocalShellKind::Wsl), ("wsl.exe", "--cd ~"));
    }

    #[test]
    fn pipe_bridge_round_trip_works_without_uac() {
        let out = platform::test_bridge_round_trip();
        assert!(
            out.contains("BRIDGE_OK"),
            "Named-pipe ConPTY bridge should capture echoed output, got: {out:?}"
        );
    }

    #[test]
    fn pipe_bridge_dacl_and_peer_pid_verification_work() {
        platform::test_pipe_security_and_pid_rejection();
    }

    #[test]
    fn parses_wsl_utf16_and_utf8_distro_lists() {
        let mut utf16 = vec![0xFFu8, 0xFE];
        for ch in "Ubuntu\r\ndocker-desktop-data\r\nDebian\r\n".encode_utf16() {
            utf16.extend_from_slice(&ch.to_le_bytes());
        }
        assert_eq!(
            platform::decode_wsl_list_output(&utf16),
            vec!["Ubuntu".to_owned(), "Debian".to_owned()]
        );
        assert_eq!(
            platform::decode_wsl_list_output(b"Ubuntu-22.04\ndocker-desktop\n"),
            vec!["Ubuntu-22.04".to_owned(), "docker-desktop".to_owned()]
        );
    }

    #[test]
    fn parses_windows_tasklist_and_netstat_ports() {
        let csv = "\"System\",\"4\",\"Services\",\"0\",\"84 K\"\r\n\"node.exe\",\"12345\",\"Console\",\"1\",\"102,400 K\"\r\n";
        let procs = platform::parse_windows_tasklist_csv(csv);
        assert_eq!(procs.len(), 2);
        assert_eq!(procs[0].pid, 12345);
        assert_eq!(procs[0].command, "node.exe");
        assert_eq!(procs[0].memory_bytes, 102400 * 1024);

        let mut pid_names = HashMap::new();
        for p in &procs {
            pid_names.insert(p.pid, p.command.clone());
        }
        let netstat = "\
Active Connections\r\n\
  Proto  Local Address          Foreign Address        State           PID\r\n\
  TCP    127.0.0.1:5173         0.0.0.0:0              LISTENING       12345\r\n\
  TCP    0.0.0.0:445            0.0.0.0:0              LISTENING       4\r\n\
  TCP    127.0.0.1:5173         127.0.0.1:54321        ESTABLISHED     12345\r\n\
  UDP    [::]:5353              *:*                                    12345\r\n";
        let ports = platform::parse_windows_netstat(netstat, &pid_names);
        assert_eq!(ports.len(), 3);
        assert_eq!(ports[0].port, 445);
        assert_eq!(ports[1].port, 5173);
        assert_eq!(ports[1].process_name, "node.exe");
        assert_eq!(ports[2].protocol, "UDP");
        assert_eq!(ports[2].port, 5353);
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn detects_current_process_locking_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let file_path = dir.path().join("locked-sample.txt");
        let file = std::fs::OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&file_path)
            .unwrap();
        let my_pid = std::process::id();

        let report = detect_windows_file_locks(file_path.to_string_lossy().into_owned())
            .await
            .unwrap();
        assert_eq!(report.source, "restart_manager");
        assert!(!report.is_dir);
        assert!(
            report.holders.iter().any(|h| h.pid == my_pid),
            "expected current pid {my_pid} in holders: {:?}",
            report.holders
        );

        std::fs::write(dir.path().join("free.txt"), b"free").unwrap();
        let dir_report = detect_windows_file_locks(dir.path().to_string_lossy().into_owned())
            .await
            .unwrap();
        assert!(dir_report.is_dir);
        assert!(
            dir_report.holders.iter().any(|h| h.pid == my_pid
                && h.matched_paths == [file_path.to_string_lossy().as_ref()]),
            "expected current pid {my_pid} in dir holders: {:?}",
            dir_report.holders
        );

        drop(file);
        let after = detect_windows_file_locks(file_path.to_string_lossy().into_owned())
            .await
            .unwrap();
        assert!(
            !after.holders.iter().any(|h| h.pid == my_pid),
            "expected lock released after drop: {:?}",
            after.holders
        );
    }
}
