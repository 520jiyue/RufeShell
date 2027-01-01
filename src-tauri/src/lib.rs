mod credentials;
pub mod domain;
mod forwarding;
mod host_keys;
mod local_pty;
mod ops;
pub mod proxy;
mod ssh_config;
pub mod sessions;
mod single_instance;
mod store;
mod transfers;
mod window_state;

use std::sync::Arc;

use domain::{
    AppError, ConflictPolicy, ConnectionBundle, ConnectionDraft, DockerComposeProject,
    DockerContainer, DockerImage, ExportedConnection, FileDiffEntry, FileLockReport,
    ForwardRuleDraft, ForwardRuleInfo, ListeningPort, LocalEntry, LocalShellKind, ProcessDetail,
    RemoteEntry, SystemMetrics, SystemdUnit, TransferConflict, TransferDirection, TransferTask,
    WorkbenchState,
};
pub use domain::{AuthKind, ConnectionProfile};
use forwarding::ForwardManager;
pub use host_keys::HostKeyStore;
use local_pty::LocalPtyManager;
pub use sessions::{discover_host_key as discover_remote_host_key, host_key_fingerprint, SessionEvent, SessionManager};
use sessions::{AuthChallenge, AuthReply, ConnectionAttempt, RouteHop};
use store::{Store, WorkbenchStore};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, State, WindowEvent,
};
use transfers::TransferManager;
use window_state::WindowStateManager;

#[cfg(target_os = "windows")]
#[repr(C)]
struct DwmMargins {
    cx_left_width: i32,
    cx_right_width: i32,
    cy_top_height: i32,
    cy_bottom_height: i32,
}

#[cfg(target_os = "windows")]
#[link(name = "dwmapi")]
extern "system" {
    fn DwmSetWindowAttribute(
        hwnd: *mut std::ffi::c_void,
        dw_attribute: u32,
        pv_attribute: *const u32,
        cb_attribute: u32,
    ) -> i32;
    fn DwmExtendFrameIntoClientArea(
        hwnd: *mut std::ffi::c_void,
        p_mar_inset: *const DwmMargins,
    ) -> i32;
}

#[cfg(target_os = "windows")]
fn hide_frameless_window_border(app: &tauri::App) {
    if let Some(window) = app.get_webview_window("main") {
        if let Ok(hwnd) = window.hwnd() {
            const DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1: u32 = 19;
            const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
            const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
            const DWMWA_BORDER_COLOR: u32 = 34;
            const DWMWA_CAPTION_COLOR: u32 = 35;
            const DWMWCP_ROUND: u32 = 2;
            const DWMWA_COLOR_NONE: u32 = 0xFFFFFFFE;
            // COLORREF (0x00BBGGRR) matching --bg-titlebar (#0f1518)
            const DARK_TITLEBAR_COLORREF: u32 = 0x0018_150F;
            const DARK_MODE_ENABLED: u32 = 1;
            let shadow_margins = DwmMargins {
                cx_left_width: 0,
                cx_right_width: 0,
                cy_top_height: 0,
                cy_bottom_height: 1,
            };

            unsafe {
                let _ = DwmSetWindowAttribute(
                    hwnd.0,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    &DARK_MODE_ENABLED,
                    std::mem::size_of::<u32>() as u32,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd.0,
                    DWMWA_USE_IMMERSIVE_DARK_MODE_BEFORE_20H1,
                    &DARK_MODE_ENABLED,
                    std::mem::size_of::<u32>() as u32,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd.0,
                    DWMWA_WINDOW_CORNER_PREFERENCE,
                    &DWMWCP_ROUND,
                    std::mem::size_of::<u32>() as u32,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd.0,
                    DWMWA_BORDER_COLOR,
                    &DWMWA_COLOR_NONE,
                    std::mem::size_of::<u32>() as u32,
                );
                let _ = DwmSetWindowAttribute(
                    hwnd.0,
                    DWMWA_CAPTION_COLOR,
                    &DARK_TITLEBAR_COLORREF,
                    std::mem::size_of::<u32>() as u32,
                );
                let _ = DwmExtendFrameIntoClientArea(hwnd.0, &shadow_margins);
            }
        }
    }
}

pub fn maybe_run_elevated_pty_bridge() -> Option<i32> {
    local_pty::maybe_run_elevated_pty_bridge()
}

#[doc(hidden)]
pub fn credential_round_trip_test(id: &str, password: &str) -> Result<(), AppError> {
    credentials::save(id, password)?;
    let result = credentials::get(id).map(|stored| stored == password);
    let cleanup = credentials::delete(id);
    match (result, cleanup) {
        (Ok(true), Ok(())) => Ok(()),
        (Ok(false), _) => Err(AppError::Credential("临时凭据读回内容不一致".into())),
        (Err(error), _) => Err(error),
        (_, Err(error)) => Err(error),
    }
}

struct TrayMenuHandles {
    show: MenuItem<tauri::Wry>,
    quit: MenuItem<tauri::Wry>,
}

fn tray_menu_labels(language: &str) -> (&'static str, &'static str) {
    if language.trim().to_ascii_lowercase().starts_with("en") {
        ("Show RufeShell", "Quit RufeShell")
    } else {
        ("显示 RufeShell", "退出 RufeShell")
    }
}

fn restore_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn persist_window_state(app: &AppHandle) {
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let Some(manager) = app.try_state::<WindowStateManager>() else {
        return;
    };
    let _ = manager.capture_and_save(&window.as_ref().window());
}

