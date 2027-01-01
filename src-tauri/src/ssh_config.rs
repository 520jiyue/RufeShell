use crate::domain::{
    AppError, AuthKind, ConnectionBundle, ConnectionMeta, ConnectionProfile, ExportedConnection,
    SshConfigImportResult, SshConfigImportSkip,
};
use crate::AppState;
use glob::{MatchOptions, Pattern};
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Debug, Clone, Serialize, PartialEq, Eq, serde::Deserialize)]
pub struct SshConfigEntry {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: AuthKind,
    pub identity_files: Vec<String>,
    pub jumps: Vec<String>,
    pub forward_agent: bool,
    pub host_key_alias: Option<String>,
    pub warnings: Vec<String>,
    pub blocked: bool,
}

enum Line {
    Directive(String, Vec<String>),
    IncludeStart,
    IncludeEnd,
}

#[derive(Default)]
struct Config {
    lines: Vec<Line>,
    stack: Vec<PathBuf>,
    bytes: usize,
    base: PathBuf,
}

fn words(line: &str) -> Result<Vec<String>, AppError> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = line.trim_start_matches('\u{feff}').chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '#' if quote.is_none() && word.is_empty() => break,
            c if quote == Some(c) => quote = None,
            '\'' | '"' if quote.is_none() => quote = Some(ch),
            '\\' if matches!(chars.peek(), Some(' ' | '"' | '\'' | '#')) => {
                word.push(chars.next().unwrap())
            }
            c if quote.is_none() && (c.is_whitespace() || (c == '=' && tokens.is_empty())) => {
                if !word.is_empty() {
                    tokens.push(std::mem::take(&mut word));
                }
            }
            '=' if quote.is_none() && tokens.len() == 1 && word.is_empty() => (),
            _ => word.push(ch),
        }
    }
    if quote.is_some() {
        return Err(AppError::Validation("SSH config 引号未闭合".into()));
    }
    if !word.is_empty() {
        tokens.push(word);
    }
    Ok(tokens)
}

fn expand_home(value: &str) -> PathBuf {
    if let Some(relative) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        if let Some(home) = std::env::home_dir() {
            return home.join(relative);
        }
    }
    PathBuf::from(value)
}

impl Config {
    fn read(&mut self, path: &Path) -> Result<(), AppError> {
        let canonical = path.canonicalize()?;
        if self.stack.contains(&canonical) || self.stack.len() >= 16 {
            return Err(AppError::Validation(
                "SSH config Include 循环或嵌套过深".into(),
            ));
        }
        self.stack.push(canonical);
        let meta = fs::metadata(path)?;
        if !meta.is_file() || meta.len() > 4_194_304 || self.bytes + meta.len() as usize > 4_194_304
        {
            return Err(AppError::Validation(
                "SSH config 文件无效或超过 4 MiB".into(),
            ));
        }
        let text = fs::read_to_string(path)?;
        self.bytes += text.len();
        for line in text.lines() {
            let mut tokens = words(line)?;
            if tokens.is_empty() {
                continue;
            }
            let key = tokens.remove(0).to_ascii_lowercase();
            if tokens.is_empty() {
                return Err(AppError::Validation(format!("SSH config 缺少参数：{key}")));
            }
            if key != "include" {
                self.lines.push(Line::Directive(key, tokens));
                continue;
            }
            for include in tokens {
                let expanded = expand_home(&include);
                let pattern = if expanded.is_absolute() {
                    expanded.to_string_lossy().into_owned()
                } else {
                    PathBuf::from(Pattern::escape(&self.base.to_string_lossy()))
                        .join(expanded)
                        .to_string_lossy()
                        .into_owned()
                };
                let mut matched = Vec::new();
                for file in glob::glob(&pattern)
                    .map_err(|err| AppError::Validation(err.to_string()))?
                {
                    let file = file.map_err(|err| AppError::Io(err.to_string()))?;
                    match fs::metadata(&file) {
                        Ok(meta) if meta.is_file() => matched.push(file),
                        Ok(_) => continue,
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(err) => return Err(err.into()),
                    }
                }
                matched.sort();
                for file in matched {
                    self.lines.push(Line::IncludeStart);
                    self.read(&file)?;
                    self.lines.push(Line::IncludeEnd);
                }
            }
        }
        self.stack.pop();
        Ok(())
    }

