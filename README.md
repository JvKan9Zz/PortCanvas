<div align="center">

<img src="assets/brand/portcanvas-readme.png" width="92" height="92" alt="PortCanvas Logo">

<h1>PortCanvas</h1>

<p><strong>轻量、低延迟的液态玻璃原生远程设备与 AI 工作台</strong></p>

<p>
  纯 Rust + Slint 原生桌面应用 · 集成 SSH 设备管理、远程桌面、双栏 SFTP、持久多终端、设备性能监控、原生 AI 工作台与可扩展插件系统<br>
  无 Electron / WebView 拖累，开箱即用，零外部运行时依赖
</p>

<p>
  <a href="https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.9.1"><img src="https://img.shields.io/badge/Windows-v0.9.1-2563eb?style=flat-square" alt="Windows v0.9.1"></a>
  <a href="https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.9.1"><img src="https://img.shields.io/badge/macOS_13+-v0.9.1_Apple_Silicon-0f172a?style=flat-square" alt="macOS v0.9.1 Apple Silicon"></a>
  <img src="https://img.shields.io/badge/Built_with-Rust_%2B_Slint-ea580c?style=flat-square" alt="Rust + Slint">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-16a34a?style=flat-square" alt="MIT License"></a>
</p>

<p>
  <strong>简体中文</strong> · <a href="README.en.md">English</a>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_x64-setup.exe"><strong>下载 Windows v0.9.1</strong></a>
  · <a href="https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_arm64.dmg">macOS v0.9.1 DMG (Apple Silicon)</a>
  · <a href="docs/usage.md">使用说明</a>
  · <a href="docs/plugin-development.md">插件开发规范</a>
  · <a href="https://github.com/JvKan9Zz/PortCanvas/releases">更新日志</a>
</p>

<br>

<img src="assets/preview/workbench-light.png" width="100%" alt="PortCanvas v0.9.1 无边框液态玻璃工作台">

</div>

---

## 设计理念与亮点

- **全链路原生架构**：基于 Rust、Slint（FemtoVG）、原生 VT 终端、原生 RFB 远程桌面与系统级媒体解码构建，彻底告别浏览器壳与高内存占用，安装后无需 Node.js、Rust 或 Python 环境。
- **全新双机协同原生 AI Agent 工作台（「助手」页，v0.9.1 重大升级）**：内置多厂家 API 渠道管理（DeepSeek、OpenAI、Anthropic Claude、Google Gemini、阿里云百炼 DashScope 及自定义 OpenAI 兼容接口），支持运行态自感知、本机 Shell（跨平台进程树强杀）与跨目录文件读写/Diff/一键撤销、原生多目录 Skills 与 `AGENTS.md` 渐进式加载（设置独立「技能」分页可视化管理）、`+` 扩展菜单（文件/文件夹目录树引用挂载与 7 条内置 `/` 斜杠命令 + 自定义 `.md` 模板）、四档权限（`只读分析` / `逐项审批` / `智能审批` / `⚠️完全放行` 风险确认）与可选「AI 守卫」复核、可选独立 Windows 内核沙箱组件（`PortCanvasSandbox.exe`，默认关闭、主程序零敏感 API 污染）、代理兼容联网方案与长任务断流持续退避重连，同时与远端设备 SFTP、独立后台 `AI 终端`、桌面/相机观察和插件动作无缝联动。
- **无边框液态玻璃引擎与软件渲染自动降级**：Windows 端保留 `v0.9.0` FemtoVG Z 序就地 GPU 液态玻璃引擎、三光路分析式 5 级默认阴影（`L0–L4`）与 D3D11 硬件视频解码加速；**`v0.9.1` 新增 OpenGL 不可用自动降级软件渲染**，在缺少 OpenGL 2.0+ 驱动的老旧显卡/远程桌面环境下零弹窗自动切换软件渲染（关闭液态玻璃）确保软件始终稳定启动；同时落地灵动岛式胶囊光学对齐、全应用自绘悬浮细胶囊滚动条（`SlimScrollbar`）、全局 `:focus-visible` 消除鼠标点击蓝框与跨平台 macOS Apple Silicon 原生 `NSGlassEffectView` 同步升级。
- **独立设备性能监控**：常驻「性能」页，实时展示 60 秒 CPU/内存趋势、分核负载与主频、板端各挂载点存储空间、多网卡收发速率与 RTT、多热区温度及系统概览。
- **百宝工具箱与声明式原生插件引擎**：基于纯 Rust + Slint `declarative-v1` 通用声明式界面与 `pc-worker-v1` 本地工作进程协议构建，全新类型的工具插件无需更新主程序即可通过 HTTPS + Minisign 签名目录独立上架，也可在「上传插件」二级菜单中离线导入 `.pcplugin` 或导出离线开发规范文档；Windows 默认落盘至安装目录 `plugins/`，macOS 存放于应用数据目录 `plugins/`。
- **一处连接，处处协同**：左侧导航浮岛配合右侧可拖拽共享终端抽屉，在查看远程桌面、传输文件、排查性能、使用 AI 工作台或运行工具插件时，随时拉出同一组持久化 `tmux` 终端，不打断当前工作流。