fn setup_system_tray(app: &tauri::App, language: &str) -> tauri::Result<()> {
    let (show_label, quit_label) = tray_menu_labels(language);
    let show_item = MenuItem::with_id(app, "tray-show", show_label, true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "tray-quit", quit_label, true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("main-tray")
        .menu(&menu)
        .tooltip("RufeShell")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "tray-show" => restore_main_window(app),
            "tray-quit" => {
                persist_window_state(app);
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                restore_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;

    if let Ok(mut guard) = app.state::<AppState>().tray_items.lock() {
        *guard = Some(TrayMenuHandles {
            show: show_item,
            quit: quit_item,
        });
    }
    Ok(())
}

struct AppState {
    store: Store,
    workbench: WorkbenchStore,
    host_keys: Arc<HostKeyStore>,
    attempts: std::sync::Mutex<std::collections::HashMap<String, Arc<ConnectionAttempt>>>,
    sessions: Arc<SessionManager>,
    local_pty: LocalPtyManager,
    transfers: TransferManager,
    forwards: ForwardManager,
    tray_items: std::sync::Mutex<Option<TrayMenuHandles>>,
    instance_guard: std::sync::Mutex<Option<single_instance::SingleInstanceGuard>>,
}

impl AppState {
    fn revoke_agent(&self, profile_id: &str) {
        // An attempt can be waiting for a fingerprint or a second factor.
        for attempt in self.attempts.lock().expect("认证锁不可用").values() {
            attempt.revoke_agent(profile_id);
        }
        self.sessions.revoke_agent(profile_id);
    }
}

#[tauri::command]
fn list_connections(state: State<'_, AppState>) -> Result<Vec<ConnectionProfile>, AppError> {
    state.store.list()
}

fn validate_connection_meta(
    profile: &ConnectionProfile,
    meta: &domain::ConnectionMeta,
    existing: &[ConnectionProfile],
    wb: &WorkbenchState,
) -> Result<(), AppError> {
    if let Some(proxy) = &meta.proxy {
        proxy.validate()?;
    }
    if let Some(alias) = meta
        .host_key_alias
        .as_deref()
        .map(str::trim)
        .filter(|alias| !alias.is_empty())
    {
        if alias.starts_with('#') || alias.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(AppError::InvalidRoute);
        }
    }
    let mut profiles: Vec<ConnectionProfile> = existing
        .iter()
        .filter(|item| item.id != profile.id)
        .cloned()
        .collect();
    profiles.push(profile.clone());
    let mut preview_wb = wb.clone();
    preview_wb
        .connection_meta
        .insert(profile.id.clone(), meta.clone());
    route_profiles(&profile.id, &profiles, &preview_wb)?;
    let mut visited = std::collections::HashSet::from([profile.id.clone()]);
    let mut queue = std::collections::VecDeque::from([profile.id.clone()]);
    while let Some(target_id) = queue.pop_front() {
        for (dep_id, dep_meta) in &preview_wb.connection_meta {
            if dep_meta.jump_profile_ids.contains(&target_id) && visited.insert(dep_id.clone()) {
                route_profiles(dep_id, &profiles, &preview_wb)?;
                queue.push_back(dep_id.clone());
            }
        }
    }
    Ok(())
}

#[tauri::command]
fn save_connection(
    draft: ConnectionDraft,
    password: Option<String>,
    meta: Option<domain::ConnectionMeta>,
    proxy_password: Option<String>,
    state: State<'_, AppState>,
) -> Result<ConnectionProfile, AppError> {
    let profile = ConnectionProfile::from_draft(draft)?;
    let existing = state.store.list()?;
    let original_wb = state.workbench.load()?;
    if let Some(meta) = &meta {
        validate_connection_meta(&profile, meta, &existing, &original_wb)?;
    }
    let secret =
        password.filter(|value| profile.auth != AuthKind::KeyboardInteractive && !value.is_empty());
    let ssh_secret = match profile.auth {
        AuthKind::KeyboardInteractive => None,
        domain::AuthKind::Password => Some(
            secret.ok_or_else(|| AppError::Validation("使用密码认证时必须填写密码".into()))?,
        ),
        domain::AuthKind::PrivateKey => secret,
    };
    let proxy_secret = proxy_password.filter(|value| !value.is_empty());
    let proxy_cred_id = format!("proxy:{}", profile.id);
    let save_proxy_cred = meta
        .as_ref()
        .and_then(|m| m.proxy.as_ref())
        .is_some_and(|p| !p.username.is_empty())
        && proxy_secret.is_some();

    let mut saved_ssh_cred = false;
    let mut saved_proxy_cred = false;
    let mut saved_wb = false;
    let rollback = |saved_ssh: bool, saved_proxy: bool, saved_wb: bool| {
        if saved_wb {
            let _ = state.workbench.save(original_wb.clone());
        }
        if saved_proxy {
            let _ = credentials::delete(&proxy_cred_id);
        }
        if saved_ssh {
            let _ = credentials::delete(&profile.id);
        }
    };

    if let Some(secret) = ssh_secret {
        credentials::save(&profile.id, &secret)?;
        saved_ssh_cred = true;
    }
    if save_proxy_cred {
        if let Err(err) = credentials::save(&proxy_cred_id, proxy_secret.as_deref().unwrap()) {
            rollback(saved_ssh_cred, saved_proxy_cred, saved_wb);
            return Err(err);
        }
        saved_proxy_cred = true;
    }
    if let Some(meta) = meta {
        // Persist route/proxy metadata before exposing the profile in connections.json.
        let mut next_wb = original_wb.clone();
        next_wb.connection_meta.insert(profile.id.clone(), meta);
        if let Err(err) = state.workbench.save(next_wb) {
            rollback(saved_ssh_cred, saved_proxy_cred, saved_wb);
            return Err(err);
        }
        saved_wb = true;
    }
    if let Err(err) = state.store.upsert(profile.clone()) {
        rollback(saved_ssh_cred, saved_proxy_cred, saved_wb);
        return Err(err);
    }
    Ok(profile)
}

#[tauri::command]
fn update_connection(
    id: String,
    draft: ConnectionDraft,
    password: Option<String>,
    meta: Option<domain::ConnectionMeta>,
    proxy_password: Option<String>,
    state: State<'_, AppState>,
) -> Result<ConnectionProfile, AppError> {
    let existing_list = state.store.list()?;
    let existing = existing_list
        .iter()
        .find(|item| item.id == id)
        .cloned()
        .ok_or_else(|| AppError::Validation("连接配置不存在".into()))?;
    let prev_auth = existing.auth.clone();
    let prev_key_path = existing.private_key_path.clone();
    let profile = ConnectionProfile::with_id(id.clone(), draft)?;
    let original_wb = state.workbench.load()?;
    let prev_meta = original_wb.connection_meta.get(&id).cloned();
    let endpoint_changed = existing.host != profile.host
        || existing.port != profile.port
        || existing.username != profile.username;
    if let Some(next_meta) = &meta {
        validate_connection_meta(&profile, next_meta, &existing_list, &original_wb)?;
    }

    let proxy_cred_id = format!("proxy:{id}");
    let proxy_secret = proxy_password.filter(|value| !value.is_empty());
    let mut clear_proxy_cred = false;
    let mut wrote_proxy_cred = false;
    let mut prev_proxy_secret: Option<String> = None;
    if let Some(next_meta) = &meta {
        let prev_proxy = prev_meta.as_ref().and_then(|m| m.proxy.as_ref());
        let next_proxy = next_meta.proxy.as_ref();
        let has_proxy_user = next_proxy.is_some_and(|p| !p.username.is_empty());
        let proxy_endpoint_changed = prev_proxy.is_some_and(|prev| {
            next_proxy.is_some_and(|next| {
                prev.kind != next.kind
                    || prev.host != next.host
                    || prev.port != next.port
                    || prev.username != next.username
            })
        });
        if has_proxy_user {
            if let Some(secret) = &proxy_secret {
                prev_proxy_secret = credentials::get(&proxy_cred_id).ok();
                credentials::save(&proxy_cred_id, secret)?;
                wrote_proxy_cred = true;
            } else if proxy_endpoint_changed {
                clear_proxy_cred = true;
            }
        } else if prev_proxy.is_some_and(|p| !p.username.is_empty()) {
            clear_proxy_cred = true;
        }
    }

    let restore_proxy_cred = || {
        if !wrote_proxy_cred {
            return;
        }
        if let Some(prev) = &prev_proxy_secret {
            let _ = credentials::save(&proxy_cred_id, prev);
        } else {
            let _ = credentials::delete(&proxy_cred_id);
        }
    };

    let mut next_wb = original_wb.clone();
    let mut wb_changed = false;
    let mut should_revoke = endpoint_changed;
    if let Some(next_meta) = meta {
        if prev_meta.as_ref().is_some_and(|m| {
            m.agent_forward
                && (!next_meta.agent_forward || m.host_key_alias != next_meta.host_key_alias)
        }) {
            should_revoke = true;
        }
        next_wb.connection_meta.insert(id.clone(), next_meta);
        wb_changed = true;
    } else if endpoint_changed {
        if let Some(meta) = next_wb
            .connection_meta
            .get_mut(&id)
            .filter(|meta| meta.agent_forward)
        {
            meta.agent_forward = false;
            wb_changed = true;
        }
    }

    if wb_changed {
        if let Err(err) = state.workbench.save(next_wb) {
            restore_proxy_cred();
            return Err(err);
        }
    }

    let secret =
        password.filter(|value| profile.auth != AuthKind::KeyboardInteractive && !value.is_empty());
    let commit = (|| -> Result<(), AppError> {
        if prev_auth != profile.auth
            || (profile.auth == domain::AuthKind::PrivateKey
                && prev_key_path != profile.private_key_path
                && secret.is_none())
        {
            credentials::delete(&profile.id)?;
        }
        if let Some(secret) = secret {
            credentials::save(&profile.id, &secret)?;
        }
        if clear_proxy_cred {
            credentials::delete(&proxy_cred_id)?;
        }
        state.store.upsert(profile.clone())
    })();

    if let Err(err) = commit {
        if wb_changed {
            let _ = state.workbench.save(original_wb);
        }
        restore_proxy_cred();
        return Err(err);
    }
    if should_revoke {
        state.revoke_agent(&id);
    }
    Ok(profile)
}

#[tauri::command]
fn duplicate_connection(
    id: String,
    state: State<'_, AppState>,
) -> Result<ConnectionProfile, AppError> {
    let source = state.store.get(&id)?;
    let original_wb = state.workbench.load()?;
    let mut copy = source.clone();
    copy.id = uuid::Uuid::new_v4().to_string();
    copy.name = format!("{} (副本)", source.name);
    copy.updated_at = chrono::Utc::now().timestamp();
    let proxy_cred_id = format!("proxy:{}", copy.id);

    let mut copied_proxy = false;
    let mut saved_wb = false;
    let rollback = |copied_proxy: bool, saved_wb: bool| {
        if saved_wb {
            let _ = state.workbench.save(original_wb.clone());
        }
        if copied_proxy {
            let _ = credentials::delete(&proxy_cred_id);
        }
        let _ = credentials::delete(&copy.id);
    };

    credentials::copy(&source.id, &copy.id)?;

    if let Some(mut meta) = original_wb.connection_meta.get(&source.id).cloned() {
        meta.agent_forward = false;
        if meta.proxy.is_some() {
            if let Err(err) = credentials::copy(&format!("proxy:{}", source.id), &proxy_cred_id) {
                rollback(copied_proxy, saved_wb);
                return Err(err);
            }
            copied_proxy = true;
        }
        let mut next_wb = original_wb.clone();
        next_wb.connection_meta.insert(copy.id.clone(), meta);
        if let Err(err) = state.workbench.save(next_wb) {
            rollback(copied_proxy, saved_wb);
            return Err(err);
        }
        saved_wb = true;
    }

    if let Err(err) = state.store.upsert(copy.clone()) {
        rollback(copied_proxy, saved_wb);
        return Err(err);
    }
    Ok(copy)
}

#[tauri::command]
fn delete_connection(id: String, state: State<'_, AppState>) -> Result<(), AppError> {
    state.store.delete(&id)?;
    state.revoke_agent(&id);
    let mut wb = state.workbench.load()?;
    if wb.connection_meta.remove(&id).is_some() {
        state.workbench.save(wb)?;
    }
    credentials::delete(&format!("proxy:{id}"))?;
    credentials::delete(&id)
}

#[tauri::command]
fn save_proxy_password(profile_id: String, password: Option<String>, state: State<'_, AppState>) -> Result<(), AppError> {
    state.store.get(&profile_id)?;
    let credential_id = format!("proxy:{profile_id}");
    match password.filter(|value| !value.is_empty()) {
        Some(secret) => credentials::save(&credential_id, &secret),
        None => credentials::delete(&credential_id),
    }
}

#[tauri::command]
fn export_connections(path: String, state: State<'_, AppState>) -> Result<usize, AppError> {
    let profiles = state.store.list()?;
    let wb = state.workbench.load()?;
    let count = profiles.len();
    let bundle = connection_bundle(profiles, &wb)?;
    let json = serde_json::to_vec_pretty(&bundle)
        .map_err(|error| AppError::Storage(error.to_string()))?;
    std::fs::write(&path, json).map_err(|error| AppError::Io(error.to_string()))?;
    Ok(count)
}

#[tauri::command]
fn import_connections(path: String, state: State<'_, AppState>) -> Result<usize, AppError> {
    let bytes = std::fs::read(&path).map_err(|error| AppError::Io(error.to_string()))?;
    let bundle: ConnectionBundle = serde_json::from_slice(&bytes)
        .map_err(|error| AppError::Validation(format!("导入文件格式无效：{error}")))?;
    // A portable bundle cannot authorize this machine's agent.
    let mut bundle = bundle;
    for connection in &mut bundle.connections {
        connection.meta.agent_forward = false;
    }
    save_bundle(bundle, &state)
}

fn save_bundle(bundle: ConnectionBundle, state: &AppState) -> Result<usize, AppError> {
    let existing = state.store.list()?;
    let original = state.workbench.load()?;
    let mut wb = original.clone();
    let imported = unpack_connections(bundle, &existing, &mut wb)?;
    let count = imported.len();
    if count > 0 {
        // Store route references before making the new profiles available to connect.
        state.workbench.save(wb)?;
        if let Err(error) = state.store.insert_all(imported) {
            state.workbench.save(original)?;
            return Err(error);
        }
    }
    Ok(count)
}

fn connection_bundle(
    profiles: Vec<ConnectionProfile>,
    wb: &WorkbenchState,
) -> Result<ConnectionBundle, AppError> {
    let mut connections = Vec::new();
    for profile in &profiles {
        let mut meta = wb
            .connection_meta
            .get(&profile.id)
            .cloned()
            .unwrap_or_default();
        // Bundle-local references prevent an imported ID from selecting a local credential.
        meta.agent_forward = false;
        for jump in &mut meta.jump_profile_ids {
            let index = profiles
                .iter()
                .position(|p| p.id == *jump)
                .ok_or_else(|| {
                    AppError::Validation(format!(
                        "连接「{}」引用了已删除的跳板主机，请先更新其跳板配置后再导出",
                        profile.name
                    ))
                })?;
            *jump = format!("entry:{index}");
        }
        connections.push(ExportedConnection {
            name: profile.name.clone(),
            host: profile.host.clone(),
            port: profile.port,
            username: profile.username.clone(),
            auth: profile.auth.clone(),
            private_key_path: profile.private_key_path.clone(),
            meta,
        });
    }
    Ok(ConnectionBundle {
        schema_version: 1,
        exported_at: chrono::Utc::now().timestamp(),
        connections,
    })
}

fn unpack_connections(
    bundle: ConnectionBundle,
    existing: &[ConnectionProfile],
    wb: &mut WorkbenchState,
) -> Result<Vec<ConnectionProfile>, AppError> {
    let mut profiles = existing.to_vec();
    let mut ids = Vec::new();
    let mut metadata = Vec::new();
    for entry in bundle.connections {
        let profile = ConnectionProfile::from_draft(ConnectionDraft {
            name: entry.name,
            host: entry.host,
            port: entry.port,
            username: entry.username,
            auth: entry.auth,
            private_key_path: entry.private_key_path,
        })?;
        let duplicate = profiles.iter().find(|item| {
            item.name == profile.name
                && item.host == profile.host
                && item.port == profile.port
                && item.username == profile.username
        });
        if let Some(known) = duplicate {
            ids.push(known.id.clone());
        } else {
            ids.push(profile.id.clone());
            metadata.push((profile.id.clone(), entry.meta));
            profiles.push(profile);
        }
    }
    for (id, mut meta) in metadata {
        if let Some(proxy) = &meta.proxy {
            proxy.validate()?;
        }
        if let Some(alias) = meta
            .host_key_alias
            .as_deref()
            .map(str::trim)
            .filter(|alias| !alias.is_empty())
        {
            if alias.starts_with('#') || alias.chars().any(|c| c.is_whitespace() || c.is_control()) {
                return Err(AppError::InvalidRoute);
            }
        }
        for jump in &mut meta.jump_profile_ids {
            *jump = jump
                .strip_prefix("entry:")
                .and_then(|n| n.parse::<usize>().ok())
                .and_then(|index| ids.get(index))
                .cloned()
                .ok_or(AppError::InvalidRoute)?;
        }
        wb.connection_meta.insert(id, meta);
    }
    for profile in &profiles[existing.len()..] {
        route_profiles(&profile.id, &profiles, wb)?;
    }
    Ok(profiles.split_off(existing.len()))
}

#[tauri::command]
fn load_workbench_state(state: State<'_, AppState>) -> Result<WorkbenchState, AppError> {
    state.workbench.load()
}

#[tauri::command]
fn save_workbench_state<R: tauri::Runtime>(
    workbench_state: WorkbenchState,
    state: State<'_, AppState>,
    app: AppHandle<R>,
) -> Result<(), AppError> {
    let previous = state.workbench.load()?;
    let revoked: Vec<_> = previous
        .connection_meta
        .iter()
        .filter(|(id, meta)| {
            meta.agent_forward && !workbench_state.connection_meta.get(*id).is_some_and(|m| {
                m.agent_forward && m.host_key_alias == meta.host_key_alias
            })
        })
        .map(|(id, _)| id)
        .collect();
    let remember = workbench_state.settings.remember_window;
    state.workbench.save(workbench_state)?;
    if remember != previous.settings.remember_window {
        if let Some(window) = app.get_webview_window("main") {
            app.state::<WindowStateManager>()
                .set_enabled(&window.as_ref().window(), remember);
        }
    }
    for id in revoked {
        state.revoke_agent(id);
    }
    Ok(())
}

#[tauri::command]
fn save_text_log(path: String, content: String) -> Result<usize, AppError> {
    let bytes = content.as_bytes();
    std::fs::write(&path, bytes).map_err(|error| AppError::Io(error.to_string()))?;
    Ok(bytes.len())
}

#[cfg(test)]
mod connection_bundle_tests {
    use super::*;

    fn profile(id: &str, name: &str, host: &str) -> ConnectionProfile {
        ConnectionProfile::with_id(
            id.into(),
            ConnectionDraft {
                name: name.into(),
                host: host.into(),
                port: 22,
                username: "sample".into(),
                auth: AuthKind::KeyboardInteractive,
                private_key_path: None,
            },
        )
        .unwrap()
    }

    #[test]
    fn only_target_can_grant_agent_access_even_when_using_first_hop_proxy() {
        let mut wb = WorkbenchState::default();
        let route: Vec<_> = ["gateway", "app"]
            .into_iter()
            .map(|id| RouteHop {
                profile: profile(id, id, id),
                secret: None,
                expected_host_key: None,
                host_key_alias: None,
                proxy: None,
            })
            .collect();
        let gateway = wb.connection_meta.entry("gateway".into()).or_default();
        gateway.agent_forward = true;
        let proxy = proxy::ProxyConfig {
            kind: proxy::ProxyKind::Http,
            host: "proxy.invalid".into(),
            port: 8000,
            username: String::new(),
        };
        gateway.proxy = Some(proxy.clone());
        let options = route_options("app", &route, &wb).unwrap();
        assert!(!options.agent_forward);
        assert_eq!(options.proxy.unwrap().0.port, 8000);
        assert!(route_options("gateway", &route, &wb).is_err());
        let app = wb.connection_meta.entry("app".into()).or_default();
        app.agent_forward = true;
        app.proxy = Some(proxy::ProxyConfig { port: 9000, ..proxy });
        let options = route_options("app", &route, &wb).unwrap();
        assert!(options.agent_forward);
        assert_eq!(options.proxy.unwrap().0.port, 9000);
    }

    #[test]
    fn legacy_meta_and_nested_routes_are_bounded_before_dialing() {
        let mut wb = WorkbenchState::default();
        let profiles: Vec<_> = (0..10)
            .map(|n| {
                let name = format!("host{n}");
                profile(&name, &name, &name)
            })
            .collect();
        let legacy: domain::ConnectionMeta = serde_json::from_str(r#"{"favorite":true}"#).unwrap();
        assert!(legacy.jump_profile_ids.is_empty() && legacy.host_key_alias.is_none());
        assert!(!legacy.agent_forward && legacy.proxy.is_none());
        wb.connection_meta.insert("host0".into(), legacy);
        assert_eq!(route_profiles("host0", &profiles, &wb).unwrap().len(), 1);
        for pair in profiles.windows(2) {
            wb.connection_meta
                .entry(pair[0].id.clone())
                .or_default()
                .jump_profile_ids = vec![pair[1].id.clone()];
        }
        let route = route_profiles("host1", &profiles, &wb).unwrap();
        assert_eq!(route.first().unwrap().id, "host9");
        assert_eq!(route.last().unwrap().id, "host1");
        assert!(route_profiles("host0", &profiles, &wb).is_err());
        wb.connection_meta
            .get_mut("host8")
            .unwrap()
            .jump_profile_ids = vec!["host7".into()];
        assert!(route_profiles("host7", &profiles, &wb).is_err());
        wb.connection_meta
            .get_mut("host8")
            .unwrap()
            .jump_profile_ids = vec!["missing".into()];
        assert!(route_profiles("host7", &profiles, &wb).is_err());
    }

    #[test]
    fn exported_jump_references_rebind_without_exported_profile_ids() {
        let gateway = profile("old-gateway", "Gateway", "gateway.invalid");
        let relay = profile("old-relay", "Relay", "relay.invalid");
        let target = profile("old-target", "Target", "target.invalid");
        let mut workbench = WorkbenchState::default();
        workbench.connection_meta.insert(
            target.id.clone(),
            domain::ConnectionMeta {
                jump_profile_ids: vec![gateway.id.clone(), relay.id.clone()],
                host_key_alias: Some("target-key".into()),
                agent_forward: true,
                ..Default::default()
            },
        );

        let bundle =
            connection_bundle(vec![gateway.clone(), relay.clone(), target], &workbench).unwrap();
        assert!(!bundle.connections[2].meta.agent_forward);
        assert_eq!(
            bundle.connections[2].meta.jump_profile_ids,
            ["entry:0", "entry:1"]
        );
        let encoded = serde_json::to_value(&bundle).unwrap();
        let json = encoded.to_string();
        for field in [
            "password",
            "credential",
            "secret",
            "old-gateway",
            "old-relay",
            "old-target",
        ] {
            assert!(!json.contains(field));
        }
        assert!(encoded["connections"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry.get("id").is_none()));

        let mut imported_workbench = WorkbenchState::default();
        let imported = unpack_connections(bundle.clone(), &[], &mut imported_workbench).unwrap();
        assert_ne!(imported[0].id, gateway.id);
        assert_eq!(
            imported_workbench.connection_meta[&imported[2].id]
                .jump_profile_ids
                .as_slice(),
            [imported[0].id.as_str(), imported[1].id.as_str()]
        );
        assert_eq!(
            imported_workbench.connection_meta[&imported[2].id]
                .host_key_alias
                .as_deref(),
            Some("target-key")
        );

        let mut imported_workbench = WorkbenchState::default();
        let imported =
            unpack_connections(bundle, std::slice::from_ref(&gateway), &mut imported_workbench).unwrap();
        assert_eq!(
            imported_workbench.connection_meta[&imported[1].id]
                .jump_profile_ids
                .as_slice(),
            [gateway.id.as_str(), imported[0].id.as_str()]
        );
    }

    #[test]
    fn export_names_affected_connection_when_jump_host_is_deleted() {
        let target = profile("target-id", "Prod API", "app.invalid");
        let mut workbench = WorkbenchState::default();
        workbench.connection_meta.insert(
            target.id.clone(),
            domain::ConnectionMeta {
                jump_profile_ids: vec!["deleted-bastion".into()],
                ..Default::default()
            },
        );
        let err = connection_bundle(vec![target], &workbench).unwrap_err();
        match err {
            AppError::Validation(msg) => assert!(msg.contains("Prod API"), "unexpected error: {msg}"),
            other => panic!("expected validation error naming connection, got {other:?}"),
        }
    }

    #[test]
    fn unpack_connections_rejects_invalid_proxy_and_host_key_alias() {
        let base_entry = || ExportedConnection {
            name: "App".into(),
            host: "app.invalid".into(),
            port: 22,
            username: "deploy".into(),
            auth: AuthKind::KeyboardInteractive,
            private_key_path: None,
            meta: domain::ConnectionMeta::default(),
        };

        let mut bad_proxy = base_entry();
        bad_proxy.meta.proxy = Some(proxy::ProxyConfig {
            kind: proxy::ProxyKind::Http,
            host: "proxy.invalid".into(),
            port: 0,
            username: String::new(),
        });
        let bundle = ConnectionBundle {
            schema_version: 1,
            exported_at: 0,
            connections: vec![bad_proxy],
        };
        assert!(unpack_connections(bundle, &[], &mut WorkbenchState::default()).is_err());

        let mut bad_alias = base_entry();
        bad_alias.meta.host_key_alias = Some("#invalid alias".into());
        let bundle = ConnectionBundle {
            schema_version: 1,
            exported_at: 0,
            connections: vec![bad_alias],
        };
        assert!(matches!(
            unpack_connections(bundle, &[], &mut WorkbenchState::default()),
            Err(AppError::InvalidRoute)
        ));
    }
}

fn route_profiles(
    target_id: &str,
    profiles: &[ConnectionProfile],
    wb: &WorkbenchState,
) -> Result<Vec<ConnectionProfile>, AppError> {
    fn visit(
        id: &str,
        profiles: &[ConnectionProfile],
        wb: &WorkbenchState,
        seen: &mut std::collections::HashSet<String>,
        route: &mut Vec<ConnectionProfile>,
    ) -> Result<(), AppError> {
        if seen.len() >= 9 || !seen.insert(id.to_owned()) {
            return Err(AppError::InvalidRoute);
        }
        let profile = profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or(AppError::InvalidRoute)?;
        if let Some(meta) = wb.connection_meta.get(id) {
            for jump in &meta.jump_profile_ids {
                visit(jump, profiles, wb, seen, route)?;
            }
        }
        if route
            .iter()
            .any(|p| p.port == profile.port && p.host.eq_ignore_ascii_case(&profile.host))
        {
            return Err(AppError::InvalidRoute);
        }
        route.push(profile.clone());
        Ok(())
    }
    let mut route = Vec::new();
    visit(target_id, profiles, wb, &mut Default::default(), &mut route)?;
    Ok(route)
}

fn saved_route(
    profile_id: &str,
    wb: &WorkbenchState,
    state: &AppState,
) -> Result<Vec<RouteHop>, AppError> {
    let profiles = route_profiles(profile_id, &state.store.list()?, wb)?;
    let mut route = Vec::with_capacity(profiles.len());
    for profile in profiles {
        let host_key_alias = wb
            .connection_meta
            .get(&profile.id)
            .and_then(|meta| meta.host_key_alias.as_deref())
            .map(str::trim)
            .filter(|alias| !alias.is_empty())
            .map(str::to_owned);
        let trust_name = host_key_alias.as_deref().unwrap_or(&profile.host);
        if trust_name.starts_with('#')
            || trust_name
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(AppError::InvalidRoute);
        }
        let expected_host_key = state.host_keys.get(trust_name, profile.port);
        let secret = if profile.auth == AuthKind::KeyboardInteractive {
            None
        } else {
            match credentials::get(&profile.id) {
                Ok(value) => Some(value),
                Err(AppError::PasswordRequired) => None,
                Err(error) => return Err(error),
            }
        };
        route.push(RouteHop {
            profile,
            expected_host_key,
            secret,
            host_key_alias,
            proxy: None,
        });
    }
    Ok(route)
}

fn route_options(
    profile_id: &str,
    route: &[RouteHop],
    wb: &WorkbenchState,
) -> Result<sessions::RouteOptions, AppError> {
    if route.last().is_none_or(|hop| hop.profile.id != profile_id) {
        return Err(AppError::InvalidRoute);
    }
    let target = wb.connection_meta.get(profile_id);
    let first = route.first().ok_or(AppError::InvalidRoute)?;
    let first_meta = wb.connection_meta.get(&first.profile.id);
    let owner = if target.is_some_and(|m| m.proxy.is_some()) {
        (profile_id, target)
    } else {
        (first.profile.id.as_str(), first_meta)
    };
    let proxy = if let Some(config) = owner.1.and_then(|m| m.proxy.as_ref()) {
        config.validate()?;
        let password = if config.username.is_empty() {
            None
        } else {
            Some(credentials::get(&format!("proxy:{}", owner.0)).map_err(|err| match err {
                AppError::PasswordRequired => AppError::Credential("请编辑该连接并补充代理密码".into()),
                other => other,
            })?)
        };
        Some((config.clone(), password))
    } else {
        None
    };
    Ok(sessions::RouteOptions {
        proxy,
        agent_forward: target.is_some_and(|m| m.agent_forward),
    })
}

#[tauri::command]
async fn connect_saved<R: tauri::Runtime>(
    profile_id: String,
    timeout_secs: Option<u64>,
    attempt_id: String,
    challenges: tauri::ipc::Channel<AuthChallenge>,
    app: AppHandle<R>,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    let (wb, attempt) = {
        let mut attempts = state.attempts.lock().expect("认证锁不可用");
        if attempts.contains_key(&attempt_id) {
            return Err(AppError::InvalidRoute);
        }
        let wb = state.workbench.load()?;
        let mut attempt = ConnectionAttempt::new(challenges, state.host_keys.clone());
        if wb.connection_meta.get(&profile_id).is_some_and(|meta| meta.agent_forward) {
            attempt.allow_agent(&profile_id);
        }
        let attempt = Arc::new(attempt);
        attempts.insert(attempt_id.clone(), attempt.clone());
        (wb, attempt)
    };
    let timeout = timeout_secs
        .or_else(|| {
            wb.connection_meta
                .get(&profile_id)
                .and_then(|meta| meta.connect_timeout_secs)
        })
        .unwrap_or(wb.settings.connect_timeout_secs);
    let result = async {
        let route = saved_route(&profile_id, &wb, &state)?;
        let options = route_options(&profile_id, &route, &wb)?;
        state.sessions
            .connect_with_options(route, timeout, Some(&attempt), options)
            .await
    }
    .await;
    state
        .attempts
        .lock()
        .expect("认证锁不可用")
        .remove(&attempt_id);
    let session_id = result?;
    let events = state.sessions.subscribe_events(&session_id)?;
    tauri::async_runtime::spawn(forward_events(session_id.clone(), events, app));
    Ok(session_id)
}

#[tauri::command]
fn answer_auth_challenge(
    attempt_id: String,
    challenge_id: String,
    reply: AuthReply,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    let attempts = state.attempts.lock().expect("认证锁不可用");
    attempts
        .get(&attempt_id)
        .ok_or(AppError::ChallengeExpired)?
        .answer(&challenge_id, reply)
}

#[tauri::command]
fn cancel_connection(attempt_id: String, state: State<'_, AppState>) {
    if let Some(attempt) = state
        .attempts
        .lock()
        .expect("认证锁不可用")
        .get(&attempt_id)
    {
        attempt.cancelled.notify_one();
    }
}

async fn forward_events<R: tauri::Runtime>(
    session_id: String,
    mut events: tokio::sync::broadcast::Receiver<SessionEvent>,
    app: AppHandle<R>,
) {
    loop {
        match events.recv().await {
            Ok(
                event @ SessionEvent::Status {
                    status: domain::SessionStatus::Closed,
                    ..
                },
            ) => {
                let _ = app.emit("session-event", event);
                // The shell may exit before the tab is closed or replaced by a reconnect.
                let _ = disconnect(session_id, app.state::<AppState>()).await;
                break;
            }
            Ok(event) => {
                let _ = app.emit("session-event", event);
            }
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                let _ = app.emit(
                    "session-warning",
                    serde_json::json!({
                        "session_id": session_id,
                        "message": "终端输出过快，部分显示帧已丢弃；远程会话仍保持连接。"
                    }),
                );
            }
            Err(_) => break,
        }
    }
}