    fn resolve(
        &self,
        alias: &str,
        user_override: Option<&str>,
        port_override: Option<u16>,
    ) -> Result<SshConfigEntry, AppError> {
        let mut active = true;
        let mut scopes: Vec<bool> = Vec::new();
        let mut values = HashMap::<&str, &str>::new();
        let mut keys = Vec::new();
        let mut warnings = Vec::new();
        let mut blocked = false;
        let mut proxy_jump_raw: Option<String> = None;
        for line in &self.lines {
            let (key, args) = match line {
                Line::IncludeStart => {
                    scopes.push(active);
                    continue;
                }
                Line::IncludeEnd => {
                    active = scopes.pop().unwrap_or(true);
                    continue;
                }
                Line::Directive(key, args) => (key, args),
            };
            let parent_active = scopes.last().copied().unwrap_or(true);
            let value = args[0].as_str();
            match key.as_str() {
                "host" => active = parent_active && matches_host(alias, args)?,
                "match" if args.len() == 1 && value.eq_ignore_ascii_case("all") => {
                    active = parent_active;
                }
                "match" if args.len() == 2 && value.eq_ignore_ascii_case("originalhost") => {
                    active = parent_active
                        && matches_host(
                            alias,
                            &args[1].split(',').map(str::to_owned).collect::<Vec<_>>(),
                        )?;
                }
                "match" => {
                    active = false;
                    if parent_active {
                        warnings.push("Match".into());
                    }
                }
                _ if !active => (),
                "identityfile" => {
                    if !value.eq_ignore_ascii_case("none") && !keys.contains(&value) {
                        keys.push(value);
                    }
                }
                "proxycommand" | "proxyjump" => {
                    if values.contains_key("route") {
                        continue;
                    }
                    values.insert("route", key);
                    if value.eq_ignore_ascii_case("none") {
                        continue;
                    }
                    if key == "proxycommand" {
                        blocked = true;
                        warnings.push("ProxyCommand".into());
                    } else {
                        proxy_jump_raw = Some(args.join(" "));
                    }
                }
                "challengeresponseauthentication" => {
                    values
                        .entry("kbdinteractiveauthentication")
                        .or_insert(value);
                }
                "hostname"
                | "user"
                | "port"
                | "hostkeyalias"
                | "forwardagent"
                | "preferredauthentications"
                | "kbdinteractiveauthentication"
                | "passwordauthentication"
                | "pubkeyauthentication" => {
                    values.entry(key).or_insert(value);
                }
                "localcommand" | "remotecommand" | "identityagent" | "certificatefile"
                | "userknownhostsfile" => warnings.push(key.clone()),
                _ => (),
            }
        }
        let username = user_override
            .map(str::to_owned)
            .or_else(|| values.get("user").map(|s| s.to_string()))
            .unwrap_or_else(|| {
                std::env::var(if cfg!(windows) { "USERNAME" } else { "USER" }).unwrap_or_default()
            });
        let port = port_override.unwrap_or_else(|| {
            values
                .get("port")
                .unwrap_or(&"22")
                .parse::<u16>()
                .unwrap_or_default()
        });
        if port == 0 {
            warnings.push("Port".into());
            blocked = true;
        }
        let host = values
            .get("hostname")
            .unwrap_or(&alias)
            .replace("%h", alias);
        // Profiles have one primary method. Keep the existing key/password
        // default unless the host specifies a different order or disables one.
        let enabled = |option: &str| {
            !values
                .get(option)
                .is_some_and(|v| v.eq_ignore_ascii_case("no"))
        };
        let preferred = values
            .get("preferredauthentications")
            .copied()
            .unwrap_or("publickey,password,keyboard-interactive");
        let auth = preferred
            .split(',')
            .find_map(|method| match method.to_ascii_lowercase().as_str() {
                "publickey" if !keys.is_empty() && enabled("pubkeyauthentication") => {
                    Some(AuthKind::PrivateKey)
                }
                "keyboard-interactive" if enabled("kbdinteractiveauthentication") => {
                    Some(AuthKind::KeyboardInteractive)
                }
                "password" if enabled("passwordauthentication") => Some(AuthKind::Password),
                _ => None,
            })
            .unwrap_or_else(|| {
                blocked = true;
                warnings.push("PreferredAuthentications".into());
                AuthKind::Password
            });
        if auth != AuthKind::PrivateKey {
            keys.clear();
        }
        let identity_files = keys
            .into_iter()
            .map(|k| {
                let path = k
                    .replace("%h", &host)
                    .replace("%n", alias)
                    .replace("%r", &username)
                    .replace("%p", &port.to_string())
                    .replace(
                        "%d",
                        &std::env::home_dir().unwrap_or_default().to_string_lossy(),
                    );
                expand_home(&path).to_string_lossy().into_owned()
            })
            .collect();
        let jumps = proxy_jump_raw
            .map(|s| s.split(',').map(|item| item.trim().to_owned()).collect())
            .unwrap_or_default();
        let forward_agent = values
            .get("forwardagent")
            .is_some_and(|v| !v.eq_ignore_ascii_case("no"));
        let host_key_alias = values
            .get("hostkeyalias")
            .filter(|v| !v.eq_ignore_ascii_case("none"))
            .map(|v| v.to_string());
        if host_key_alias.as_deref().is_some_and(|v| {
            v.is_empty()
                || v.starts_with('#')
                || v.chars().any(|ch| ch.is_whitespace() || ch.is_control())
        }) {
            warnings.push("HostKeyAlias".into());
            blocked = true;
        }
        warnings.sort();
        warnings.dedup();
        Ok(SshConfigEntry {
            alias: alias.into(),
            host,
            port,
            username,
            auth,
            identity_files,
            jumps,
            forward_agent,
            host_key_alias,
            warnings,
            blocked,
        })
    }
}

