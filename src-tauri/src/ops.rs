use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    time::UNIX_EPOCH,
};

use serde::Deserialize;

use crate::{
    domain::{
        AppError, DiffStatus, DockerComposeProject, DockerContainer, DockerImage, FileDiffEntry,
        FileLockHolder, FileLockReport, ListeningPort, LocalEntry, LocalShellKind, ProcessDetail,
        RemoteEntry, SystemdUnit,
    },
    local_pty::LocalPtyManager,
    sessions::SessionManager,
};

async fn exec_session_command(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    distro: Option<&str>,
    command: &str,
) -> Result<String, AppError> {
    if let Some(kind) = local_pty.session_kind(session_id) {
        if kind != LocalShellKind::Wsl {
            return Err(AppError::Validation(
                "仅 SSH 或本地 WSL 会话支持 Linux 运维命令".into(),
            ));
        }
        return crate::local_pty::exec_wsl_command(distro, command).await;
    }
    sessions.exec_command(session_id, command).await
}

pub fn local_quick_paths() -> Vec<(String, String)> {
    let mut items = Vec::new();
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let home_path = PathBuf::from(&home);
        items.push(("主目录".into(), home_path.to_string_lossy().into_owned()));
        let desktop = home_path.join("Desktop");
        if desktop.is_dir() {
            items.push(("桌面".into(), desktop.to_string_lossy().into_owned()));
        }
        let downloads = home_path.join("Downloads");
        if downloads.is_dir() {
            items.push(("下载".into(), downloads.to_string_lossy().into_owned()));
        }
    }
    #[cfg(windows)]
    {
        // Probing every root with exists() can block on disconnected network drives.
        let drives = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        for letter in b'C'..=b'Z' {
            if drives & (1 << (letter - b'A')) != 0 {
                let root = format!("{}:\\", letter as char);
                items.push((format!("{} 盘", letter as char), root));
            }
        }
    }
    items
}

pub async fn list_local_directory(path: String) -> Result<(String, Vec<LocalEntry>), AppError> {
    tokio::task::spawn_blocking(move || read_local_entries(&path))
        .await
        .map_err(|err| AppError::Io(err.to_string()))?
}

fn read_local_entries(path: &str) -> Result<(String, Vec<LocalEntry>), AppError> {
    let resolved = if path.trim().is_empty() {
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    } else {
        PathBuf::from(path)
    };
    if !resolved.is_dir() {
        return Err(AppError::Validation("本地目录不存在".into()));
    }

    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&resolved)? {
        let Ok(entry) = entry else { continue };
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        let modified_at = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64);
        entries.push(LocalEntry {
            name,
            path: entry.path().to_string_lossy().into_owned(),
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified_at,
        });
    }

    entries.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase()));

    Ok((resolved.to_string_lossy().into_owned(), entries))
}

pub async fn compare_local_remote(
    sessions: &SessionManager,
    session_id: &str,
    local_dir: &str,
    remote_dir: &str,
) -> Result<Vec<FileDiffEntry>, AppError> {
    let ((_, local_entries), remote_entries) = tokio::try_join!(
        list_local_directory(local_dir.to_owned()),
        sessions.list_directory(session_id, remote_dir),
    )?;
    tokio::task::spawn_blocking(move || compare_entries(local_entries, remote_entries))
        .await
        .map_err(|err| AppError::Io(err.to_string()))
}

