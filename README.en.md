<div align="center">

<img src="assets/brand/portcanvas-readme.png" width="92" height="92" alt="PortCanvas Logo">

<h1>PortCanvas</h1>

<p><strong>A fast, native Liquid Glass remote device &amp; AI workbench</strong></p>

<p>
  Built with Rust &amp; Slint — combining SSH device management, remote desktop, dual-pane SFTP,<br>
  persistent multi-tab terminals, live hardware telemetry, a native AI workspace, and a signed plugin ecosystem with zero WebView overhead.
</p>

<p>
  <a href="https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.9.1"><img src="https://img.shields.io/badge/Windows-v0.9.1-2563eb?style=flat-square" alt="Windows v0.9.1"></a>
  <a href="https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.9.1"><img src="https://img.shields.io/badge/macOS_13+-v0.9.1_Apple_Silicon-0f172a?style=flat-square" alt="macOS v0.9.1 Apple Silicon"></a>
  <img src="https://img.shields.io/badge/Built_with-Rust_%2B_Slint-ea580c?style=flat-square" alt="Rust + Slint">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-16a34a?style=flat-square" alt="MIT License"></a>
</p>

<p>
  <a href="README.md">简体中文</a> · <strong>English</strong>
  &nbsp;&nbsp;|&nbsp;&nbsp;
  <a href="https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_x64-setup.exe"><strong>Download Windows v0.9.1</strong></a>
  · <a href="https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_arm64.dmg">macOS v0.9.1 DMG (Apple Silicon)</a>
  · <a href="docs/usage.md">Usage Guide</a>
  · <a href="docs/plugin-development.md">Plugin Dev Spec</a>
  · <a href="https://github.com/JvKan9Zz/PortCanvas/releases">Releases</a>
</p>

<br>

<img src="assets/preview/workbench-light.png" width="100%" alt="PortCanvas v0.9.1 Frameless Liquid Glass Workbench">

</div>

---

## Why PortCanvas

- **100% Native Performance**: Powered by Rust, Slint (FemtoVG), native VT terminal emulation, native RFB remote desktop, and system media playback. No Electron, no WebView, and zero runtime prerequisites after installation.
- **Dual-Machine Native AI Agent Workspace (Assistant, major v0.9.1 upgrade)**: Multi-provider API channels (DeepSeek, OpenAI, Anthropic Claude, Google Gemini, DashScope, and custom OpenAI-compatible endpoints) with live runtime self-awareness, local Shell execution (with cross-platform process-tree cancellation) & cross-directory file read/write/Diff/one-click undo, native multi-root Skills & `AGENTS.md` progressive loading (dedicated **Settings → Skills** page), `+` menu (file/folder tree references & 7 built-in `/` slash commands + custom `.md` templates), 4-tier permissions (`Read-only` / `Ask all` / `Smart` / `⚠️ Full Access` with risk confirmation), optional AI Guard pre-review, optional standalone Windows kernel sandbox helper (`PortCanvasSandbox.exe`, off by default with zero sensitive Win32 imports in the main binary), proxy-friendly web access, and resilient stream auto-reconnect — integrated seamlessly with remote SFTP, background `AI Terminal`, desktop/camera observation, and plugin actions.
- **Frameless Liquid Glass Engine & Automatic Software Fallback**: Windows retains the v0.9.0 inline Z-order FemtoVG GPU Liquid Glass engine, analytical 3-layer `L0–L4` elevation shadows, and D3D11 hardware video decode; **`v0.9.1` adds automatic OpenGL-to-software renderer fallback** so hosts lacking OpenGL 2.0+ (e.g. GDI Generic 1.1 / RDP without `glCreateShader`) launch cleanly without error dialogs (with Liquid Glass disabled). Also delivers Dynamic Island capsule alignment, custom floating `SlimScrollbar` scrollbars, global `:focus-visible` (no stray mouse focus rings), and full macOS Apple Silicon native `NSGlassEffectView` parity.
- **Dedicated Device Monitor**: Standalone Monitor page delivering 60-second CPU/memory curves, per-core load & clock speed, storage/disk usage across mount points, per-interface network rates & RTT, multi-zone thermals, and system overview.
- **Toolbox & Declarative Native Plugin Engine**: Built on a pure Rust + Slint `declarative-v1` UI engine and `pc-worker-v1` local worker protocol (zero WebView). Brand-new tool categories can ship independently via the HTTPS + Minisign-verified catalog without updating the host binary, or be imported offline via the **Upload Plugin** dialog (which also exports the offline developer spec). Installed plugins live cleanly in `<install>/plugins/` on Windows (and `<data>/plugins/` on macOS).
- **Uninterrupted Multi-Tool Workflow**: Keep one persistent `tmux`-backed terminal drawer docked on the right while moving seamlessly across Remote Desktop, SFTP Files, Local Logs, Device Monitor, AI Assistant, and Toolbox plugin workspaces.

---

## Features