fn matches_host(alias: &str, patterns: &[String]) -> Result<bool, AppError> {
    let mut matched = false;
    for raw in patterns {
        let pattern = Pattern::new(raw.trim_start_matches('!'))
            .map_err(|e| AppError::Validation(e.to_string()))?;
        if pattern.matches_with(
            alias,
            MatchOptions {
                case_sensitive: false,
                ..MatchOptions::new()
            },
        ) {
            if raw.starts_with('!') {
                return Ok(false);
            }
            matched = true;
        }
    }
    Ok(matched)
}

fn jump_parts(value: &str) -> Result<(&str, Option<&str>, Option<u16>), AppError> {
    let (user, host) = value
        .rsplit_once('@')
        .map_or((None, value), |(user, host)| (Some(user), host));
    let (host, port) = match host.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') || host.ends_with(']') => (
            host,
            Some(
                port.parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| AppError::Validation("ProxyJump 端口无效".into()))?,
            ),
        ),
        _ => (host, None),
    };
    let host = host.trim_matches(['[', ']']);
    if host.is_empty() || user == Some("") || host.contains(['*', '?', '/', '@']) {
        return Err(AppError::Validation("ProxyJump 地址无效".into()));
    }
    Ok((host, user, port))
}

pub fn parse(path: &Path) -> Result<Vec<SshConfigEntry>, AppError> {
    let mut config = Config {
        base: path.parent().unwrap_or(Path::new(".")).to_owned(),
        ..Config::default()
    };
    config.read(path)?;
    let mut names: Vec<(String, bool)> = Vec::new();
    let mut known = HashSet::new();
    for line in &config.lines {
        let Line::Directive(directive, args) = line else {
            continue;
        };
        if directive != "host" {
            continue;
        }
        for name in args {
            if !name.starts_with('!')
                && !name.contains(['*', '?'])
                && known.insert(name.to_lowercase())
            {
                names.push((name.clone(), false));
            }
        }
    }
    let mut entries = Vec::new();
    let mut i = 0;
    while i < names.len() {
        let (name, is_jump) = names[i].clone();
        let mut row = if is_jump {
            let (host, user, port) = jump_parts(&name)?;
            let mut row = config.resolve(host, user, port)?;
            row.alias = name.clone();
            row
        } else {
            config.resolve(&name, None, None)?
        };
        let mut valid_jumps = Vec::with_capacity(row.jumps.len());
        let mut invalid_jump = false;
        for jump in row.jumps {
            let key = jump.to_lowercase();
            if known.contains(&key) {
                valid_jumps.push(jump);
                continue;
            }
            if jump_parts(&jump).is_ok() {
                known.insert(key);
                names.push((jump.clone(), true));
                valid_jumps.push(jump);
            } else {
                invalid_jump = true;
            }
        }
        row.jumps = valid_jumps;
        if invalid_jump {
            row.blocked = true;
            row.warnings.push("ProxyJump".into());
            row.warnings.sort();
            row.warnings.dedup();
        }
        entries.push(row);
        i += 1;
    }
    Ok(entries)
}