fn compare_entries(
    local_entries: Vec<LocalEntry>,
    remote_entries: Vec<RemoteEntry>,
) -> Vec<FileDiffEntry> {
    let mut pairs = HashMap::with_capacity(local_entries.len().max(remote_entries.len()));
    for mut item in local_entries {
        pairs.insert(std::mem::take(&mut item.name), (Some(item), None));
    }

    for mut item in remote_entries {
        if item.name == "." || item.name == ".." {
            continue;
        }
        let name = std::mem::take(&mut item.name);
        pairs.entry(name).or_default().1 = Some(item);
    }

    let mut diffs = Vec::with_capacity(pairs.len());
    for (name, (local, remote)) in pairs {
        let is_dir = local.as_ref().is_some_and(|l| l.is_dir)
            || remote.as_ref().is_some_and(|r| r.is_dir);

        let status = match (&local, &remote) {
            (Some(_), None) => DiffStatus::OnlyLocal,
            (None, Some(_)) => DiffStatus::OnlyRemote,
            (Some(l), Some(r)) if l.is_dir != r.is_dir => DiffStatus::SizeDiff,
            (Some(_), Some(_)) if is_dir => DiffStatus::Same,
            (Some(l), Some(r)) => match (l.modified_at, r.modified_at) {
                (Some(lm), Some(rm)) if lm.saturating_sub(rm) > 2 => DiffStatus::NewerLocal,
                (Some(lm), Some(rm)) if rm.saturating_sub(lm) > 2 => DiffStatus::NewerRemote,
                _ if l.size != r.size => DiffStatus::SizeDiff,
                _ => DiffStatus::Same,
            },
            (None, None) => continue,
        };

        diffs.push(FileDiffEntry {
            name,
            is_dir,
            local_size: local.as_ref().map(|l| l.size),
            remote_size: remote.as_ref().map(|r| r.size),
            local_modified_at: local.as_ref().and_then(|l| l.modified_at),
            remote_modified_at: remote.as_ref().and_then(|r| r.modified_at),
            local_path: local.map(|l| l.path),
            remote_path: remote.map(|r| r.path),
            status,
        });
    }

    diffs.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase(), entry.name.clone()));
    diffs
}

pub async fn list_processes_detailed(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    distro: Option<&str>,
) -> Result<Vec<ProcessDetail>, AppError> {
    if matches!(
        local_pty.session_kind(session_id),
        Some(LocalShellKind::PowerShell | LocalShellKind::Cmd)
    ) {
        return crate::local_pty::list_windows_processes().await;
    }
    let raw = exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        "ps -eo pid=,user=,pcpu=,rss=,stat=,args= --sort=-pcpu | head -n 120",
    )
    .await?;
    let mut list = Vec::new();
    for line in raw.lines() {
        let parts = line.split_whitespace().collect::<Vec<_>>();
        if parts.len() < 6 {
            continue;
        }
        let Ok(pid) = parts[0].parse::<u32>() else {
            continue;
        };
        let user = parts[1].to_owned();
        let cpu_percent = parts[2].parse::<f32>().unwrap_or(0.0);
        let memory_bytes = parts[3].parse::<u64>().unwrap_or(0) * 1024;
        let stat = parts[4].to_owned();
        let command = parts[5..].join(" ");
        list.push(ProcessDetail {
            pid,
            user,
            cpu_percent,
            memory_bytes,
            stat,
            command,
        });
    }
    Ok(list)
}

pub async fn kill_process(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    pid: u32,
    force: bool,
    distro: Option<&str>,
) -> Result<(), AppError> {
    if matches!(
        local_pty.session_kind(session_id),
        Some(LocalShellKind::PowerShell | LocalShellKind::Cmd)
    ) {
        return crate::local_pty::kill_windows_process(pid, force).await;
    }
    if pid <= 1 {
        return Err(AppError::Validation("禁止结束 PID <= 1 的关键系统进程".into()));
    }
    let signal = if force { "-9" } else { "-15" };
    exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        &format!("kill {signal} {pid}"),
    )
    .await?;
    Ok(())
}

fn validate_unit_name(unit: &str) -> Result<(), AppError> {
    if unit.is_empty()
        || !unit
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | ':' | '-'))
    {
        return Err(AppError::Validation("服务名称格式无效".into()));
    }
    Ok(())
}