#[tauri::command]
fn is_elevated() -> bool {
    local_pty::is_process_elevated()
}

#[tauri::command]
fn elevation_status() -> local_pty::ElevationStatus {
    local_pty::elevation_status()
}

fn relaunch_with_guard(
    app: AppHandle,
    state: State<'_, AppState>,
    launcher: impl FnOnce() -> Result<(), AppError>,
) -> Result<(), AppError> {
    persist_window_state(&app);
    if let Ok(mut guard) = state.instance_guard.lock() {
        *guard = None;
    }
    if let Err(error) = launcher() {
        if let Ok(mut guard) = state.instance_guard.lock() {
            *guard = single_instance::try_acquire();
        }
        return Err(error);
    }
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(120));
        app.exit(0);
    });
    Ok(())
}

#[tauri::command]
async fn relaunch_as_admin(app: AppHandle, state: State<'_, AppState>) -> Result<(), AppError> {
    if local_pty::is_process_elevated() {
        return Ok(());
    }
    relaunch_with_guard(app, state, local_pty::relaunch_as_admin)
}

#[tauri::command]
async fn relaunch_as_standard(app: AppHandle, state: State<'_, AppState>) -> Result<(), AppError> {
    if !local_pty::is_process_elevated() {
        return Ok(());
    }
    relaunch_with_guard(app, state, local_pty::relaunch_as_standard)
}