---

## 核心功能

| 模块 | 能力一览 |
| --- | --- |
| **设备连接** | 局域网 SSH 自动发现、密码 / 私钥认证、主机指纹核对、本机加密保存凭据、分阶段连接进度与随时取消；支持 `.portcanvas` 配置包导入导出与导入前自动备份 |
| **远程桌面** | 原生 X11 / RFB 连接，提供流畅 / 清晰 / 省资源三档画质、适配窗口与 `1:1` 缩放、只读模式、双向剪贴板，以及保留工具栏的窗口内无缝展开 |
| **文件管理** | 可调双栏 SFTP，支持多选与拖拽传输、递归目录上传/下载、覆盖确认、限速、随时取消、远端删除，以及单文件完整路径一键复制 |
| **终端与日志** | 多标签可滚动终端（5000 行历史回滚、自定义标签改名/备注、紧凑居中不可误关的 `AI 终端`、60fps 斜向扫光骨架屏）、按本机指纹完全隔离的持久 `tmux` 会话（支持 `window-size latest` 防僵尸窄窗拉伸）、板端跨设备运行互斥拦截、一键启动程序与独立 `Ctrl+C` 一键停止按键、中文输入法与命令草稿/历史/补全，以及按剩余工作区宽度自适应折叠/保持双栏的布局；本机运行日志支持用户/AI 来源分类（默认仅显示用户日志）、项目/日期筛选、详情面板调节与自动上限清理 |
| **设备性能** | 2 秒实时采样（离页、隐藏与断连自动停止），涵盖 4 格 KPI、60 秒双曲线趋势、分核 CPU 与频率、板端磁盘空间、多网卡吞吐与往返延迟、板端多路温度及系统信息 |
| **AI 助手** | 原生多渠道流式对话、多选模型筛选、历史会话切模型二次确认、原厂四档推理强度与自动标题优化、联网检索、悬浮穿透滚动输入区、按耗时变粗且悬停波浪展开的历史消息回溯刻度条（支持键盘跳转）、附件与消息队列、会话置顶/重命名与快捷菜单、一键打开工作区、本机与远端文件编辑/Diff/原设备身份校验一键撤销、按需设备连接、独立后台 `AI 终端`（智能/全部确认强制弹窗、多机隔离与运行互斥状态感知及无打扰直接汇报、运行中一键停止）、远端桌面/相机画面观察及通用插件动作调用 |
| **插件系统** | 纯原生声明式插件引擎，支持在线签名目录多插件并发下载与清晰失败重试提示、上传插件二级菜单（本地导入 + 离线开发文档下载）、后台常驻任务与权限确认；官方提供 **赛台监控 (`v0.8.1`)**、**视觉实验台 (`v0.2.0`)**、**视频采集 (`v0.3.0`)** 与 **128线程下载器 (`v0.1.0`)** |
| **个性与外观** | 中英文实时切换、浅色 / 深色 / 跟随系统、多套主题强调色、纯色 / 图片裁剪 / 视频背景与音量调节，以及实时预览与全界面联动的液态玻璃材质参数 |