pub async fn list_systemd_services(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    distro: Option<&str>,
) -> Result<Vec<SystemdUnit>, AppError> {
    let raw = exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        "systemctl list-units --type=service --all --no-pager --plain --no-legend 2>/dev/null | head -n 180",
    )
    .await?;
    let mut units = Vec::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut fields = line.split_whitespace();
        let Some(unit) = fields.next() else { continue };
        let Some(load) = fields.next() else { continue };
        let Some(active) = fields.next() else { continue };
        let Some(sub) = fields.next() else { continue };
        let description = fields.collect::<Vec<_>>().join(" ");
        units.push(SystemdUnit {
            unit: unit.to_owned(),
            load: load.to_owned(),
            active: active.to_owned(),
            sub: sub.to_owned(),
            description,
        });
    }
    Ok(units)
}

pub async fn control_systemd_service(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    unit: &str,
    action: &str,
    distro: Option<&str>,
) -> Result<(), AppError> {
    validate_unit_name(unit)?;
    if !matches!(action, "start" | "stop" | "restart" | "reload") {
        return Err(AppError::Validation("不支持的服务操作".into()));
    }
    exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        &format!("systemctl {action} {unit}"),
    )
    .await?;
    Ok(())
}

pub async fn read_systemd_logs(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    unit: &str,
    lines: u16,
    distro: Option<&str>,
) -> Result<String, AppError> {
    validate_unit_name(unit)?;
    let count = lines.clamp(20, 500);
    exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        &format!("journalctl -u {unit} -n {count} --no-pager 2>&1"),
    )
    .await
}

pub(crate) fn validate_container_id(id: &str) -> Result<(), AppError> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
    {
        return Err(AppError::Validation("容器 ID 或名称格式无效".into()));
    }
    Ok(())
}

pub async fn list_docker_containers(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    distro: Option<&str>,
) -> Result<Vec<DockerContainer>, AppError> {
    let raw = exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        "docker ps -a --format '{{.ID}}\\t{{.Names}}\\t{{.Image}}\\t{{.Status}}\\t{{.State}}\\t{{.Ports}}' 2>/dev/null",
    )
    .await?;
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }

    let stats_raw = exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        "docker stats --no-stream --format '{{.ID}}\\t{{.CPUPerc}}\\t{{.MemUsage}}' 2>/dev/null",
    )
    .await
    .unwrap_or_default();

    let mut stats_map: HashMap<String, (String, String)> = HashMap::new();
    for line in stats_raw.lines() {
        let cols = line.split('\t').collect::<Vec<_>>();
        if cols.len() >= 3 {
            stats_map.insert(
                cols[0].trim().to_owned(),
                (cols[1].trim().to_owned(), cols[2].trim().to_owned()),
            );
        }
    }

    let mut containers = Vec::new();
    for line in raw.lines() {
        let cols = line.split('\t').collect::<Vec<_>>();
        if cols.len() < 5 {
            continue;
        }
        let id = cols[0].trim().to_owned();
        let (cpu_percent, memory_usage) = stats_map
            .get(&id)
            .cloned()
            .unwrap_or_else(|| ("—".into(), "—".into()));
        containers.push(DockerContainer {
            id,
            name: cols[1].trim().to_owned(),
            image: cols[2].trim().to_owned(),
            status: cols[3].trim().to_owned(),
            state: cols[4].trim().to_owned(),
            cpu_percent,
            memory_usage,
            ports: cols.get(5).copied().unwrap_or("").trim().to_owned(),
        });
    }
    Ok(containers)
}

pub async fn control_docker_container(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    container_id: &str,
    action: &str,
    distro: Option<&str>,
) -> Result<(), AppError> {
    validate_container_id(container_id)?;
    let command = match action {
        "start" | "stop" | "restart" => format!("docker {action} {container_id}"),
        "remove" => format!("docker rm {container_id}"),
        "remove_force" => format!("docker rm -f {container_id}"),
        _ => return Err(AppError::Validation("不支持的容器操作".into())),
    };
    exec_session_command(sessions, local_pty, session_id, distro, &command).await?;
    Ok(())
}