#[tauri::command]
fn hide_to_tray(app: AppHandle) {
    persist_window_state(&app);
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
}

#[tauri::command]
fn exit_app(app: AppHandle) {
    persist_window_state(&app);
    app.exit(0);
}

#[tauri::command]
fn sync_tray_language(language: String, state: State<'_, AppState>) {
    let (show_label, quit_label) = tray_menu_labels(&language);
    if let Ok(guard) = state.tray_items.lock() {
        if let Some(handles) = guard.as_ref() {
            let _ = handles.show.set_text(show_label);
            let _ = handles.quit.set_text(quit_label);
        }
    }
}

#[tauri::command]
fn app_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

#[tauri::command]
async fn open_local_terminal(
    kind: LocalShellKind,
    elevated: Option<bool>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    let want_elevated = elevated.unwrap_or(false);
    let pty = state.local_pty.clone();
    let (session_id, events) = tauri::async_runtime::spawn_blocking(move || {
        if want_elevated {
            pty.spawn_elevated(kind)
        } else {
            pty.spawn(kind)
        }
    })
    .await
    .map_err(|err| AppError::Io(format!("启动本地终端任务失败：{err}")))??;
    tauri::async_runtime::spawn(forward_events(session_id.clone(), events, app));
    Ok(session_id)
}

