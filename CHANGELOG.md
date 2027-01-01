# Changelog / 更新日志

## v1.3.9

### 中文说明

- **文件占用检测** — 在 Windows 上拖入文件或文件夹即可查看占用进程，无需先打开终端。WSL 和 SSH 会话可在运维面板中按路径查询。结束进程前会再次核对占用关系，切换主机或发行版后旧结果自动失效。
- **窗口记忆** — 设置中新增「记住窗口大小和位置」，默认开启。修复了 Windows 下最大化退出后，重启再点还原时丢失原窗口尺寸和位置的问题。
- **启动与滚动** — 首次打开会话时再加载终端组件，合并连续输出，减少连接卡片的重复渲染。大目录、双栏对比和进程列表只渲染可见区域附近的内容。
- **文件浏览** — 在 SFTP 侧栏按 `Ctrl + F` 本地筛选、`Ctrl + L` 编辑路径、`Alt + ↑` 返回上级目录。切回同一目录时可复用 5 秒内的列表，按 `F5` 立即刷新。
- **终端交互** — 快捷命令草稿按会话保留，从历史记录返回时可恢复原输入。修复中文宽字符后的搜索选区偏移，避免输入法选词时误发命令。
- **文件操作修复** — 远程编辑保留原有 CRLF 换行，修改普通权限时保留特殊权限位。并发传输的冲突提示依次显示，双栏对比能识别大小相同但修改时间不同的文件。

### English

- **File lock inspector** — Drop a file or folder into the Windows inspector to see which processes are using it. In WSL and SSH sessions, enter a path in the operations panel. RufeShell checks ownership again before stopping a process and discards results when you switch hosts or distributions.
- **Window memory** — Settings now includes “Remember window size and position”, enabled by default. On Windows, reopening a maximized window and clicking Restore returns it to its previous size and position.
- **Startup and scrolling** — Terminal components load on the first session. Bursts of output are batched, unchanged connection cards are reused, and long file, comparison, and process lists render only rows near the viewport.
- **File browsing** — In the SFTP sidebar, use `Ctrl + F` to filter locally, `Ctrl + L` to edit the path, and `Alt + ↑` to go up one level. Returning to a directory can reuse its listing for five seconds. Press `F5` to refresh immediately.
- **Terminal input** — Quick command drafts survive session switches and history navigation. Search highlights now align after wide characters, and accepting an IME candidate no longer submits the command.
- **File operations** — Remote edits preserve CRLF line endings, permission changes retain special bits, and simultaneous transfer conflicts get separate prompts. Dual-pane comparison also detects different modification times on equal-sized files.

---

## v1.3.8