| Area | Highlights |
| --- | --- |
| **Devices** | LAN SSH discovery, password or private-key auth, host fingerprint verification, OS-encrypted optional credential storage, staged connection progress, and `.portcanvas` config export/import with automatic backup |
| **Remote Desktop** | Native X11/RFB transport, three quality presets, Fit / `1:1` scaling, read-only mode, clipboard sync, and smooth in-window expansion |
| **Files (SFTP)** | Resizable dual-pane browser, multi-select drag-and-drop, recursive transfers, overwrite confirmation, bandwidth throttling, cancellation, and single-file full-path copy |
| **Terminals & Logs** | Scrollable multi-tab per-machine isolated persistent `tmux` terminals (5,000-line scrollback, `window-size latest` anti-zombie-shrink, custom tab renaming/notes, compact non-closable `AI Terminal`, 60fps diagonal-shimmer skeleton screen), board-wide cross-device code-execution exclusivity guard, one-click program launch & isolated `Ctrl+C` stop button, IME support, command drafts/history/completion, responsive work-area folding, and user/AI-origin-filtered local run logs with storage caps |
| **Device Monitor** | Live 2-second telemetry (auto-stopped on leave, hide, or disconnect): 4 KPI cards, 60s dual trend chart, per-core CPU & frequency, disk storage breakdown, per-NIC throughput & RTT, thermals, and OS/kernel facts |
| **AI Assistant** | Multi-provider streaming chat, multi-select model filtering, active-session model-switch warning, factory-calibrated 4-level reasoning effort & fast auto-titling, web search, floating scroll-through composer, duration-weighted history timeline ruler with hover wave & keyboard navigation, attachments & message queue, session pinning/renaming/context actions, one-click workspace folder open, local & remote SFTP editing with Diff viewer and original-device-verified safe revert, on-demand SSH connection, background `AI Terminal` (with forced confirmation, per-machine isolation, board-wide conflict awareness with silent direct reporting, and stop controls), remote desktop/camera observation, and generic plugin actions |
| **Plugins** | Pure native declarative plugin engine with concurrent Minisign-verified downloads, friendly catalog fetch error handling with one-click retry, Upload Plugin dialog (local `.pcplugin` import + offline spec download), background workers, and permission confirmation; ships with **Arena Monitor (`v0.8.1`)**, **Vision Studio (`v0.2.0`)**, **Video Capture (`v0.3.0`)**, and **128-Thread Downloader (`v0.1.0`)** |
| **Appearance** | Instant Chinese/English switching, Light / Dark / System themes, accent palettes, custom color/image/video backgrounds, and real-time Liquid Glass tuning |

---

## Official Plugins

Open **Plugins → Available** inside PortCanvas to download signed official plugins directly, or click **Upload Plugin** to import `.pcplugin` bundles offline or save the offline plugin development guide:

| Plugin | Version | Platforms | Description |
| --- | --- | --- | --- |
| **Arena Monitor** (`arena-monitor`) | `v0.8.1` | Cross-platform | 3.8m combat arena map, live robot pose telemetry (coordinates, heading, confidence, latency via [pose protocol](docs/pose-protocol.md)), and expandable remote camera preview |
| **Vision Studio** (`vision-studio`) | `v0.2.0` | Cross-platform | Live OpenCV camera lab with 7 hot-swappable pipelines and **board camera companion watch** (`/dev/video*` process inspection, X11 OpenCV window capture, and `/dev/shm/portcanvas_cam.jpg` shared-frame streaming) |
| **Video Capture** (`video-capture`) | `v0.3.0` | Windows x64 | Zero-overhead native USB / HDMI capture card & webcam viewer (Windows MediaFoundation) with full multi-format capture & filtering (`NV12`/`YUY2`/`RGB24`/`I420`/`P010`/`MJPEG`), built-in auto color calibration & alignment on capture start (HDMI YCbCr→RGB inversion, range expansion, channel swap, fine-tune sliders & per-device persistence), Remote-Desktop-style liquid-glass fullscreen, Fit/Fill/`1:1`, 0°/90°/180°/270° rotation, H/V flip, and PNG snapshots |
| **128-Thread Downloader** (`fast-downloader`) | `v0.1.0` | Windows x64 · macOS Universal | Background multi-task download queue with 8/32/64/128 threads (default 128, automatic single-thread fallback when Range is unsupported), pause/resume across restarts, system proxy inheritance, and custom save folder; **automatically replaces PortCanvas's built-in 32-thread downloader when enabled and reverts on uninstall/disable** |

---

## Preview

<table>
  <tr>
    <td width="50%">
      <img src="assets/preview/monitor-light.jpg" alt="Standalone Device Performance Monitor">
      <p align="center"><sub>Standalone Device Performance Monitor (Trends, Per-Core, Storage, Network &amp; System)</sub></p>
    </td>
    <td width="50%">
      <img src="assets/preview/plugins-light.png" alt="Downloadable Plugins Marketplace">
      <p align="center"><sub>Signed Downloadable Plugins (Arena Monitor &amp; Vision Studio)</sub></p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="assets/preview/vision-studio.jpg" alt="Vision Studio Live OpenCV Lab">
      <p align="center"><sub>Vision Studio Plugin: Live OpenCV Tuning &amp; Board Camera Companion Watch</sub></p>
    </td>
    <td width="50%">
      <img src="assets/preview/desktop-terminal.png" alt="Remote Desktop and Shared Terminal Drawer">
      <p align="center"><sub>Remote Desktop with Resizable Shared Terminal Drawer</sub></p>
    </td>
  </tr>