pub async fn read_docker_logs(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    container_id: &str,
    tail: u16,
    distro: Option<&str>,
) -> Result<String, AppError> {
    validate_container_id(container_id)?;
    let count = tail.clamp(20, 500);
    exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        &format!("docker logs --tail {count} {container_id} 2>&1"),
    )
    .await
}

fn validate_docker_image_ref(image_ref: &str) -> Result<(), AppError> {
    if image_ref.is_empty()
        || image_ref.starts_with('-')
        || image_ref.contains("..")
        || !image_ref
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-' | ':' | '/' | '@'))
    {
        return Err(AppError::Validation("镜像 ID 或名称格式无效".into()));
    }
    Ok(())
}

pub(crate) fn parse_docker_images(raw: &str) -> Vec<DockerImage> {
    let mut images = Vec::new();
    for line in raw.lines() {
        let cols = line.split('\t').collect::<Vec<_>>();
        if cols.len() < 4 {
            continue;
        }
        images.push(DockerImage {
            id: cols[0].trim().to_owned(),
            repository: cols[1].trim().to_owned(),
            tag: cols[2].trim().to_owned(),
            size: cols[3].trim().to_owned(),
            created: cols.get(4).copied().unwrap_or("").trim().to_owned(),
        });
    }
    images
}

pub async fn list_docker_images(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    distro: Option<&str>,
) -> Result<Vec<DockerImage>, AppError> {
    let raw = exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        "docker images --format '{{.ID}}\\t{{.Repository}}\\t{{.Tag}}\\t{{.Size}}\\t{{.CreatedSince}}' 2>/dev/null",
    )
    .await?;
    Ok(parse_docker_images(&raw))
}

pub async fn remove_docker_image(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    image_id: &str,
    force: bool,
    distro: Option<&str>,
) -> Result<(), AppError> {
    validate_docker_image_ref(image_id)?;
    let flag = if force { "-f " } else { "" };
    exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        &format!("docker rmi {flag}{image_id}"),
    )
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct RawComposeProject {
    #[serde(alias = "Name", alias = "name")]
    name: String,
    #[serde(default, alias = "Status", alias = "status")]
    status: String,
    #[serde(default, alias = "ConfigFiles", alias = "config_files")]
    config_files: String,
}

pub(crate) fn parse_docker_compose_projects(raw: &str) -> Vec<DockerComposeProject> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let Ok(rows) = serde_json::from_str::<Vec<RawComposeProject>>(trimmed) else {
        return Vec::new();
    };
    rows.into_iter()
        .filter(|row| !row.name.trim().is_empty())
        .map(|row| DockerComposeProject {
            name: row.name,
            status: row.status,
            config_files: row.config_files,
        })
        .collect()
}

pub async fn list_docker_compose_projects(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    distro: Option<&str>,
) -> Result<Vec<DockerComposeProject>, AppError> {
    let raw = exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        "docker compose ls -a --format json 2>/dev/null",
    )
    .await?;
    Ok(parse_docker_compose_projects(&raw))
}

pub async fn control_docker_compose(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    project: &str,
    action: &str,
    distro: Option<&str>,
) -> Result<(), AppError> {
    validate_container_id(project)?;
    if !matches!(action, "start" | "stop" | "restart" | "down") {
        return Err(AppError::Validation("不支持的 Compose 操作".into()));
    }
    exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        &format!("docker compose -p {project} {action}"),
    )
    .await?;
    Ok(())
}

pub async fn read_docker_compose_logs(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    project: &str,
    tail: u16,
    distro: Option<&str>,
) -> Result<String, AppError> {
    validate_container_id(project)?;
    let count = tail.clamp(20, 500);
    exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        &format!("docker compose -p {project} logs --tail {count} 2>&1"),
    )
    .await
}