#[tauri::command]
async fn terminal_input(
    session_id: String,
    data: String,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    if state.local_pty.contains(&session_id) {
        return state.local_pty.input(&session_id, data.as_bytes());
    }
    state.sessions.input(&session_id, data.into_bytes()).await
}

#[tauri::command]
fn session_status(
    session_id: String,
    state: State<'_, AppState>,
) -> Result<domain::SessionStatus, AppError> {
    if state.local_pty.contains(&session_id) {
        return Ok(domain::SessionStatus::Connected);
    }
    state.sessions.status(&session_id)
}

#[tauri::command]
async fn terminal_resize(
    session_id: String,
    columns: u32,
    rows: u32,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    if state.local_pty.contains(&session_id) {
        return state.local_pty.resize(&session_id, columns, rows);
    }
    state.sessions.resize(&session_id, columns, rows).await
}

#[tauri::command]
async fn disconnect(session_id: String, state: State<'_, AppState>) -> Result<(), AppError> {
    let result = if state.local_pty.contains(&session_id) {
        state.local_pty.disconnect(&session_id)
    } else {
        state
            .forwards
            .stop_session_forwards(&session_id, &state.sessions)
            .await;
        state.sessions.disconnect(&session_id).await
    };
    match result {
        Err(AppError::SessionNotFound) => Ok(()),
        other => other,
    }
}