</table>

---

## Download & Install

| Platform | Latest | Package | Notes |
| --- | --- | --- | --- |
| **Windows x64** | **v0.9.1** | [**PortCanvas_0.9.1_x64-setup.exe**](https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_x64-setup.exe) | Stable channel with signed in-app updates; upgrades AI Assistant into a dual-machine native Agent (Skills, `/` commands, 4-tier permissions, AI Guard, persistent stream auto-reconnect, optional standalone kernel sandbox helper), adds automatic OpenGL-to-software fallback, post-delete SFTP `lstat` verification, multiline log overflow fix, and floating `SlimScrollbar`; fresh installs store data in `<install>/data/`, plugins in `<install>/plugins/`, and silent 10 MiB diagnostic logs in `<install>/debuglogs/`; upgrades keep existing data |
| **macOS 13.0+ (Apple Silicon)** | **v0.9.1** | [**PortCanvas_0.9.1_arm64.dmg**](https://github.com/JvKan9Zz/PortCanvas/releases/download/v0.9.1/PortCanvas_0.9.1_arm64.dmg) | Apple Silicon (`arm64`) only — ships all v0.9.1 features & fixes with native `NSGlassEffectView` / `NSVisualEffectView` materials, full-height Plan C sidebar, and Minisign-verified in-app updates (ad-hoc signed; SHA-256 on GitHub Releases). Intel Macs remain safely on [v0.8.6 Universal](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.6); see [Mac guide](docs/macos.md) |

<details>
<summary><strong>Data migration, remote dependencies &amp; archive links</strong></summary>

- **Credentials & Migration**: Saved credentials (including SSH and AI channel API keys) stay encrypted on the local machine via Windows DPAPI or macOS Keychain and are never exported inside `.portcanvas` bundles. Legacy data and `.portcanvas` bundles can be previewed and imported from the Devices page with automatic backup.
- **Updates, Diagnostics & Plugin Trust**: Both Windows and macOS stable builds support Minisign-verified in-app updates and one-click debug log export ("Report Issue") via Settings → About. Production builds enforce HTTPS and Minisign verification for the plugin catalog.
- **Remote Linux Tools**: Reuses existing SSH, Python 3, `tmux`, SFTP, `x11vnc`, and FFmpeg/OpenCV on the target device. Optional component preparation targets Ubuntu 20.04 ARM64 controllers inside an isolated user cache without modifying system SDKs.
- **Previous Releases**: [v0.9.0](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.9.0) · [v0.8.6](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.6) · [v0.8.5](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.5) · [v0.8.4](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.4) · [v0.8.3](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.3) · [v0.8.2](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.2) · [v0.8.1](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.1) · [v0.8.0](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.8.0) · [v0.7.4](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.4) · [v0.7.3](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.3) · [v0.7.2](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.2) · [v0.7.1](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.1) · [v0.7.0](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.7.0) · [v0.6.4](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.6.4) · [v0.6.3](https://github.com/JvKan9Zz/PortCanvas/releases/tag/v0.6.3) · [All Releases](https://github.com/JvKan9Zz/PortCanvas/releases)

</details>

---

## Build from Source & Repository Map

Requires Rust 1.90+, Git Bash, and Visual Studio C++ Build Tools (Windows) or Xcode (macOS):

```bash
# Windows x64 static-CRT release build
cd app && bash tools/build-native.sh
```

| Path | Description |
| --- | --- |
| [app/](app/README.md) | Native Rust / Slint workspace (`core` services + `native-probe` workbench), tests & packaging tools |
| [plugins/](plugins) | Official plugin sources (`arena-monitor`, `vision-studio`, `video-capture`, `fast-downloader`), `_template` starter, and signed `catalog.json` |
| [assets/](assets) | Brand artwork & README UI previews |
| [docs/usage.md](docs/usage.md) | Full user guide (Chinese) |
| [docs/plugin-development.md](docs/plugin-development.md) | Declarative native plugin development spec (`declarative-v1` & `pc-worker-v1`) |
| [docs/macos.md](docs/macos.md) | macOS Apple Silicon build & installation guide |
| [docs/pose-protocol.md](docs/pose-protocol.md) | External arena pose protocol |
| [docs/security.md](docs/security.md) | Authentication, encryption, signed updates & data boundaries |

---

## License

Released under the [MIT License](LICENSE). Third-party crates, fonts, and Slint remain under their respective licenses; see [THIRD-PARTY-NOTICES.md](app/native-probe/THIRD-PARTY-NOTICES.md).