fn parse_ss_process(tail: &str) -> (Option<u32>, String) {
    let name = tail
        .split('"')
        .nth(1)
        .map(str::trim)
        .unwrap_or("")
        .to_owned();
    let pid = tail
        .split("pid=")
        .nth(1)
        .and_then(|rest| {
            let digits = rest
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>();
            digits.parse::<u32>().ok()
        });
    (pid, name)
}

pub(crate) fn parse_linux_listening_ports(raw: &str) -> Vec<ListeningPort> {
    let mut seen = HashSet::new();
    let mut ports = Vec::new();
    for line in raw.lines() {
        let cols = line.split_whitespace().collect::<Vec<_>>();
        if cols.len() < 5 {
            continue;
        }
        let head = cols[0].to_ascii_lowercase();
        let proto = if head.starts_with("tcp") {
            "TCP"
        } else if head.starts_with("udp") {
            "UDP"
        } else {
            continue;
        };

        // `ss -tulnpH`: `tcp LISTEN 0 128 0.0.0.0:80 0.0.0.0:* users:(("nginx",pid=101,fd=6))`
        // `netstat -tulnp`: `tcp 0 0 0.0.0.0:22 0.0.0.0:* LISTEN 1001/sshd`
        let (local_raw, pid, process_name) =
            if matches!(cols[1], "LISTEN" | "UNCONN") {
                let (pid, proc_name) = cols
                    .iter()
                    .find(|col| col.contains("users:("))
                    .map(|col| parse_ss_process(col))
                    .unwrap_or((None, String::new()));
                (cols[4], pid, proc_name)
            } else if cols[1].chars().all(|c| c.is_ascii_digit()) {
                if proto == "TCP" && !cols.contains(&"LISTEN") {
                    continue;
                }
                let proc_col = cols
                    .iter()
                    .rev()
                    .find(|col| col.contains('/') && col.split('/').next().is_some_and(|p| p.chars().all(|c| c.is_ascii_digit())));
                let (pid, proc_name) = proc_col
                    .and_then(|col| col.split_once('/'))
                    .map(|(p, name)| (p.parse::<u32>().ok(), name.to_owned()))
                    .unwrap_or((None, String::new()));
                (cols[3], pid, proc_name)
            } else {
                continue;
            };

        let Some((addr_part, port_str)) = local_raw.rsplit_once(':') else {
            continue;
        };
        let Ok(port) = port_str.parse::<u16>() else {
            continue;
        };
        let local_address = addr_part.trim().to_owned();
        let key = (proto.to_owned(), local_address.clone(), port, pid);
        if !seen.insert(key) {
            continue;
        }
        ports.push(ListeningPort {
            protocol: proto.to_owned(),
            local_address,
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

pub async fn list_listening_ports(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: &str,
    distro: Option<&str>,
) -> Result<Vec<ListeningPort>, AppError> {
    if matches!(
        local_pty.session_kind(session_id),
        Some(LocalShellKind::PowerShell | LocalShellKind::Cmd)
    ) {
        return crate::local_pty::list_windows_listening_ports().await;
    }
    let raw = exec_session_command(
        sessions,
        local_pty,
        session_id,
        distro,
        "ss -tulnpH 2>/dev/null || netstat -tulnp 2>/dev/null",
    )
    .await?;
    Ok(parse_linux_listening_ports(&raw))
}

fn posix_shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn is_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || path.starts_with("\\\\")
}

fn parse_lsof_file_locks(raw: &str) -> Vec<FileLockHolder> {
    let mut by_pid: HashMap<u32, FileLockHolder> = HashMap::new();
    let mut current_pid: Option<u32> = None;

    for line in raw.lines() {
        let Some(first) = line.chars().next() else {
            continue;
        };
        let rest = &line[first.len_utf8()..];
        match first {
            'p' => {
                if let Ok(pid) = rest.trim().parse::<u32>() {
                    current_pid = Some(pid);
                    by_pid.entry(pid).or_insert_with(|| FileLockHolder {
                        pid,
                        name: format!("PID {pid}"),
                        app_type: "linux".into(),
                        service_name: None,
                        executable_path: None,
                        user: None,
                        fd: None,
                        matched_paths: Vec::new(),
                        critical: pid <= 1,
                    });
                } else {
                    current_pid = None;
                }
            }
            'c' => {
                let cmd = rest.trim();
                if let Some(pid) = current_pid {
                    if let Some(holder) = by_pid.get_mut(&pid) {
                        if !cmd.is_empty() {
                            holder.name = cmd.to_owned();
                        }
                    }
                }
            }
            'L' | 'u' => {
                let value = rest.trim();
                if !value.is_empty() {
                    if let Some(pid) = current_pid {
                        if let Some(holder) = by_pid.get_mut(&pid) {
                            if holder.user.is_none() || first == 'L' {
                                holder.user = Some(value.to_owned());
                            }
                        }
                    }
                }
            }
            'f' => {
                let fd = rest.trim();
                if !fd.is_empty() {
                    if let Some(pid) = current_pid {
                        if let Some(holder) = by_pid.get_mut(&pid) {
                            if holder.fd.is_none() {
                                holder.fd = Some(fd.to_owned());
                            }
                        }
                    }
                }
            }
            'n' => {
                let path = rest.trim();
                if !path.is_empty() {
                    if let Some(pid) = current_pid {
                        if let Some(holder) = by_pid.get_mut(&pid) {
                            if holder.matched_paths.len() < 20
                                && !holder.matched_paths.iter().any(|p| p == path)
                            {
                                holder.matched_paths.push(path.to_owned());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let mut holders: Vec<FileLockHolder> = by_pid.into_values().collect();
    holders.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.pid.cmp(&b.pid)));
    holders
}

fn parse_fuser_file_locks(target_path: &str, raw: &str) -> Vec<FileLockHolder> {
    let mut holders = Vec::new();
    let mut seen = HashSet::new();
    for line in raw.lines() {
        // The first row may include the entire path (including spaces) before the user.
        let trimmed = line.trim_start();
        let trimmed = trimmed
            .strip_prefix(target_path)
            .and_then(|s| s.strip_prefix(':'))
            .unwrap_or(trimmed);
        let cols: Vec<&str> = trimmed.split_whitespace().collect();
        let [user, pid_str, access, command @ ..] = cols.as_slice() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if !seen.insert(pid) {
            continue;
        }
        let name = if !command.is_empty() {
            command.join(" ")
        } else {
            format!("PID {pid}")
        };
        holders.push(FileLockHolder {
            pid,
            name,
            app_type: "linux".into(),
            service_name: None,
            executable_path: None,
            user: Some((*user).to_owned()),
            fd: Some((*access).to_owned()),
            matched_paths: vec![target_path.to_owned()],
            critical: pid <= 1,
        });
    }
    holders.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.pid.cmp(&b.pid)));
    holders
}

pub async fn detect_file_locks(
    sessions: &SessionManager,
    local_pty: &LocalPtyManager,
    session_id: Option<&str>,
    distro: Option<&str>,
    target_path: String,
) -> Result<FileLockReport, AppError> {
    let trimmed = target_path.trim().trim_matches('"').to_owned();
    if trimmed.is_empty() {
        return Err(AppError::Validation("请输入要检测的文件或文件夹路径".into()));
    }

    let Some(session_id) = session_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return crate::local_pty::detect_windows_file_locks(trimmed).await;
    };

    let kind = local_pty.session_kind(session_id);
    if matches!(kind, Some(LocalShellKind::PowerShell | LocalShellKind::Cmd))
        || (kind == Some(LocalShellKind::Wsl) && is_windows_path(&trimmed))
    {
        return crate::local_pty::detect_windows_file_locks(trimmed).await;
    }

    // psmisc fuser rejects "--". Prefix relative options so a filename cannot be a flag.
    let target = if trimmed.starts_with('-') {
        format!("./{trimmed}")
    } else {
        trimmed.clone()
    };
    let q = posix_shell_quote(&target);
    let script = format!(
        "target={q}; \
         if [ ! -e \"$target\" ]; then echo '__RUFE_MISSING__'; exit 0; fi; \
         if [ -d \"$target\" ]; then echo '__RUFE_DIR__'; else echo '__RUFE_FILE__'; fi; \
         if command -v lsof >/dev/null 2>&1; then \
           echo '__RUFE_SRC_LSOF__'; \
           if [ -d \"$target\" ]; then lsof -nP -F pcLuftn +D \"$target\" 2>/dev/null; else lsof -nP -F pcLuftn -- \"$target\" 2>/dev/null; fi; \
         elif command -v fuser >/dev/null 2>&1; then \
           echo '__RUFE_SRC_FUSER__'; \
           LC_ALL=C fuser -v \"$target\" 2>&1 || true; \
         else \
           echo '__RUFE_NO_TOOL__'; \
         fi"
    );

    let raw = exec_session_command(sessions, local_pty, session_id, distro, &script).await?;
    if raw.lines().any(|line| line == "__RUFE_MISSING__") {
        return Err(AppError::Validation(format!("路径不存在：{trimmed}")));
    }
    if raw.lines().any(|line| line == "__RUFE_NO_TOOL__") {
        return Err(AppError::Validation(
            "目标系统未安装 lsof 或 fuser，请先安装其中之一后重试".into(),
        ));
    }

    let is_dir = raw.lines().any(|line| line == "__RUFE_DIR__");
    let (source, body) = if let Some(idx) = raw.find("__RUFE_SRC_LSOF__") {
        ("lsof", &raw[idx + "__RUFE_SRC_LSOF__".len()..])
    } else if let Some(idx) = raw.find("__RUFE_SRC_FUSER__") {
        ("fuser", &raw[idx + "__RUFE_SRC_FUSER__".len()..])
    } else {
        return Err(AppError::Io("无法识别文件占用检测结果".into()));
    };

    let holders = if source == "fuser" {
        parse_fuser_file_locks(&target, body)
    } else {
        parse_lsof_file_locks(body)
    };

    Ok(FileLockReport {
        target_path: trimmed,
        is_dir,
        scanned_files: usize::from(!is_dir),
        truncated: false,
        source: source.into(),
        holders,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn local_listing_and_diff_keep_directories_first_and_preserve_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("z-folder")).unwrap();
        std::fs::write(dir.path().join("b.txt"), b"local").unwrap();
        std::fs::write(dir.path().join("A.txt"), b"a").unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let (_, entries) = list_local_directory(root.clone()).await.unwrap();
        assert_eq!(entries[0].name, "z-folder");
        assert_eq!(entries[1].name, "A.txt");
        let remote = ["b.txt", "only.txt", ".", ".."].map(|name| RemoteEntry {
            name: name.into(),
            path: format!("/{name}"),
            is_dir: false,
            size: 1,
            modified_at: None,
            permissions: None,
        });
        let diff = compare_entries(entries, remote.to_vec());
        assert_eq!(diff.len(), 4);
        assert!(diff[0].is_dir);
        assert!(matches!(diff[1].status, DiffStatus::OnlyLocal));
        assert!(matches!(diff[2].status, DiffStatus::SizeDiff));
        assert_eq!(diff[2].remote_path.as_deref(), Some("/b.txt"));
        assert_eq!(diff[2].local_path.as_deref().map(PathBuf::from), Some(dir.path().join("b.txt")));
        assert!(matches!(diff[3].status, DiffStatus::OnlyRemote));
    }

    #[test]
    fn comparison_detects_same_size_edits_outside_timestamp_tolerance() {
        let compare = |time| {
            let local = LocalEntry {
                name: "a".into(),
                path: "a".into(),
                is_dir: false,
                size: 42,
                modified_at: Some(100),
            };
            let remote = RemoteEntry {
                name: "a".into(),
                path: "/a".into(),
                is_dir: false,
                size: 42,
                modified_at: time,
                permissions: None,
            };
            compare_entries(vec![local], vec![remote]).remove(0).status
        };
        assert!(matches!(compare(Some(90)), DiffStatus::NewerLocal));
        assert!(matches!(compare(Some(110)), DiffStatus::NewerRemote));
        assert!(matches!(compare(Some(102)), DiffStatus::Same));
        assert!(matches!(compare(None), DiffStatus::Same));
    }

    #[test]
    fn parses_linux_ss_and_netstat_listening_ports() {
        let ss = "\
tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=812,fd=3))\n\
udp UNCONN 0 0 127.0.0.53%lo:53 0.0.0.0:*\n\
tcp6 LISTEN 0 511 [::]:3000 [::]:* users:((\"node\",pid=4201,fd=21))\n";
        let parsed = parse_linux_listening_ports(ss);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].port, 22);
        assert_eq!(parsed[0].pid, Some(812));
        assert_eq!(parsed[0].process_name, "sshd");
        assert_eq!(parsed[1].port, 53);
        assert_eq!(parsed[1].protocol, "UDP");
        assert_eq!(parsed[2].port, 3000);
        assert_eq!(parsed[2].process_name, "node");

        let netstat = "tcp 0 0 127.0.0.1:8080 0.0.0.0:* LISTEN 9912/python3\n";
        let fallback = parse_linux_listening_ports(netstat);
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].port, 8080);
        assert_eq!(fallback[0].pid, Some(9912));
        assert_eq!(fallback[0].process_name, "python3");
    }

    #[test]
    fn parses_docker_images_and_compose_json() {
        let images = parse_docker_images(
            "1b3bc179b3ca\twhatapp-workbench\tlatest\t243MB\t6 hours ago\n",
        );
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].repository, "whatapp-workbench");
        assert_eq!(images[0].size, "243MB");

        let compose = parse_docker_compose_projects(
            r#"[{"Name":"dtk","Status":"running(5)","ConfigFiles":"/home/pc/dtk/compose.yml"}]"#,
        );
        assert_eq!(compose.len(), 1);
        assert_eq!(compose[0].name, "dtk");
        assert_eq!(compose[0].status, "running(5)");
    }

    #[test]
    fn parses_lsof_and_fuser_file_locks() {
        let lsof = "\
p4201\n\
cnode\n\
Ljiyue\n\
f21w\n\
n/srv/app/my file.log\n\
f22r\n\
n/srv/app/data.db\n\
p900\n\
cnginx\n\
u0\n\
f10r\n\
n/srv/app/data.db\n";
        let parsed = parse_lsof_file_locks(lsof);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "nginx");
        assert_eq!(parsed[0].pid, 900);
        assert_eq!(parsed[0].user.as_deref(), Some("0"));
        assert_eq!(parsed[1].name, "node");
        assert_eq!(parsed[1].pid, 4201);
        assert_eq!(parsed[1].user.as_deref(), Some("jiyue"));
        assert_eq!(parsed[1].fd.as_deref(), Some("21w"));
        assert_eq!(parsed[1].matched_paths.len(), 2);
        assert_eq!(parsed[1].matched_paths[0], "/srv/app/my file.log");

        let fuser = "\
                     USER        PID ACCESS COMMAND\n\
/srv/app/my data.db: root       900 F.... nginx\n\
                     jiyue     4201 f.... node\n";
        let fallback = parse_fuser_file_locks("/srv/app/my data.db", fuser);
        assert_eq!(fallback.len(), 2);
        assert_eq!(fallback[0].name, "nginx");
        assert_eq!(fallback[1].pid, 4201);
        assert!(is_windows_path(r"C:\Users\demo\test.txt"));
        assert!(is_windows_path("D:/work/app"));
        assert!(is_windows_path(r"\\server\share\file"));
        assert!(!is_windows_path("/home/demo/test.txt"));
    }
}
