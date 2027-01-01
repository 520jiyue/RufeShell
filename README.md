<div align="center">

<p>
  <strong>简体中文</strong> · <a href="./README.en.md">English</a>
</p>

<img src="src/assets/rufeshell-icon.png" alt="RufeShell Logo" width="84" />

<h1>RufeShell</h1>

<p>
  <strong>基于 Rust、Tauri 2 与 xterm.js 构建的现代化 SSH、SFTP 与 Windows 本地终端运维工作台。</strong>
</p>

<p>
  专注日常远程运维与本地效率：多标签 SSH 与内置提权本地终端、双栏 SFTP 同步、实时主机遥测与容器服务管理，零 Java 运行时依赖。
</p>

<p>
  <img src="https://img.shields.io/badge/Tauri-2.x-24C8D8?style=flat-square&logo=tauri&logoColor=white" alt="Tauri 2" />
  <img src="https://img.shields.io/badge/Rust-1.90%2B-DEA584?style=flat-square&logo=rust&logoColor=111111" alt="Rust" />
  <img src="https://img.shields.io/badge/TypeScript-5.7-3178C6?style=flat-square&logo=typescript&logoColor=white" alt="TypeScript" />
  <img src="https://img.shields.io/badge/xterm.js-6.0-111827?style=flat-square" alt="xterm.js" />
  <img src="https://img.shields.io/badge/Platform-Windows%2010%20%7C%2011-0078D4?style=flat-square&logo=windows&logoColor=white" alt="Windows 10/11" />
  <img src="https://img.shields.io/badge/Version-1.3.9-10B981?style=flat-square" alt="Version 1.3.9" />
  <a href="./LICENSE"><img src="https://img.shields.io/badge/License-MIT-blue?style=flat-square" alt="MIT License" /></a>
</p>

<p>
  <a href="#界面预览">界面预览</a> ·
  <a href="#安装与下载">下载安装</a> ·
  <a href="#核心特性">核心特性</a> ·
  <a href="#快捷键一览">快捷键</a> ·
  <a href="#源码构建">源码构建</a> ·
  <a href="#项目结构">项目结构</a> ·
  <a href="#安全与数据存储">安全说明</a> ·
  <a href="./CHANGELOG.md">更新日志</a>
</p>

```powershell
npm run tauri dev
```

</div>

> [!NOTE]
> RufeShell 不会在 JSON 配置文件中明文保存服务器密码，所有登录凭据统一托管至 **Windows 原生凭据管理器**（Credential Manager），并通过 `known_hosts` 校验服务器 SHA-256 指纹。

---

## 为什么选择 RufeShell？

日常管理服务器时，常常要在“终端工具”、“独立 SFTP 客户端”和“服务器监控 / Docker 管理界面”之间频繁切换，许多传统工具还依赖较重的 Java 或 Electron 运行时。RufeShell 使用 Rust + Tauri 2 将高频运维工作流整合到同一个原生轻量工作台中：

- **轻量原生**：核心链路基于 `russh`、`russh-sftp`、`tokio` 与 Windows 原生 ConPTY，启动快、内存占用低，无需 JVM。
- **内置标签页提权**：可在不重启主程序的前提下通过静默 UAC 桥接直接在工作台标签页中运行管理员终端，也支持一键整应用管理员模式。
- **运维一站到位**：交互终端、SFTP 双栏比对与断点续传、可定制遥测面板、进程 / `systemd` / Docker 管理以及可视化 SSH 端口转发开箱即用。

---

## 界面预览

### 1. SSH 交互终端 · 主机遥测 · SFTP 同屏工作台
多标签同时管理内置管理员 PowerShell 与远程 SSH 会话；左侧实时展示主机分组与标签，中左独立遥测通道实时刷新 CPU 趋势、内存、网络速率与磁盘挂载点，右侧集成 SFTP 文件浏览与快捷命令行栏。

<p align="center">
  <img src="docs/screenshots/01-workbench-terminal.png" alt="RufeShell Terminal Telemetry and SFTP Workbench" width="100%" />
</p>