#[tauri::command]
async fn list_directory(
    session_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<Vec<RemoteEntry>, AppError> {
    state.sessions.list_directory(&session_id, &path).await
}

#[tauri::command]
async fn download_file(
    session_id: String,
    remote_path: String,
    local_path: String,
    state: State<'_, AppState>,
) -> Result<u64, AppError> {
    state
        .sessions
        .download_file(&session_id, &remote_path, &local_path)
        .await
}

#[tauri::command]
async fn upload_file(
    session_id: String,
    local_path: String,
    remote_path: String,
    state: State<'_, AppState>,
) -> Result<u64, AppError> {
    state
        .sessions
        .upload_file(&session_id, &local_path, &remote_path)
        .await
}

#[tauri::command]
async fn resolve_remote_path(
    session_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    state.sessions.resolve_remote_path(&session_id, &path).await
}

#[derive(serde::Serialize)]
struct ClassifiedLocalPaths {
    files: Vec<String>,
    dirs: Vec<String>,
}

#[tauri::command]
async fn classify_local_paths(paths: Vec<String>) -> Result<ClassifiedLocalPaths, AppError> {
    tokio::task::spawn_blocking(move || {
        let mut files = Vec::new();
        let mut dirs = Vec::new();
        for path in paths {
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if meta.is_dir() {
                dirs.push(path);
            } else if meta.is_file() {
                files.push(path);
            }
        }
        ClassifiedLocalPaths { files, dirs }
    })
    .await
    .map_err(|err| AppError::Io(err.to_string()))
}

#[tauri::command]
async fn read_text_file(
    session_id: String,
    remote_path: String,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    state
        .sessions
        .read_text_file(&session_id, &remote_path)
        .await
}

#[tauri::command]
async fn write_text_file(
    session_id: String,
    remote_path: String,
    text: String,
    create_backup: Option<bool>,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    let backup = create_backup.unwrap_or_else(|| {
        state
            .workbench
            .load()
            .map(|wb| wb.settings.create_backup_on_edit)
            .unwrap_or(false)
    });
    state
        .sessions
        .backup_and_write_text_file(&session_id, &remote_path, text, backup)
        .await
}

#[tauri::command]
async fn create_remote_file(
    session_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    state.sessions.create_remote_file(&session_id, &path).await
}

#[tauri::command]
async fn create_remote_directory(
    session_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    state
        .sessions
        .create_remote_directory(&session_id, &path)
        .await
}

#[tauri::command]
async fn rename_remote_entry(
    session_id: String,
    old_path: String,
    new_path: String,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    state
        .sessions
        .rename_remote_entry(&session_id, &old_path, &new_path)
        .await
}

#[tauri::command]
async fn delete_remote_entry(
    session_id: String,
    path: String,
    recursive: bool,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    state
        .sessions
        .delete_remote_entry(&session_id, &path, recursive)
        .await
}

#[tauri::command]
async fn get_remote_permissions(
    session_id: String,
    path: String,
    state: State<'_, AppState>,
) -> Result<u32, AppError> {
    state
        .sessions
        .get_remote_permissions(&session_id, &path)
        .await
}

#[tauri::command]
async fn set_remote_permissions(
    session_id: String,
    path: String,
    mode: u32,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    state
        .sessions
        .set_remote_permissions(&session_id, &path, mode)
        .await
}

#[tauri::command]
fn list_transfers(state: State<'_, AppState>) -> Vec<TransferTask> {
    state.transfers.list()
}

#[tauri::command]
async fn inspect_transfer_conflicts(
    session_id: String,
    direction: TransferDirection,
    pairs: Vec<(String, String)>,
    state: State<'_, AppState>,
) -> Result<Vec<TransferConflict>, AppError> {
    state
        .transfers
        .inspect_conflicts(&state.sessions, &session_id, direction, pairs)
        .await
}

#[tauri::command]
async fn enqueue_transfer(
    session_id: String,
    direction: TransferDirection,
    local_path: String,
    remote_path: String,
    conflict_policy: ConflictPolicy,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TransferTask, AppError> {
    let verify = state
        .workbench
        .load()
        .map(|wb| wb.settings.verify_transfer_checksum)
        .unwrap_or(true);
    state.transfers.enqueue_file(
        app,
        state.sessions.clone(),
        session_id,
        direction,
        local_path,
        remote_path,
        conflict_policy,
        verify,
    )
}

#[tauri::command]
async fn enqueue_directory_transfer(
    session_id: String,
    direction: TransferDirection,
    local_dir: String,
    remote_dir: String,
    conflict_policy: ConflictPolicy,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Vec<TransferTask>, AppError> {
    let verify = state
        .workbench
        .load()
        .map(|wb| wb.settings.verify_transfer_checksum)
        .unwrap_or(true);
    state
        .transfers
        .enqueue_directory(
            app,
            state.sessions.clone(),
            session_id,
            direction,
            local_dir,
            remote_dir,
            conflict_policy,
            verify,
        )
        .await
}

#[tauri::command]
fn pause_transfer(
    id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TransferTask, AppError> {
    state.transfers.pause(&app, &id)
}

#[tauri::command]
async fn resume_transfer(
    id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TransferTask, AppError> {
    state.transfers.resume(app, state.sessions.clone(), &id)
}

#[tauri::command]
fn cancel_transfer(
    id: String,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<TransferTask, AppError> {
    state.transfers.cancel(&app, &id)
}

#[tauri::command]
fn clear_finished_transfers(state: State<'_, AppState>) -> Vec<TransferTask> {
    state.transfers.clear_finished()
}

#[tauri::command]
async fn local_quick_paths() -> Result<Vec<(String, String)>, AppError> {
    tokio::task::spawn_blocking(ops::local_quick_paths)
        .await
        .map_err(|err| AppError::Io(err.to_string()))
}

#[tauri::command]
async fn list_local_directory(path: String) -> Result<(String, Vec<LocalEntry>), AppError> {
    ops::list_local_directory(path).await
}

#[tauri::command]
async fn compare_local_remote(
    session_id: String,
    local_dir: String,
    remote_dir: String,
    state: State<'_, AppState>,
) -> Result<Vec<FileDiffEntry>, AppError> {
    ops::compare_local_remote(&state.sessions, &session_id, &local_dir, &remote_dir).await
}

#[tauri::command]
fn list_forwards(session_id: Option<String>, state: State<'_, AppState>) -> Vec<ForwardRuleInfo> {
    state.forwards.list(session_id.as_deref())
}

#[tauri::command]
async fn add_forward(
    session_id: String,
    draft: ForwardRuleDraft,
    state: State<'_, AppState>,
) -> Result<ForwardRuleInfo, AppError> {
    state
        .forwards
        .add_and_start(session_id, draft, &state.sessions)
        .await
}

#[tauri::command]
async fn start_forward(id: String, state: State<'_, AppState>) -> Result<ForwardRuleInfo, AppError> {
    state.forwards.start(&id, &state.sessions).await
}

#[tauri::command]
async fn stop_forward(id: String, state: State<'_, AppState>) -> Result<ForwardRuleInfo, AppError> {
    state.forwards.stop(&id, &state.sessions).await
}

#[tauri::command]
async fn remove_forward(id: String, state: State<'_, AppState>) -> Result<(), AppError> {
    state.forwards.remove(&id, &state.sessions).await
}

#[tauri::command]
async fn list_wsl_distros() -> Result<Vec<String>, AppError> {
    local_pty::list_wsl_distros().await
}

#[tauri::command]
async fn list_processes_detailed(
    session_id: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<ProcessDetail>, AppError> {
    ops::list_processes_detailed(
        &state.sessions,
        &state.local_pty,
        &session_id,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn kill_process(
    session_id: String,
    pid: u32,
    force: bool,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ops::kill_process(
        &state.sessions,
        &state.local_pty,
        &session_id,
        pid,
        force,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn list_systemd_services(
    session_id: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<SystemdUnit>, AppError> {
    ops::list_systemd_services(
        &state.sessions,
        &state.local_pty,
        &session_id,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn control_systemd_service(
    session_id: String,
    unit: String,
    action: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ops::control_systemd_service(
        &state.sessions,
        &state.local_pty,
        &session_id,
        &unit,
        &action,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn read_systemd_logs(
    session_id: String,
    unit: String,
    lines: u16,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    ops::read_systemd_logs(
        &state.sessions,
        &state.local_pty,
        &session_id,
        &unit,
        lines,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn list_docker_containers(
    session_id: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<DockerContainer>, AppError> {
    ops::list_docker_containers(
        &state.sessions,
        &state.local_pty,
        &session_id,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn control_docker_container(
    session_id: String,
    container_id: String,
    action: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ops::control_docker_container(
        &state.sessions,
        &state.local_pty,
        &session_id,
        &container_id,
        &action,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn read_docker_logs(
    session_id: String,
    container_id: String,
    tail: u16,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    ops::read_docker_logs(
        &state.sessions,
        &state.local_pty,
        &session_id,
        &container_id,
        tail,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn open_docker_exec(
    session_id: String,
    container_id: String,
    distro: Option<String>,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    if state.local_pty.session_kind(&session_id) == Some(LocalShellKind::Wsl) {
        let pty = state.local_pty.clone();
        let (exec_id, events) = tauri::async_runtime::spawn_blocking(move || {
            pty.spawn_wsl_docker_exec(distro.as_deref(), &container_id)
        })
        .await
        .map_err(|err| AppError::Io(format!("启动容器终端失败：{err}")))??;
        tauri::async_runtime::spawn(forward_events(exec_id.clone(), events, app));
        return Ok(exec_id);
    }
    let (exec_id, events) = state
        .sessions
        .open_docker_exec(&session_id, &container_id)
        .await?;
    tauri::async_runtime::spawn(forward_events(exec_id.clone(), events, app));
    Ok(exec_id)
}

#[tauri::command]
async fn list_docker_images(
    session_id: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<DockerImage>, AppError> {
    ops::list_docker_images(
        &state.sessions,
        &state.local_pty,
        &session_id,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn remove_docker_image(
    session_id: String,
    image_id: String,
    force: bool,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ops::remove_docker_image(
        &state.sessions,
        &state.local_pty,
        &session_id,
        &image_id,
        force,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn list_docker_compose_projects(
    session_id: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<DockerComposeProject>, AppError> {
    ops::list_docker_compose_projects(
        &state.sessions,
        &state.local_pty,
        &session_id,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn control_docker_compose(
    session_id: String,
    project: String,
    action: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<(), AppError> {
    ops::control_docker_compose(
        &state.sessions,
        &state.local_pty,
        &session_id,
        &project,
        &action,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn read_docker_compose_logs(
    session_id: String,
    project: String,
    tail: u16,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<String, AppError> {
    ops::read_docker_compose_logs(
        &state.sessions,
        &state.local_pty,
        &session_id,
        &project,
        tail,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn list_listening_ports(
    session_id: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<Vec<ListeningPort>, AppError> {
    ops::list_listening_ports(
        &state.sessions,
        &state.local_pty,
        &session_id,
        distro.as_deref(),
    )
    .await
}

#[tauri::command]
async fn detect_file_locks(
    session_id: Option<String>,
    path: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<FileLockReport, AppError> {
    ops::detect_file_locks(
        &state.sessions,
        &state.local_pty,
        session_id.as_deref(),
        distro.as_deref(),
        path,
    )
    .await
}

#[tauri::command]
async fn kill_local_process(pid: u32, force: bool) -> Result<(), AppError> {
    local_pty::kill_windows_process(pid, force).await
}

#[tauri::command]
fn reveal_local_path(path: String) -> Result<(), AppError> {
    local_pty::reveal_local_path(&path)
}

#[tauri::command]
async fn system_metrics(
    session_id: String,
    distro: Option<String>,
    state: State<'_, AppState>,
) -> Result<SystemMetrics, AppError> {
    if state.local_pty.session_kind(&session_id) == Some(LocalShellKind::Wsl) {
        return state
            .local_pty
            .wsl_system_metrics(&session_id, distro.as_deref())
            .await;
    }
    state.sessions.system_metrics(&session_id).await
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let Some(instance_guard) = single_instance::try_acquire() else {
        single_instance::notify_existing_instance();
        return;
    };
    let data_dir = dirs_data();
    let store = Store::open(data_dir.clone()).expect("无法初始化本地连接数据库");
    let workbench = WorkbenchStore::open(data_dir.clone()).expect("无法初始化工作台配置数据库");
    let window_state = WindowStateManager::open(data_dir.clone());
    let host_keys = HostKeyStore::open(data_dir).expect("无法初始化主机密钥数据库");
    let settings = workbench.load().unwrap_or_default().settings;
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(window_state.clone())
        .setup(move |app| {
            #[cfg(target_os = "windows")]
            hide_frameless_window_border(app);
            if let Some(window) = app.get_webview_window("main") {
                let window = window.as_ref().window();
                if settings.remember_window {
                    window_state.restore(&window);
                }
                let _ = window.show();
                window_state.set_enabled(&window, settings.remember_window);
            }
            single_instance::register_wake_handler(app.handle());
            setup_system_tray(app, &settings.language)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                let manager = window.app_handle().state::<WindowStateManager>();
                if matches!(
                    event,
                    WindowEvent::Moved(_)
                        | WindowEvent::Resized(_)
                        | WindowEvent::ScaleFactorChanged { .. }
                ) {
                    manager.schedule_save(window);
                }
                if let WindowEvent::CloseRequested { api, .. } = event {
                    let _ = manager.capture_and_save(window);
                    let close_action = window
                        .app_handle()
                        .state::<AppState>()
                        .workbench
                        .load()
                        .map(|wb| wb.settings.close_action)
                        .unwrap_or_else(|_| "ask".into());
                    match close_action.as_str() {
                        "tray" => {
                            api.prevent_close();
                            let _ = window.hide();
                        }
                        "exit" => {}
                        _ => {
                            api.prevent_close();
                            let _ = window.show();
                            let _ = window.unminimize();
                            let _ = window.set_focus();
                            let _ = window.emit("app-close-requested", ());
                        }
                    }
                }
            }
        })
        .manage(AppState {
            store,
            workbench,
            host_keys: Arc::new(host_keys),
            attempts: Default::default(),
            sessions: Arc::new(SessionManager::new()),
            local_pty: LocalPtyManager::new(),
            transfers: TransferManager::new(),
            forwards: ForwardManager::new(),
            tray_items: std::sync::Mutex::new(None),
            instance_guard: std::sync::Mutex::new(Some(instance_guard)),
        })
        .invoke_handler(tauri::generate_handler![
            list_connections,
            save_connection,
            update_connection,
            duplicate_connection,
            delete_connection,
            save_proxy_password,
            export_connections,
            import_connections,
            ssh_config::import_ssh_config,
            ssh_config::preview_ssh_config,
            load_workbench_state,
            save_workbench_state,
            save_text_log,
            connect_saved,
            cancel_connection,
            answer_auth_challenge,
            is_elevated,
            elevation_status,
            relaunch_as_admin,
            relaunch_as_standard,
            hide_to_tray,
            exit_app,
            sync_tray_language,
            app_version,
            open_local_terminal,
            session_status,
            terminal_input,
            terminal_resize,
            disconnect,
            list_directory,
            resolve_remote_path,
            classify_local_paths,
            download_file,
            upload_file,
            read_text_file,
            write_text_file,
            create_remote_file,
            create_remote_directory,
            rename_remote_entry,
            delete_remote_entry,
            get_remote_permissions,
            set_remote_permissions,
            list_transfers,
            inspect_transfer_conflicts,
            enqueue_transfer,
            enqueue_directory_transfer,
            pause_transfer,
            resume_transfer,
            cancel_transfer,
            clear_finished_transfers,
            local_quick_paths,
            list_local_directory,
            compare_local_remote,
            list_forwards,
            add_forward,
            start_forward,
            stop_forward,
            remove_forward,
            list_wsl_distros,
            list_processes_detailed,
            kill_process,
            list_systemd_services,
            control_systemd_service,
            read_systemd_logs,
            list_docker_containers,
            control_docker_container,
            read_docker_logs,
            open_docker_exec,
            list_docker_images,
            remove_docker_image,
            list_docker_compose_projects,
            control_docker_compose,
            read_docker_compose_logs,
            list_listening_ports,
            detect_file_locks,
            kill_local_process,
            reveal_local_path,
            system_metrics,
        ])
        .run(tauri::generate_context!())
        .expect("无法启动 RufeShell");
}

fn dirs_data() -> std::path::PathBuf {
    if let Ok(path) = std::env::var("RUFESHELL_DATA_DIR") {
        return path.into();
    }
    if let Ok(path) = std::env::var("FINALPOWERSHELL_DATA_DIR") {
        return path.into();
    }
    let base = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("HOME"))
        .unwrap_or_else(|| ".".into());
    let target = std::path::PathBuf::from(&base).join("RufeShell");
    let legacy = std::path::PathBuf::from(base).join("FinalPowerShell");
    if !target.exists() && legacy.exists() {
        let _ = std::fs::create_dir_all(&target);
        if let Ok(entries) = std::fs::read_dir(&legacy) {
            for entry in entries.flatten() {
                let src = entry.path();
                if src.is_file() {
                    if let Some(name) = src.file_name() {
                        let _ = std::fs::copy(&src, target.join(name));
                    }
                }
            }
        }
    }
    target
}