---

## 官方插件生态

在工作台左侧进入 **插件 → 可下载** 即可直接在线拉取经 Minisign 签名校验的官方插件，也可点击 **上传插件** 离线导入 `.pcplugin` 包或下载离线插件开发规范文档：

| 插件 | 版本 | 平台 | 能力说明 |
| --- | --- | --- | --- |
| **赛台监控** (`arena-monitor`) | `v0.8.1` | 跨平台 | 3.8m 轮式格斗赛台坐标系底图、实时机器人定位遥测（坐标、航向、置信度、延迟，详见 [定位协议](docs/pose-protocol.md)）与支持窗口全屏的远端摄像头实时预览 |
| **视觉实验台** (`vision-studio`) | `v0.2.0` | 跨平台 | 支持 7 种 OpenCV 实时算法实验与参数热更新，以及 **板端摄像头代码伴随监视**（自动检测占用 `/dev/video*` 的进程、X11 窗口与 `/dev/shm/portcanvas_cam.jpg` 共享帧） |
| **视频采集** (`video-capture`) | `v0.3.0` | Windows x64 | 本机 USB / HDMI 采集卡与摄像头零延迟原生直采（MediaFoundation），完整支持多像素格式采集与筛选（`NV12`/`YUY2`/`RGB24`/`I420`/`P010`/`MJPEG` 等）、内置开启采集自动色彩校对对齐（HDMI YCbCr→RGB 反演、色阶扩展、通道互换、手动微调与按设备记忆）、远程桌面同款窗口内液态玻璃全屏、适配/填充/`1:1`、0°/90°/180°/270° 旋转、镜像翻转与 PNG 截图 |
| **128线程下载器** (`fast-downloader`) | `v0.1.0` | Windows x64 · macOS Universal | 后台多任务并发下载与断点续传，支持 8/32/64/128 线程调节（默认 128 线程，不支持 Range 时自动回退单线程）、系统代理继承与默认保存目录设置；**安装启用后自动接管软件内置 32 线程下载器，卸载或停用自动恢复** |

---

## 界面预览

<table>
  <tr>
    <td width="50%">
      <img src="assets/preview/monitor-light.jpg" alt="独立设备性能监控页">
      <p align="center"><sub>独立「设备性能」监控页（趋势、分核、存储、网络与系统概览）</sub></p>
    </td>
    <td width="50%">
      <img src="assets/preview/plugins-light.png" alt="插件管理与可下载市场">
      <p align="center"><sub>签名可下载插件区（赛台监控与视觉实验台）</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="assets/preview/vision-studio.jpg" alt="视觉实验台 OpenCV 实时算法与遥测">
      <p align="center"><sub>「视觉实验台」插件：OpenCV 实时调参与板端摄像头伴随监视</sub></p>
    </td>
    <td width="50%">
      <img src="assets/preview/desktop-terminal.png" alt="远程桌面与共享持久终端">
      <p align="center"><sub>远程桌面与右侧可调宽共享持久终端</sub></p>
    </td>
  </tr>
</table>

---

## 下载与安装

