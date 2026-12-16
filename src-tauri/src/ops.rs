use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use serde::Deserialize;

use crate::{
    domain::{
        AppError, DiffStatus, DockerComposeProject, DockerContainer, DockerImage, FileDiffEntry,
        ListeningPort, LocalEntry, LocalShellKind, ProcessDetail, SystemdUnit,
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
        for letter in b'C'..=b'Z' {
            let root = format!("{}:\\", letter as char);
            if Path::new(&root).exists() {
                items.push((format!("{} 盘", letter as char), root));
            }
        }
    }
    items
}

pub fn list_local_directory(path: &str) -> Result<(String, Vec<LocalEntry>), AppError> {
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

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    Ok((resolved.to_string_lossy().into_owned(), entries))
}

pub async fn compare_local_remote(
    sessions: &SessionManager,
    session_id: &str,
    local_dir: &str,
    remote_dir: &str,
) -> Result<Vec<FileDiffEntry>, AppError> {
    let (_, local_entries) = list_local_directory(local_dir)?;
    let remote_entries = sessions.list_directory(session_id, remote_dir).await?;

    let mut local_map: HashMap<String, LocalEntry> = HashMap::new();
    for item in local_entries {
        local_map.insert(item.name.clone(), item);
    }

    let mut remote_map = HashMap::new();
    for item in remote_entries {
        if item.name == "." || item.name == ".." {
            continue;
        }
        remote_map.insert(item.name.clone(), item);
    }

    let mut names = local_map
        .keys()
        .chain(remote_map.keys())
        .cloned()
        .collect::<Vec<_>>();
    names.sort_by_key(|n| n.to_lowercase());
    names.dedup();

    let mut diffs = Vec::with_capacity(names.len());
    for name in names {
        let local = local_map.remove(&name);
        let remote = remote_map.remove(&name);
        let is_dir = local.as_ref().is_some_and(|l| l.is_dir)
            || remote.as_ref().is_some_and(|r| r.is_dir);

        let status = match (&local, &remote) {
            (Some(_), None) => DiffStatus::OnlyLocal,
            (None, Some(_)) => DiffStatus::OnlyRemote,
            (Some(l), Some(r)) => {
                if (l.is_dir && r.is_dir) || (!l.is_dir && !r.is_dir && l.size == r.size) {
                    DiffStatus::Same
                } else if l.is_dir != r.is_dir {
                    DiffStatus::SizeDiff
                } else if let (Some(lm), Some(rm)) = (l.modified_at, r.modified_at) {
                    if lm > rm + 2 {
                        DiffStatus::NewerLocal
                    } else if rm > lm + 2 {
                        DiffStatus::NewerRemote
                    } else {
                        DiffStatus::SizeDiff
                    }
                } else {
                    DiffStatus::SizeDiff
                }
            }
            (None, None) => continue,
        };

        diffs.push(FileDiffEntry {
            name,
            is_dir,
            local_path: local.as_ref().map(|l| l.path.clone()),
            remote_path: remote.as_ref().map(|r| r.path.clone()),
            local_size: local.as_ref().map(|l| l.size),
            remote_size: remote.as_ref().map(|r| r.size),
            local_modified_at: local.and_then(|l| l.modified_at),
            remote_modified_at: remote.and_then(|r| r.modified_at),
            status,
        });
    }

    diffs.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(diffs)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
