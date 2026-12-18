# Changelog / 更新日志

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