### 2. 更多核心视图

| 启动命令中心与快速连接 | SFTP 双栏差异比对与批量同步 |
| :---: | :---: |
| <img src="docs/screenshots/02-welcome-center.png" alt="Welcome Command Center" width="100%" /> | <img src="docs/screenshots/03-dual-sftp-diff.png" alt="Dual-Pane SFTP Diff Sync" width="100%" /> |
| 收藏服务器快速连接、分组筛选排序，左下角一键拉起 PowerShell / CMD / WSL（支持标准与管理员权限选择）。 | 本地目录与远端目录并排对比，直观标出「本地较新 / 仅本地 / 仅远端 / 一致」，支持单文件与批量同步。 |

<p align="center">
  <strong>主机运维面板（Docker 容器 / 进程管理 / Systemd 服务 / SSH 端口转发）</strong><br/>
  <sub>实时查看容器健康状态、CPU/内存占用与端口映射，一键查看日志、重启或启停服务；可无缝切换资源历史趋势、进程管理与端口转发规则。</sub>
</p>
<p align="center">
  <img src="docs/screenshots/04-host-ops-docker.png" alt="Host Ops Docker Management" width="100%" />
</p>

---

## 安装与下载

前往 [GitHub Releases](https://github.com/520jiyue/RufeShell/releases) 下载对应平台的预编译安装包：

- **Windows（`x64` / `arm64`）**：推荐下载 **NSIS `.exe` 安装包**（约 4.6 MB，支持应用内一键自动更新），亦提供 `x64` 免安装便携版 `.zip`；具备完整的本地 ConPTY 与 UAC 提权体验。
- **macOS（`Apple Silicon` / `Intel`）与 Linux（`x64 .deb`）**：支持远程 SSH、SFTP、主机遥测、端口转发与主机运维等功能 *（Windows ConPTY 本地终端与 UAC 提权能力仅适用于 Windows）*。
  > **macOS 首次打开提示**：macOS 安装包使用 ad-hoc 签名且未经 Apple 公证。首次打开若提示无法验证开发者或已损坏，请在「系统设置 → 隐私与安全性」点击「仍要打开」，或在终端执行 `xattr -cr /Applications/RufeShell.app`。

---

## 核心特性

点击下方各模块标题即可展开查看详细能力说明：

<details>
<summary><strong>1. SSH 终端与内置本地 ConPTY 会话</strong> — 多标签原生 SSH、指纹校验、断线重连及 PowerShell / CMD / WSL 同栏 UAC 提权</summary>

- **原生 SSH 交互**：基于 `russh` 实现多标签 SSH 会话，支持密码、OpenSSH 私钥及加密私钥口令（Passphrase，支持可选保存至凭据库或连接时输入）、终端尺寸同步与连接保活。
- **主机指纹校验**：首次连接展示服务器公钥 SHA-256 指纹（可选“仅本次接受”或“保存信任”），密钥变化时自动告警拦截。
- **断线自动重连**：网络波动断开时保留终端历史输出，支持按超时和次数配置自动重连，并提供一键手动重连。
- **窗口记忆**：默认在启动时恢复上次的窗口大小、位置和最大化状态。按 `Ctrl + ,` 打开设置，取消勾选「记住窗口大小和位置」并保存，下次启动将使用默认窗口布局。
- **本地终端统一管理**：基于 Windows 原生 ConPTY 在标签页内运行 **PowerShell**（自动识别 `pwsh.exe` / `powershell.exe`）、**CMD** 与 **WSL**（默认直接打开 Linux 主目录 `~`，支持多 WSL 发行版切换），与 SSH 会话同栏管理。
- **GPU 渲染与高对比度体验**：内置 `@xterm/addon-webgl` GPU 终端渲染、前后端输出微批处理合帧、自动最小对比度（`minimumContrastRatio`）与终端尺寸精确同步，大幅降低高吞吐日志与滚屏占用。
- **灵活的权限与 UAC 控制**：
  - **内置标签页管理员模式**：通过隐藏的 Windows 命名管道 UAC 桥接（`--pty-bridge`）直接在内置标签页中启动管理员权限的 PowerShell / CMD / WSL，无需弹出外部原生黑框；支持「每次询问 / 标准权限 / 管理员」，侧边栏快捷切换、启动弹窗与设置项保持同步。
  - **整应用管理员重启**：支持从标题栏一键以管理员身份重启整个 RufeShell 工作台，重启后所有内置本地终端默认继承管理员权限。

</details>

<details>
<summary><strong>2. 命令效率与桌面交互体验</strong> — 历史回溯、常用命令模板、单实例托盘与签名自动更新</summary>

- **历史指令记录**：记录命令、时间、所属服务器及执行状态；支持方向键回溯、搜索、去重、清空，自动过滤含密码、Token 等敏感信息的指令。
- **常用命令收藏**：支持命令分组、模板变量填充（如 `{domain}`、`{service}`）及 `Alt + 1` ~ `Alt + 9` 快捷键触发。
- **终端体验增强**：支持输出搜索（`Ctrl + F`）、清屏（`Ctrl + Shift + L`）、字体与字号调整、选中自动复制、右键粘贴以及输出日志导出。
- **连接管理增强**：支持连接编辑、复制、分组、标签、收藏置顶与多种排序方式，支持配置 JSON 导入 / 导出（不含密码）。
- **单实例锁定与系统托盘**：阻止重复启动多个主窗口，再次打开时自动唤醒并前置已有窗口（支持从托盘恢复）；关闭窗口动作支持「每次询问 / 最小化到托盘 / 直接退出」并可在设置中指定。
- **应用内自动更新**：接入 Tauri 官方 `updater` 插件，基于签名校验（Ed25519）从 GitHub Releases 检查 `latest.json`，支持更新说明查看、下载进度条展示及一键安装重启。

</details>

<details>
<summary><strong>3. SFTP 文件管理与双栏同步</strong> — 双栏差异比对、在线文本编辑、拖拽上传与断点续传</summary>

- **完整右键操作**：新建文件 / 目录、重命名、删除二次确认、复制路径、权限查看与 `chmod` 修改。
- **安全在线文本编辑**：支持 1 MB 以内 UTF-8 文本快速编辑，自动拦截二进制文件，保存前可自动创建 `.bak` 远端备份。
- **传输任务队列**：内置 4 并发队列限流与 2 秒滑动吞吐计算，实时准确显示传输速度、进度、预计剩余时间与错误信息；支持暂停、恢复、取消、失败重试、大文件断点续传、同名冲突策略及 SHA-256 校验。
- **目录传输与拖拽上传**：连接后默认定位到远端用户主目录，支持整个目录递归上传 / 下载，支持从本地直接拖入单个或多个文件与文件夹混合上传。
- **本地与远程双栏对照**：支持双栏浏览、快捷路径跳转、差异比对与按需批量同步。

</details>

<details>
<summary><strong>4. 主机遥测与轻量运维面板</strong> — 实时监控图表、端口占用排查、进程 / Systemd / Docker（含 WSL）与端口转发</summary>

- **可定制主机遥测（SSH 与 WSL 通用）**：独立监控通道实时读取 CPU 趋势、内存、交换分区、网络速率、磁盘、进程与挂载点；支持采样周期、模块显隐、分组折叠与负载警告阈值自定义，后台标签或隐藏窗口时自动暂停轮询降耗。
- **资源历史图表与告警**：提供更长时间跨度的趋势图表与峰值记录，支持配置资源阈值告警规则及冷却时间。
- **端口占用与进程管理（Windows / WSL / SSH 通用）**：在 PowerShell / CMD / WSL 与 SSH 会话中快速查看监听端口（TCP/UDP、地址、PID 与进程名），支持按端口或进程筛选并一键结束占用进程；Linux / WSL 下同步支持进程排序与 `systemd` 服务管理。
- **Docker 全家桶（SSH 与 WSL 通用）**：支持在右上角切换 **WSL 发行版**，覆盖 **容器 / 镜像 / Compose 项目** 三视图：
  - 容器：查看状态、CPU / 内存占用与端口映射，支持启动、停止、重启、删除/强制删除，并可 **一键打开容器交互终端**（`docker exec -it` 独立标签页）；
  - 镜像与 Compose：支持镜像检索清理（`docker rmi`）以及 Compose 项目日志查看与 `start / restart / stop / down` 控制。
- **增强日志弹窗**：容器日志、Compose 日志与 Systemd 日志均支持手动刷新、**2 秒自动刷新**、**关键词筛选高亮**（仅看匹配行）与导出 `.log`。
- **SSH 端口转发**：可视化配置与启停本地转发（`-L`）、远程转发（`-R`）和动态 SOCKS5（`-D`）端口转发规则。

</details>

<details>
<summary><strong>5. 主题与双语切换</strong> — 7 套深浅色联动 16 色主题与简中 / 英文实时切换</summary>

- **7 套深浅色联动主题**（应用界面与终端实时同步）：
  - 深色：`Obsidian Emerald`（默认）、`Tokyo Night`、`Dracula`、`GitHub Dark`
  - 浅色：`Morning Mist`、`Solarized Light`、`Catppuccin Latte`
- **双语切换**：内置**简体中文（`zh-CN`）**与 **English（`en`）**，支持在设置中实时预览并同步更新托盘菜单语言。

</details>

---

## 快捷键一览

> 在应用内可随时按 `F1` 或 `Ctrl + /` 查看完整快捷键说明。

<details>
<summary><strong>展开查看完整快捷键对照表（工作台 / 会话标签 / 终端与面板 / 命令工具）</strong></summary>

| 分类 | 快捷键 | 功能说明 |
| --- | --- | --- |
| **工作台** | `Ctrl + N` | 新建连接 |
| | `Ctrl + B` | 展开 / 收起左侧连接栏 |
| | `Ctrl + ,` | 打开工作台与终端设置 |
| | `F1` / `Ctrl + /` | 打开快捷键说明 |
| **会话标签** | `Ctrl + W` | 关闭当前会话 |
| | `Ctrl + Tab` / `Ctrl + Shift + Tab` | 切换下一个 / 上一个标签 |
| | `Ctrl + 1` ~ `9` | 快速跳转到对应序号标签 |
| **终端与面板** | `Ctrl + F` | 搜索终端输出内容 |
| | `Ctrl + Shift + L` | 清屏 |
| | `Ctrl + Shift + C` / `V` | 复制 / 粘贴 |
| | `Ctrl + =` / `-` | 放大 / 缩小终端字号 |
| | `Ctrl + E` | 显示 / 隐藏右侧 SFTP 文件面板 |
| | `Ctrl + M` | 显示 / 隐藏主机遥测面板 |
| **文件与运维** | `Ctrl + F` / `F5` | 聚焦当前列表的筛选框 / 刷新当前列表 |
| | `Ctrl + L` / `Alt + ↑` | 在 SFTP 侧栏定位路径栏 / 返回上级目录 |
| **命令工具** | `Ctrl + H` | 打开历史指令记录 |
| | `Ctrl + K` | 打开常用命令收藏 |
| | `Alt + 1` ~ `9` | 在已连接的终端获得焦点时执行绑定的常用命令，长按只触发一次 |
| | `↑` / `↓` | 终端内快速回溯历史指令 |

</details>

---

## 源码构建

> 仅在本地自行编译或二次开发时需要配置，普通用户建议直接前往 Releases 下载安装包。

<details>
<summary><strong>展开查看环境要求、启动打包命令与测试检查</strong></summary>

### 环境要求
- **操作系统**：Windows 10 / 11（64 位）
- **运行依赖**：[Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/)
- **构建环境**：
  - [Node.js](https://nodejs.org/) 22+
  - [Rust](https://www.rust-lang.org/) 1.90+
  - Visual Studio 2022 Build Tools（MSVC x64 + Windows 10/11 SDK）

### 启动与打包

```powershell
# 安装前端依赖
npm install

# 启动开发模式（Tauri + Vite 热更新）
npm run tauri dev

# 仅构建前端资源
npm run build

# 打包发行版安装包
# 注意：已开启 createUpdaterArtifacts，本地打包需先设置环境变量 TAURI_SIGNING_PRIVATE_KEY
npm run tauri build
```

> 若使用便携工具链脚本环境，也可运行 `.\scripts\dev-env.ps1 dev`、`.\scripts\dev-env.ps1 check` 或 `.\scripts\dev-env.ps1 build`。

### 测试与静态检查

```powershell
# 前端类型检查与构建
npm run build

# 界面回归测试与模拟数据性能测试
npm run test:ui
npm run test:perf

# Rust 单元测试与集成测试
cargo test --manifest-path src-tauri/Cargo.toml

# Rust Clippy 检查
cargo clippy --manifest-path src-tauri/Cargo.toml --all-targets -- -D warnings
```

</details>

---

## 项目结构

项目采用 **TypeScript + Vite**（`src/`）与 **Rust + Tauri 2**（`src-tauri/`）前后端分离架构：

<details>
<summary><strong>展开查看完整项目目录结构</strong></summary>

```text
RufeShell/
├── index.html                  # 应用入口 HTML
├── package.json                # 前端依赖与脚本
├── vite.config.ts              # Vite 构建配置
├── scripts/                    # Windows 便携工具链辅助脚本
├── src/                        # TypeScript 前端源码
│   ├── main.ts                 # 应用启动、窗口控制、关闭与提权交互
│   ├── api.ts                  # Tauri IPC 调用与系统文件对话框
│   ├── state.ts                # 工作台配置与会话状态管理
│   ├── themes.ts               # 深浅色主题与终端字体预设
│   ├── i18n/                   # 简体中文 / 英文双语引擎与词条
│   ├── styles/                 # 样式变量、布局、会话与弹窗样式
│   ├── utils/                  # 敏感命令过滤与通用工具
│   └── ui/                     # 连接管理、终端工具、SFTP、遥测、运维与更新弹窗
└── src-tauri/                  # Rust / Tauri 2 后端源码
    ├── Cargo.toml
    ├── tauri.conf.json
    ├── capabilities/           # Tauri 2 权限配置
    ├── tests/                  # SSH / SFTP 与凭据集成测试
    └── src/
        ├── main.rs             # 程序入口与 --pty-bridge 提权桥接分发
        ├── lib.rs              # Tauri 命令注册、托盘、DWM 边框与生命周期管理
        ├── single_instance.rs  # Windows 单实例互斥锁与已有窗口唤醒
        ├── domain.rs           # 核心领域模型、设置与校验规则
        ├── store.rs            # 配置持久化（原子替换 + 备份）
        ├── credentials.rs      # Windows 凭据库封装
        ├── host_keys.rs        # known_hosts 指纹管理
        ├── sessions.rs         # SSH 会话、终端流、SFTP 与遥测采集
        ├── local_pty.rs        # Windows ConPTY 本地终端与隐藏 UAC 管道桥接
        ├── transfers.rs        # 分块传输、断点续传与 SHA-256 校验
        ├── forwarding.rs       # 本地 / 远程 / 动态 SSH 端口转发
        └── ops.rs              # 远端进程、Systemd 与 Docker 运维执行
```

</details>

---

## 安全与数据存储

- **数据目录**：配置文件与主机指纹默认存放在 `%LOCALAPPDATA%\RufeShell`（支持从旧目录 `%LOCALAPPDATA%\FinalPowerShell` 自动迁移，也可通过环境变量 `RUFESHELL_DATA_DIR` 自定义）。
- **凭据隔离**：连接配置不存明文密码，所有密码均通过 Windows Credential Manager 安全存储。
- **安全写入**：配置写入前自动保留备份并采用 Windows 原子文件替换。
- **文件与更新安全**：自动阻止二进制文件进入文本编辑器，支持保存前生成 `.bak` 远端备份、传输后 SHA-256 校验，以及应用内更新的 Ed25519 签名验证。

---

## 开源协议

本项目基于 [MIT License](LICENSE) 开源。