#[tauri::command]
pub async fn preview_ssh_config(path: Option<String>) -> Result<Vec<SshConfigEntry>, AppError> {
    tokio::task::spawn_blocking(move || {
        let Some(path) = path else {
            let default = expand_home("~/.ssh/config");
            if !default.try_exists()? {
                return Err(AppError::DefaultSshConfigMissing);
            }
            return parse(&default);
        };
        parse(Path::new(&path))
    })
    .await
    .map_err(|err| AppError::Io(err.to_string()))?
}

#[derive(serde::Deserialize)]
pub(crate) struct Selection {
    entry: SshConfigEntry,
    name: String,
    identity: Option<String>,
    forward_agent: bool,
}

fn prepare_import(
    entries: Vec<SshConfigEntry>,
    selections: Vec<Selection>,
    existing: &[ConnectionProfile],
) -> Result<(ConnectionBundle, Vec<SshConfigImportSkip>), AppError> {
    let mut selected: HashMap<_, _> = selections
        .into_iter()
        .map(|v| (v.entry.alias.clone(), v))
        .collect();
    let mut aliases = HashMap::new();
    let mut connections = Vec::new();
    let mut skipped = Vec::new();
    let mut names = HashSet::new();
    for entry in entries {
        let Some(selection) = selected.remove(&entry.alias) else {
            continue;
        };
        if entry != selection.entry {
            return Err(AppError::Validation("SSH config 已变化，请重新预览".into()));
        }
        let name = selection.name.trim().to_owned();
        let duplicate = existing.iter().find(|p| p.name.eq_ignore_ascii_case(&name));
        let reason = if entry.blocked || entry.username.is_empty() || name.is_empty() {
            Some("invalid")
        } else if duplicate.is_some_and(|p| {
            p.host != entry.host || p.port != entry.port || p.username != entry.username
        }) || !names.insert(name.to_lowercase())
        {
            Some("conflict")
        } else if selection
            .identity
            .as_ref()
            .is_some_and(|key| !entry.identity_files.contains(key))
            || (!entry.identity_files.is_empty() && selection.identity.is_none())
        {
            Some("identity")
        } else {
            None
        };
        if let Some(reason) = reason {
            skipped.push(SshConfigImportSkip {
                alias: entry.alias,
                reason: reason.into(),
            });
            continue;
        }
        if let Some(saved) = duplicate {
            skipped.push(SshConfigImportSkip {
                alias: entry.alias.clone(),
                reason: "duplicate".into(),
            });
            aliases.insert(entry.alias.to_lowercase(), connections.len());
            connections.push(ExportedConnection {
                name: saved.name.clone(),
                host: saved.host.clone(),
                port: saved.port,
                username: saved.username.clone(),
                auth: saved.auth.clone(),
                private_key_path: saved.private_key_path.clone(),
                meta: ConnectionMeta::default(),
            });
            continue;
        }
        aliases.insert(entry.alias.to_lowercase(), connections.len());
        connections.push(ExportedConnection {
            name,
            host: entry.host,
            port: entry.port,
            username: entry.username,
            auth: entry.auth,
            private_key_path: selection.identity,
            meta: ConnectionMeta {
                jump_profile_ids: entry.jumps,
                host_key_alias: entry.host_key_alias,
                agent_forward: entry.forward_agent && selection.forward_agent,
                ..Default::default()
            },
        });
    }
    if !selected.is_empty() {
        return Err(AppError::Validation("SSH config 已变化，请重新预览".into()));
    }
    // Resolve dependencies before writing anything. Missing references must never become direct routes.
    for entry in &mut connections {
        for jump in &mut entry.meta.jump_profile_ids {
            let index = aliases.get(&jump.to_lowercase()).ok_or_else(|| {
                AppError::Validation(format!("{} → {}：请一并选择有效跳板", entry.name, jump))
            })?;
            *jump = format!("entry:{index}");
        }
    }
    Ok((
        ConnectionBundle {
            schema_version: 1,
            exported_at: 0,
            connections,
        },
        skipped,
    ))
}

