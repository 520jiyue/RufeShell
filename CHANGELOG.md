# Changelog / 更新日志

## v1.3.7

### Features
- **Multi-hop `ProxyJump` & in-band per-hop authentication** (PR #5): Supports configuring up to 8-hop `ProxyJump` routes with per-hop host key verification (`HostKeyAlias`), password / private key passphrase / multi-round `keyboard-interactive` authentication, reusing the authenticated route for terminal, SFTP, telemetry, and port forwarding.
- **Upstream proxies & target-scoped SSH Agent forwarding** (PR #5): Supports HTTP CONNECT / SOCKS5 first-hop proxies with isolated credential storage and remote DNS resolution, plus opt-in, target-bound SSH Agent forwarding that automatically revokes on config edit or disconnect.
- **Safe OpenSSH config import** (PR #5): Preview and selectively import `~/.ssh/config` or custom SSH config files with isolated `Include` scopes, zero external command execution, literal `Host` aliases (including `:` / `/`), and per-entry blocking for unsupported/invalid directives.
- **Multi-terminal command & live input broadcast** (PR #5): Broadcast quick commands or live terminal input to selected SSH sessions with per-session ordered queues, delivery receipts, and automatic stop on password prompt or disconnect.
- **Unified typography & cross-platform font stacks** (PR #5): Standardized `--font-size-*` scale and cross-platform font fallback stacks.

### Fixes, Security & Release Notes
- **SFTP transfer & SSH session hardening** (PR #4): Fixed queued cancel/retry and out-of-order progress events, protected transfer targets with rollback on replacement failure, preserved SSH initial output banner, fixed reconnect/close races and host key save atomicity, added native keyring backends on macOS (`apple-native`) and Linux (`sync-secret-service` + `crypto-rust`), structured `AppError` codes with localized messages, and tightened Windows UAC bridge named-pipe DACL + peer PID/image verification.
- **Connection persistence & import/export hardening** (PR #5): Atomic credential + `workbench.json` + `connections.json` writes with rollback, validation for proxy / `HostKeyAlias` / jump loops, dependent-jump delete warnings, dangling-reference export errors, debounced state flushing before backend edits, and reconnect-failure badge reset.
- **Post-review fixes**:
  - Cleared stale `proxy:{id}` credentials when changing proxy `kind`, `host`, `port`, or `username` without supplying a new proxy password.
  - Rejected unsafe remote filenames (`/`, `\`, `\0`, `..`, non-normal path components) during recursive SFTP directory downloads.
  - Restored `checkPrompt = false` for explicit quick-command/snippet/history sends so they remain recorded in command history.
  - Reset SSH config import submit button and error styling when re-previewing after an import.
  - Parsed `ProxyJump` entries with spaces after commas, treated `HostKeyAlias none` as unset, and blocked invalid `HostKeyAlias` values during preview.
- **Automated release notes from `CHANGELOG.md`**: GitHub Releases and in-app updater `latest.json` now automatically include the current version's bilingual changelog alongside download/install notes.

### 中文说明
- **多跳 `ProxyJump` 跳板机与带内逐跳认证**（PR #5）：支持最多 8 跳 `ProxyJump` 路由，逐跳带内校验主机公钥指纹（支持 `HostKeyAlias`）、密码/私钥口令与多轮 `keyboard-interactive` 认证，并复用同一链路承载终端、SFTP、资源监控与端口转发。
- **上游代理与按目标授权的 SSH Agent 转发**（PR #5）：支持 HTTP CONNECT / SOCKS5 首跳代理（凭据隔离存储、远端域名解析），新增默认关闭、按目标会话绑定授权且变更/断开即撤销的 SSH Agent 转发。
- **安全导入 OpenSSH 配置**（PR #5）：支持预览与选择性导入 `~/.ssh/config` 或自定义配置文件，严格隔离 `Include` 作用域、绝不执行外部命令、支持含 `:` / `/` 的字面 `Host` 别名，异常条目仅标记自身阻塞而不影响整体预览。
- **多终端命令与实时输入广播**（PR #5）：支持向多个已选 SSH 会话广播快捷命令或实时输入，保留每会话串行队列与投递回执，检测到密码提示或目标断开时自动中止。
- **字体栈与排版字号统一**（PR #5）：建立 `--font-size-*` 字号阶梯与跨平台字体回退栈。
- **SFTP 传输、SSH 会话与系统凭据加固**（PR #4）：修复排队取消、重试与进度乱序，保护传输目标并在替换失败时回滚；修复 SSH 首屏丢失与重连关闭竞态；补齐 macOS / Linux 原生凭据后端与结构化中英文错误码；加固 Windows UAC 命名管道 DACL 与对端进程校验。
- **连接持久化与交互加固**（PR #5）：保存/更新连接原子化写入并支持异常回滚，统一校验代理 / `HostKeyAlias` / 跳板环路，补充被引用跳板删除提示、导出悬空引用定位与重连失败状态复位。
- **合入审查附加修复**：
  - 修改代理类型、地址、端口或用户名且未重新填写代理密码时自动清除旧 `proxy:{id}` 凭据。
  - 递归下载 SFTP 目录时校验远端文件名，拦截路径穿越（`/`、`\`、`\0`、`..` 等）。
  - 恢复显式快捷命令/片段/历史指令的 `checkPrompt = false`，避免被终端末尾提示误过滤。
  - 修复 SSH 配置导入完成后重新预览时提交按钮与错误样式未复位的问题。
  - 支持逗号后带空格的 `ProxyJump` 列表，将 `HostKeyAlias none` 视作未设置并在预览阶段拦截非法别名。
- **Release 自动写入更新日志**：GitHub Release 页面与应用内更新 `latest.json` 现在会自动提取对应版本的 `CHANGELOG.md` 改动说明并附带下载与安装提示。

---

## v1.3.6

### Fixes & Reliability
- **Fixed terminal direct command history recording**:
  - Updated `writeChunkWithHistory` and `trackTerminalOutputForHistory` so `recentOutputTail` stays continuously updated on terminal output instead of freezing when `lastHistoryEntryId` is cleared or left unset after password/error checks.
  - Wired clipboard paste handlers (`Ctrl+Shift+V` and right-click paste) in `sessions.ts` through `trackTerminalInput`, preventing pasted commands from bypassing command history.
  - Improved `trackTerminalInput` to properly parse ANSI CSI/SS3/Bracketed Paste (`\x1b[200~` / `\x1b[201~`) escape sequences, Tab completion, Arrow/Ctrl+W line edits, `\r\n`/`\n` multi-line submits, alternate screen buffer exclusion (`vim`, `htop`, etc.), and active-line prompt extraction while preserving password prompt filtering.

### 中文说明
- **修复终端内直接输入/粘贴执行的命令未保存到历史指令的问题**：
  - 修复 `writeChunkWithHistory` 与 `trackTerminalOutputForHistory` 在清除或未设置 `lastHistoryEntryId` 后停止更新 `recentOutputTail` 的问题，消除密码提示判定状态卡死导致的终端命令漏记。
  - 修复终端内 `Ctrl+Shift+V` 与鼠标右键粘贴路径绕过 `trackTerminalInput` 导致命令未入库的问题。
  - 增强 `trackTerminalInput`：正确过滤 CSI/SS3 与 Bracketed Paste（`\x1b[200~` / `\x1b[201~`）控制序列，支持 Tab 补全、方向键召回/编辑、`Ctrl+W` 与 `\r\n`/`\n` 提交，自动跳过全屏备用缓冲区（如 `vim`、`htop`），并在提交时结合实时终端活动行过滤密码/口令提示。

---

## v1.3.5

### Fixes & Reliability
- **Fixed SFTP single-file upload/download/resume crash (`0xc0000409`)**: Converted `enqueue_transfer` and `resume_transfer` to `async fn` commands and switched transfer task spawning in `TransferManager` to `tauri::async_runtime::spawn`, preventing Tokio reactor panics when invoked from Tauri UI callbacks.
- **SFTP batch transfer concurrency & live throughput**:
  - Added a 4-way concurrency `Semaphore` in `TransferManager` so large folder uploads (e.g. hundreds of files) queue cleanly instead of saturating the SFTP channel.
  - Emitted immediate progress updates on the first chunk and added a 2-second rolling byte-throughput window in the frontend so small-file batches display live transfer speeds instead of `0 B/s`.
  - Debounced remote directory refreshes (`350ms`) after transfer completions to avoid redundant `read_dir` calls.

### 中文说明
- **修复单文件上传 / 下载 / 断点恢复直接闪退的问题（`0xc0000409`）**：将 `enqueue_transfer`、`resume_transfer` 改为 `async fn` 命令并统一通过 `tauri::async_runtime::spawn` 调度传输任务，彻底消除非 Tokio 主线程触发 `tokio::spawn` 导致的崩溃。
- **修复多文件批量上传长期显示 `0 B/s` 与通道拥堵**：为传输队列加入最多 4 并发的 `Semaphore` 限流；首块读写即上报速率，前端增加 2 秒滑动吞吐统计与渲染合帧；并对传输完成后的目录刷新增加 `350ms` 去抖。

---

## v1.3.4

### Features & Performance
- **WSL Host Ops & Docker Management**: Enabled Host Telemetry, Processes, Systemd, Listening Ports, and Docker/Compose management inside local `WSL` tabs with a live **WSL Distro** selector; default WSL shell now opens in Linux home (`~`).
- **Listening Ports Inspector (Windows / WSL / SSH)**: Added a **Listening Ports** ops tab (`netstat`/`tasklist` on Windows PowerShell/CMD; `ss`/`netstat` on Linux/WSL) with one-click process termination.
- **Docker Images, Compose & Interactive Container Shell**: Added `Containers / Images / Compose` sub-views, one-click `docker exec -it` container shell tabs, container removal (`rm` / `rm -f`), image cleanup (`docker rmi`), and Compose project controls (`start` / `restart` / `stop` / `down` / `logs`).
- **Enhanced Ops Log Viewer**: Added manual refresh, 2-second auto-refresh, live keyword filtering/highlighting, and `.log` export for Docker, Compose, and Systemd logs.
- **Terminal Rendering & IPC Performance**: Added `@xterm/addon-webgl` GPU rendering, `minimumContrastRatio: 4.5`, complete 16-color palettes across all 7 themes, backend/frontend output batching, SSH initial PTY resize sync (`syncTerminalSize`), conditional background metrics polling, and removal of expensive CSS blur/grid transitions.

### 中文说明
- **WSL 本地运维与 Docker 支持**：在本地 `WSL` 会话开放主机遥测、进程管理、Systemd、端口占用与 Docker 全套管理，并支持右上角切换 WSL 发行版；默认开启 WSL 时直接进入 Linux 主目录（`~`）。
- **端口占用排查**：PowerShell / CMD、WSL 与 SSH 会话均支持「端口占用」视图与一键结束占用进程。
- **Docker 增强**：新增 **容器 / 镜像 / Compose 项目** 三视图、运行中容器一键进交互终端（`docker exec -it`）、删除/强制删除容器、镜像删除与 Compose 启停日志。
- **运维日志弹窗增强**：支持 2 秒自动刷新、关键词过滤高亮与导出 `.log`。
- **性能与终端显示优化**：接入 `@xterm/addon-webgl` GPU 渲染、前后端输出微批处理、最小对比度自适应、16 色调色板完善、SSH 首次连接 PTY 尺寸同步及去抖/降耗优化。

---

## v1.3.3

- Added optional encrypted SSH private key passphrase (`私钥口令`) input, Credential Manager storage, and connect-time prompting.
- Fixed SFTP upload failures (`fsync@openssh.com` unsupported handling, status race condition, home directory resolution, mixed file+folder drag-and-drop, channel invalidation, and resume open flags).
- Configured macOS ad-hoc signing (`signingIdentity: "-"`) and CI `codesign --verify` checks for Apple Silicon and Intel builds.

---

## v1.3.2

- Renamed application binary to `RufeShell`, added standard/administrator relaunch switching, collapsible README documentation, and real workbench screenshots.