| 平台 | 最新版本 | 安装包 | 说明 |
| --- | --- | --- | --- |
| **Windows x64** | **v0.9.1** | [**PortCanvas_0.9.1_x64-setup.exe**](https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_x64-setup.exe) | 稳定通道，内置签名自动更新；全新升级双机协同本机 AI Agent（Skills、`/` 斜杠命令、四档权限、AI 守卫、长任务断流重连与可选独立内核沙箱组件）、OpenGL 不可用自动降级软件渲染、远端 SFTP 删除删后 `lstat` 复核、日志页多行命令防溢出与全应用悬浮细胶囊滚动条；新装资料保存在安装目录 `data/`，插件位于 `plugins/`，静默运行日志位于 `debuglogs/`（上限 10 MiB），原地升级沿用既有资料 |
| **macOS 13.0+ (Apple Silicon)** | **v0.9.1** | [**PortCanvas_0.9.1_arm64.dmg**](https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_arm64.dmg) | 仅支持 Apple Silicon (`arm64`)，同步 v0.9.1 全量新功能与修复并保留系统原生 `NSGlassEffectView` / `NSVisualEffectView` 材质与通顶侧栏设计（ad-hoc 签名，校验码见 GitHub Release）；Intel Mac 用户继续安全保留在 [v0.8.6 Universal](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.6)，详见 [Mac 安装说明](docs/macos.md) |

<details>
<summary><strong>资料迁移、软件内更新与历史版本说明</strong></summary>

- **配置迁移与备份**：在「设备」页点击「导入数据」，可预览并导入 `.portcanvas` 配置包或旧版资料，导入前自动创建备份。本机加密凭据（含 SSH 与 AI 渠道 API 密钥）采用 Windows DPAPI / macOS Keychain 保护，导出配置包时不会携带密码、私钥和 API 密钥。
- **自动更新与问题反馈**：Windows 与 macOS 正式版均支持在「设置 → 关于」检查并完成经 Minisign 签名校验的稳定通道更新，也可点击「反馈问题」导出最新运行日志协助排查；正式版插件目录仅允许 HTTPS 与 Minisign 签名校验。
- **远端 Linux 依赖**：板端按需复用已有的 SSH、Python 3、`tmux`、SFTP、`x11vnc`、FFmpeg / OpenCV；缺失组件可由电脑下载并通过 SSH 放入用户隔离缓存（当前自动准备面向 Ubuntu 20.04 ARM64 控制器），不替换系统 SDK 或已有程序。
- **历史归档**：[v0.9.0](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.9.0) · [v0.8.6](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.6) · [v0.8.5](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.5) · [v0.8.4](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.4) · [v0.8.3](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.3) · [v0.8.2](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.2) · [v0.8.1](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.1) · [v0.8.0](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.0) · [v0.7.4](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.4) · [v0.7.3](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.3) · [v0.7.2](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.2) · [v0.7.1](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.1) · [v0.7.0](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.0) · [v0.6.4](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.6.4) · [v0.6.3](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.6.3) · [全部 Releases](https://github.com/JvKan9Zz/PortCanvas/releases)

</details>

---

## 源码构建与项目结构

需要 Rust 1.90+、Git Bash 与 Visual Studio C++ Build Tools（Windows）或 Xcode（macOS）：

```bash
# Windows x64 静态 CRT 发布构建
cd app && bash tools/build-native.sh
```

| 路径 | 说明 |
| --- | --- |
| [app/](app/README.md) | Rust / Slint 原生工程（`core` 共享服务 + `native-probe` 工作台）、测试与打包脚本 |
| [plugins/](plugins) | 官方插件源码（`arena-monitor`、`vision-studio`、`video-capture`、`fast-downloader`）、最小模板 `_template` 与签名目录清单 `catalog.json` |
| [assets/](assets) | 品牌图标与界面预览图 |
| [docs/usage.md](docs/usage.md) | 完整功能与日常使用指南 |
| [docs/plugin-development.md](docs/plugin-development.md) | 声明式原生插件开发规范文档（`declarative-v1` & `pc-worker-v1`） |
| [docs/macos.md](docs/macos.md) | macOS Apple Silicon 构建与安装指南 |
| [docs/pose-protocol.md](docs/pose-protocol.md) | 赛台外部定位输入协议 |
| [docs/security.md](docs/security.md) | 认证、凭据加密、签名更新与数据边界说明 |

---

## 开源许可

本项目代码采用 [MIT License](LICENSE) 开源。第三方依赖、字体与 Slint 遵循各自协议条款，详见 [第三方组件声明](app/native-probe/THIRD-PARTY-NOTICES.md)。