#[tauri::command]
pub(crate) async fn import_ssh_config(
    path: Option<String>,
    selections: Vec<Selection>,
    state: tauri::State<'_, AppState>,
) -> Result<SshConfigImportResult, AppError> {
    let entries = preview_ssh_config(path).await?;
    let existing = state.store.list()?;
    let (bundle, skipped) = prepare_import(entries, selections, &existing)?;
    let imported = crate::save_bundle(bundle, &state)?;
    Ok(SshConfigImportResult { imported, skipped })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn aliases_defaults_includes_and_jump_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config");
        fs::write(
            dir.path().join("a.conf"),
            "Host edge\n HostName edge.example\n Port 2222\n",
        )
        .unwrap();
        fs::write(
            &file,
            r#"Include *.conf
Host app-a app-b
 HostName=%h.example
 User deploy
 IdentityFile "~/key with space"
 ProxyJump ops@edge:2201
 ForwardAgent no
Host app-* !app-b
 Port 2200
Host *
 Port 22
 User fallback
 IdentityFile ~/.ssh/default
 ForwardAgent yes
"#,
        )
        .unwrap();
        let rows = parse(&file).unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1].host, "app-a.example");
        assert_eq!(rows[1].port, 2200);
        assert_eq!(rows[2].port, 22);
        assert_eq!(rows[2].identity_files.len(), 2);
        assert!(!rows[2].forward_agent);
        assert_eq!(rows[3].host, "edge.example");
        assert_eq!(rows[3].username, "ops");
        assert_eq!(rows[3].port, 2201);
        fs::write(&file, "Include config").unwrap();
        assert!(parse(&file).is_err());
    }

    #[test]
    fn selected_keys_routes_duplicates_and_agent_consent() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config");
        fs::write(&file, "Host entry\n User ops\nHost relay\n User ops\n ProxyJump entry\nHost app\n User deploy\n IdentityFile one\n IdentityFile two\n ProxyJump relay\n ForwardAgent yes\n HostKeyAlias production").unwrap();
        let entries = parse(&file).unwrap();
        let select = |entry: &SshConfigEntry| Selection {
            entry: entry.clone(),
            name: entry.alias.clone(),
            identity: entry.identity_files.last().cloned(),
            forward_agent: false,
        };
        assert!(prepare_import(entries.clone(), vec![select(&entries[2])], &[]).is_err());
        let mut wb = crate::domain::WorkbenchState::default();
        let (bundle, skipped) =
            prepare_import(entries.clone(), entries.iter().map(select).collect(), &[]).unwrap();
        assert!(skipped.is_empty());
        let profiles = crate::unpack_connections(bundle, &[], &mut wb).unwrap();
        let app = &profiles[2];
        assert_eq!(app.private_key_path.as_deref(), Some("two"));
        assert!(!wb.connection_meta[&app.id].agent_forward);
        assert_eq!(
            crate::route_profiles(&app.id, &profiles, &wb)
                .unwrap()
                .len(),
            3
        );
        let (bundle, skipped) = prepare_import(
            entries.clone(),
            entries.iter().map(select).collect(),
            &profiles,
        )
        .unwrap();
        assert_eq!(skipped.len(), 3);
        assert!(crate::unpack_connections(bundle, &profiles, &mut wb)
            .unwrap()
            .is_empty());
        let mut choices: Vec<_> = entries.iter().map(select).collect();
        choices[2].forward_agent = true;
        let (bundle, _) = prepare_import(entries, choices, &[]).unwrap();
        assert!(bundle.connections[2].meta.agent_forward);
    }

    #[test]
    fn preferred_authentication_survives_preview_and_import() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config");
        fs::write(
            &file,
            "Host interactive\n PreferredAuthentications keyboard-interactive\n KbdInteractiveAuthentication yes\n\
             Host key\n PreferredAuthentications publickey,keyboard-interactive\n\
             Host disabled\n ChallengeResponseAuthentication no\n\
             Host unsupported\n PreferredAuthentications gssapi-with-mic\n\
             Host *\n User qa\n IdentityFile id_test\n PreferredAuthentications keyboard-interactive,password",
        )
        .unwrap();
        let entries = parse(&file).unwrap();
        assert_eq!(entries[0].auth, AuthKind::KeyboardInteractive);
        assert!(entries[0].identity_files.is_empty());
        assert!(entries[3].blocked);
        let choices = entries
            .iter()
            .map(|entry| Selection {
                entry: entry.clone(),
                name: entry.alias.clone(),
                identity: entry.identity_files.first().cloned(),
                forward_agent: false,
            })
            .collect();
        let (bundle, skipped) = prepare_import(entries, choices, &[]).unwrap();
        assert_eq!(skipped.len(), 1);
        let profiles = crate::unpack_connections(bundle, &[], &mut Default::default()).unwrap();
        assert_eq!(profiles[0].auth, AuthKind::KeyboardInteractive);
        assert_eq!(profiles[1].auth, AuthKind::PrivateKey);
        assert_eq!(profiles[2].auth, AuthKind::Password);
    }

    #[test]
    fn external_commands_are_never_evaluated() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config");
        fs::write(&file,"Host a\n ProxyCommand custom-command\nMatch exec echo\n User injected\nHost b\n User actual").unwrap();
        let rows = parse(&file).unwrap();
        assert!(rows[0].blocked);
        assert_ne!(rows[0].username, "injected");
        assert_eq!(rows[1].username, "actual");
    }

    #[test]
    fn import_maps_jump_aliases_to_new_and_existing_profiles_and_deduplicates() {
        let entry = |alias: &str, host: &str, jumps: &[&str]| SshConfigEntry {
            alias: alias.into(),
            host: host.into(),
            port: 22,
            username: "deploy".into(),
            auth: AuthKind::Password,
            identity_files: Vec::new(),
            jumps: jumps.iter().map(|jump| (*jump).into()).collect(),
            forward_agent: false,
            host_key_alias: None,
            warnings: Vec::new(),
            blocked: false,
        };
        let entries = vec![
            entry("edge", "edge.internal", &[]),
            entry("relay", "relay.internal", &[]),
            entry("application", "app.internal", &["edge", "relay"]),
        ];
        let selections = || {
            entries
                .iter()
                .cloned()
                .map(|entry| Selection {
                    name: entry.alias.clone(),
                    entry,
                    identity: None,
                    forward_agent: false,
                })
                .collect::<Vec<_>>()
        };
        let existing_edge = crate::domain::ConnectionProfile::with_id(
            "known-edge".into(),
            crate::domain::ConnectionDraft {
                name: "edge".into(),
                host: "edge.internal".into(),
                port: 22,
                username: "deploy".into(),
                auth: crate::domain::AuthKind::KeyboardInteractive,
                private_key_path: None,
            },
        )
        .unwrap();

        let (bundle, skipped) =
            prepare_import(entries.clone(), selections(), std::slice::from_ref(&existing_edge)).unwrap();
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].alias, "edge");
        assert_eq!(skipped[0].reason, "duplicate");
        assert_eq!(
            bundle.connections[2].meta.jump_profile_ids,
            vec!["entry:0".to_owned(), "entry:1".to_owned()]
        );

        let mut workbench = crate::domain::WorkbenchState::default();
        let imported =
            crate::unpack_connections(bundle, std::slice::from_ref(&existing_edge), &mut workbench).unwrap();
        assert_eq!(imported.len(), 2);
        let relay = imported
            .iter()
            .find(|profile| profile.name == "relay")
            .unwrap();
        let application = imported
            .iter()
            .find(|profile| profile.name == "application")
            .unwrap();
        assert_eq!(
            workbench.connection_meta[&application.id].jump_profile_ids,
            vec![existing_edge.id.clone(), relay.id.clone()]
        );

        let all_existing = [existing_edge, relay.clone(), application.clone()];
        let existing_route = workbench.connection_meta[&application.id]
            .jump_profile_ids
            .clone();
        let (duplicate_bundle, duplicate_skips) =
            prepare_import(entries.clone(), selections(), &all_existing).unwrap();
        assert_eq!(duplicate_skips.len(), 3);
        assert!(duplicate_skips
            .iter()
            .all(|skip| skip.reason == "duplicate"));
        let repeated =
            crate::unpack_connections(duplicate_bundle, &all_existing, &mut workbench).unwrap();
        assert!(repeated.is_empty());
        assert_eq!(
            workbench.connection_meta[&application.id].jump_profile_ids,
            existing_route
        );
    }

    #[test]
    fn literal_host_aliases_with_colons_slashes_and_malformed_proxyjump_do_not_break_preview() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("config");
        fs::write(
            &file,
            r#"Host prod:web
 HostName 10.0.0.10
 Port 2222
 User ops
Host team/api
 HostName 10.0.0.11
 User deploy
Host mysql:3306
 HostName 10.0.0.12
 Port 22
 User dba
 ProxyJump prod:web
Host broken-jump
 HostName 10.0.0.13
 User bob
 ProxyJump bastion:badport
"#,
        )
        .unwrap();

        let entries = parse(&file).unwrap();
        assert_eq!(entries.len(), 4);

        assert_eq!(entries[0].alias, "prod:web");
        assert_eq!(entries[0].host, "10.0.0.10");
        assert_eq!(entries[0].port, 2222);
        assert!(!entries[0].blocked);

        assert_eq!(entries[1].alias, "team/api");
        assert_eq!(entries[1].host, "10.0.0.11");
        assert!(!entries[1].blocked);

        assert_eq!(entries[2].alias, "mysql:3306");
        assert_eq!(entries[2].host, "10.0.0.12");
        assert_eq!(entries[2].port, 22);
        assert_eq!(entries[2].jumps, vec!["prod:web"]);
        assert!(!entries[2].blocked);

        assert_eq!(entries[3].alias, "broken-jump");
        assert!(entries[3].blocked);
        assert!(entries[3].warnings.contains(&"ProxyJump".to_owned()));

        let selections = entries[..3]
            .iter()
            .map(|entry| Selection {
                entry: entry.clone(),
                name: entry.alias.clone(),
                identity: None,
                forward_agent: false,
            })
            .collect();
        let (bundle, skipped) = prepare_import(entries, selections, &[]).unwrap();
        assert!(skipped.is_empty());
        let mut wb = crate::domain::WorkbenchState::default();
        let imported = crate::unpack_connections(bundle, &[], &mut wb).unwrap();
        let prod_web = imported.iter().find(|p| p.name == "prod:web").unwrap();
        let mysql = imported.iter().find(|p| p.name == "mysql:3306").unwrap();
        assert_eq!(
            wb.connection_meta[&mysql.id].jump_profile_ids,
            vec![prod_web.id.clone()]
        );
    }

    #[test]
    fn include_skips_directories_and_isolates_host_scopes() {
        let dir = tempfile::tempdir().unwrap();
        let conf_d = dir.path().join("conf.d");
        fs::create_dir_all(conf_d.join("archive")).unwrap();
        fs::write(
            conf_d.join("01-work.conf"),
            "Host work-only\n HostName 10.1.0.1\n User workuser\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("prod-extra.conf"),
            "User produser\nHost prod-db\n Port 2202\n",
        )
        .unwrap();
        let file = dir.path().join("config");
        fs::write(
            &file,
            r#"Host prod-*
 Include prod-extra.conf
 Port 2220
Host prod-web
 HostName 10.2.0.1
Host prod-db
 HostName 10.2.0.2
Host *
 Include conf.d/*
 User globaluser
Host home-box
 HostName 10.3.0.1
"#,
        )
        .unwrap();

        let entries = parse(&file).unwrap();
        let by_alias = |alias: &str| entries.iter().find(|e| e.alias == alias).unwrap();

        assert_eq!(by_alias("work-only").username, "workuser");
        assert_eq!(by_alias("home-box").username, "globaluser");
        assert_eq!(by_alias("home-box").port, 22);
        assert_eq!(by_alias("prod-web").username, "produser");
        assert_eq!(by_alias("prod-web").port, 2220);
        assert_eq!(by_alias("prod-db").username, "produser");
        assert_eq!(by_alias("prod-db").port, 2202);
    }

    #[test]
    fn proxy_jump_overrides_expand_in_identity_file_and_include_escapes_base_dir() {
        let dir = tempfile::tempdir().unwrap();
        let bracketed = dir.path().join("ssh [work]");
        fs::create_dir_all(&bracketed).unwrap();
        fs::write(
            bracketed.join("extra.conf"),
            "Host app\n HostName 10.9.0.2\n ProxyJump deploy@bastion:2222\n",
        )
        .unwrap();
        let config_path = bracketed.join("config");
        fs::write(
            &config_path,
            "Include extra.conf\nHost bastion\n HostName 10.9.0.1\n User defaultuser\n Port 22\n IdentityFile /keys/%r-%p.key\n",
        )
        .unwrap();

        let entries = parse(&config_path).unwrap();
        let jump = entries
            .iter()
            .find(|e| e.alias == "deploy@bastion:2222")
            .expect("jump entry should be synthesized");
        assert_eq!(jump.username, "deploy");
        assert_eq!(jump.port, 2222);
        assert_eq!(jump.identity_files, vec!["/keys/deploy-2222.key"]);
    }
}