### Features
- **Window & workbench layout persistence** (PR #6): Saves and restores window position, size, and maximized state across monitors with DPI scaling adaptation and atomic writes (`window-state.json`, delayed show to avoid flash). Persists sidebar width/collapsed state and telemetry/files panel visibility and widths while keeping responsive narrow-window sizing separate from saved preferences.
- **Improved multi-terminal broadcast workflow** (PR #6): Preserves selected broadcast targets across SSH tab switches (pausing cleanly when focused on non-member/non-terminal tabs), adds configurable idle auto-stop (`1–60` minutes, default `5`, optional disable), isolates delayed errors from superseded broadcast groups, and updates the broadcast toolbar icon.
- **Unified focus rings & custom control polish** (PR #6): Adds theme-aware `2px` focus rings across light/dark themes, replaces native checkbox/radio styling, makes the sidebar resizer keyboard-focusable, fixes focus clipping in scrollable panels/dialogs, keeps custom `<select>` menus styled across rerenders, adds CJK monospace fallbacks, and refines sidebar action visibility.

### Fixes & Hardening
- **Settings preview & rollback** (PR #6): Preserves unsaved draft values when switching UI language inside Settings, and rolls back both theme and language previews on cancel/close.
- **Post-review fixes for PR #6**:
  - Stopped commands-only broadcast mode from removing the active session when typing a local password/OTP prompt.
  - Surfaced concrete failure details (e.g., queue-full errors) when live broadcast writes fail.
  - Treated blank broadcast idle timeout inputs as the default `5` minutes instead of clamping to `1`.
  - Allowed `Escape`/`Tab` to close custom `<select>` menus even when all options are disabled, and localized the empty fallback label.
  - Preserved sidebar card actions during `pointerleave` and auto-scroll while keyboard-focused.
  - Restored the files panel when toggling telemetry off on narrow windows, and stopped appending the empty jump-host option when the 8-hop limit is reached.
- **Reliability & security hardening** (post-`v1.3.7` fixes):
  - Always validated transfer destination conflicts (including `Rename` and asymmetric order) and cleaned up `.fps.part` files when cancelling paused partial transfers.
  - Guarded broadcast receipts against late IPC writes after stop/timeout, and continued forwarding live keystrokes to the source tab after auto-stop.
  - Validated transitive downstream `ProxyJump` dependents on edits, made `duplicate_connection` atomic with rollback, applied `ProxyJump` `user@host:port` overrides before expanding `%r`/`%p` in `IdentityFile`, and escaped base paths in relative `Include` globs.
  - Kept the elevated bridge child process handle alive across pipe connections and limited active SSH Agent channels to `32` concurrent channels.
  - Narrowed terminal reply filtering, localized jump-host dependent lists, and gated Windows credential round-trip tests with `#[cfg(windows)]`.

### 中文说明
- **窗口与工作台布局持久化**（PR #6）：原子化保存并恢复窗口位置、大小和最大化状态（`window-state.json`，启动时延后显示避免闪烁），支持跨屏恢复与 DPI 缩放适配；持久化侧栏宽度/折叠状态以及遥测、文件面板的显隐与宽度，窄窗自适应缩放不会覆盖手动偏好。
- **多终端广播交互增强**（PR #6）：切换 SSH 标签时保留群发目标（切至非成员或非终端标签时自动暂停），新增可配置的空闲自动停止（1–60 分钟，默认 5 分钟，可关闭），隔离上一轮群发延迟返回的写入错误，并更换多终端广播图标。
- **统一焦点环与控件体验优化**（PR #6）：引入适配深浅主题的 `2px` 焦点环、自定义复选框/单选框样式与键盘可聚焦的侧栏拖拽条，修复滚动区与弹窗内焦点裁剪；保持自定义下拉框在重绘后样式一致，补充 CJK 等宽字体回退并优化侧栏操作栏显示时机。
- **设置预览与回滚修复**（PR #6）：在设置弹窗内切换语言时保留尚未保存的草稿值，取消或关闭时同时回滚主题与语言预览。
- **PR #6 审查附加修复**：
  - 命令广播模式下在终端本地输入密码/口令时，不再误将当前会话从群发中移出。
  - 实时广播写入失败时保留具体错误原因（如队列已满），避免仅显示通用失败提示。
  - 空闲自动停止输入框留空时恢复默认 `5` 分钟，而非被当作 `0` 钳位成 `1`。
  - 自定义下拉框全部选项禁用时仍支持 `Escape`/`Tab` 关闭，并按界面语言本地化兜底文案。
  - 侧栏卡片处于键盘聚焦时，`pointerleave` 与自动滚动不再立即隐藏操作栏。
  - 窄窗下关闭遥测面板时自动复位并恢复原本开启的文件面板；跳板机达到 8 跳上限时不再往已有列表末尾追加「无可用跳板机」。
- **可靠性与安全性加固**（`v1.3.7` 后修复合入）：
  - 传输队列统一执行目标冲突校验（含 `Rename` 与异序场景），取消已暂停的分片传输时清理残留 `.fps.part` 文件。
  - 群发回执隔离停止/超时后的晚到回调，自动停止后实时按键仍继续发往当前源会话。
  - 编辑连接时校验全部下游跳板依赖，复制连接支持原子回滚；`ProxyJump` 覆写优先于 `%r`/`%p` 展开，相对路径 `Include` 正确转义通配符。
  - 保持提权桥接子进程句柄在管道连接期间存活，限制单个活动会话最多并发 `32` 个 SSH Agent 通道。
  - 收窄终端应答过滤条件，本地化跳板依赖分隔符，并为 Windows 凭据往返测试补充 `#[cfg(windows)]` 门控。

---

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
