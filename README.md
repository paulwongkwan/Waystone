<p align="center">
  <img src="assets/banner.png" alt="Waystone — Native MCP Gateway & Skill Hub" width="100%" />
</p>

<div align="center">

**Slim, Native Cross-Platform Skill & MCP Gateway in Pure Rust**  
*(No Docker · No WSL · No WebView2)*

[English](README.md) · [繁體中文（香港）](README.zh-HK.md)

[![Release](https://img.shields.io/badge/release-v1.0.1-2563EB?style=for-the-badge&logo=github)](https://github.com/paulwongkwan/Waystone/releases/tag/v1.0.1)
[![Windows](https://img.shields.io/badge/Windows-x64%20%7C%20ARM64-0078D4?style=for-the-badge&logo=windows)](https://github.com/paulwongkwan/Waystone/releases)
[![Linux](https://img.shields.io/badge/Linux-x86__64%20%7C%20ARM64-FCC624?style=for-the-badge&logo=linux&logoColor=black)](https://github.com/paulwongkwan/Waystone/releases)
[![Built with Rust](https://img.shields.io/badge/Rust-Slint%20Native-F97316?style=for-the-badge&logo=rust)](Cargo.toml)
[![MCP Servers](https://img.shields.io/badge/MCP%20Catalog-28%20Servers-10B981?style=for-the-badge)](#-28-official--built-in-mcp-servers-with-official-icons)
[![Desktop Pilot](https://img.shields.io/badge/Computer%20Use-Desktop%20Pilot%20(25%20Tools)-EC4899?style=for-the-badge)](#-desktop-pilot--built-in-computer-use)
[![AI Clients](https://img.shields.io/badge/AI%20Clients-21%20Supported-0EA5E9?style=for-the-badge)](#-2-connect-your-ai-clients-clients-tab)
[![External Skills](https://img.shields.io/badge/Skills-36%20External%20Playbooks-8B5CF6?style=for-the-badge)](#-6-skills-catalog-skills-tab)
[![License: MIT](https://img.shields.io/badge/License-MIT-64748B?style=for-the-badge)](LICENSE)
[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20Me%20a%20Coffee-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black)](https://buymeacoffee.com/prism6)
[![PayPal](https://img.shields.io/badge/PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white)](https://paypal.me/wongkwan)
[![Glama MCP](https://img.shields.io/badge/Glama-MCP%20Directory-6366F1?style=for-the-badge)](https://glama.ai/mcp/servers/paulwongkwan/Waystone)

[![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/paulwongkwan/waystone)

</div>

Waystone gives **Windows (`x64` & `ARM64`)** and **Linux (`x86_64` & `aarch64` ARM64)** AI coding agents a single, lightweight control plane for **Model Context Protocol (MCP) tools**, **Native Computer Use (Desktop Pilot)**, and **Agent Skills (`SKILL.md`)** without flooding your agent's context window or keeping dozens of idle background processes running. *(Prebuilt releases target Windows and Linux; macOS source builds remain supported.)*

---

## ☕ Support Waystone

Waystone is free, local-first, and open source. If Waystone saves you time or tokens, consider supporting ongoing development, cross-platform releases, and funding Google's annual **ADA-CASA security verification (~$540+/year)** so everyone can enjoy unlimited, warning-free 1-click Google Workspace OAuth:

<p align="center">
  <a href="https://buymeacoffee.com/prism6"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-prism6-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black" alt="Buy Me a Coffee" /></a>
  &nbsp;
  <a href="https://paypal.me/wongkwan"><img src="https://img.shields.io/badge/PayPal-paypal.me%2Fwongkwan-00457C?style=for-the-badge&logo=paypal&logoColor=white" alt="PayPal" /></a>
</p>

<p align="center">
  <a href="https://paypal.me/wongkwan"><img src="assets/paypal-qr.png" alt="PayPal QR Code — paypal.me/wongkwan" width="180" /></a>
  <br />
  <sub>Scan to donate via PayPal (<code>paypal.me/wongkwan</code>)</sub>
</p>

---

## 🤔 What is an MCP Gateway — and Why Do You Need One?

An **MCP Gateway** is a single local proxy and control plane that sits between your AI clients (Claude Code, Claude Desktop, Cursor, VS Code, Windsurf, Gemini CLI, Antigravity, Codex CLI, Cline, Zed, OpenCode, Qwen Code, Copilot CLI, Roo Code, Kiro, Amp, LM Studio, Freebuff CLI, Freebuff Desktop, Hermes, Pi Agent) and all of your MCP servers & Agent Skills. Instead of configuring every server separately inside every editor, every AI client connects to **one endpoint** (`http://127.0.0.1:18964/mcp` or `waystone stdio`).

| Challenge Without a Gateway | With Waystone MCP Gateway |
| :--- | :--- |
| **Context Window Bloat** — Loading 150–400 raw MCP tool schemas into every turn consumes 30k–80k tokens before you even ask a question. | **2-Tool Code Mode (`search_tools` + `call_tool`)** — Clients see just 2 always-allowed meta-tools over stateless-compatible Streamable HTTP (`DELETE /mcp` terminates sessions and clears state), backed by hybrid **BM25 + SQLite FTS5** search with compact TypeScript signatures (`page` pagination), unguessable session-scoped >12 KB scratchpad IDs, and a sandboxed **QuickJS** `code` runner (15s default `timeout_ms`, async `await`ed `saveVar`/`getVar`, `Promise.all`). |
| **Config Duplication Across Clients** — Adding GitHub, Firebase, Google Drive, or Playwright means copying JSON/TOML and tokens into 5+ apps manually. | **Configure Once, Connect Everywhere** — Manage 28 official & built-in MCP servers + custom servers once in Waystone (or on-demand via `waystone__add_plugin`/`waystone__remove_plugin`) and 1-click connect up to **21 AI clients** (with automatic `.waystone.bak` backups). |
| **RAM & Zombie Process Sprawl** — Editors keep idle Node.js / Python stdio servers alive in the background, leaking orphan processes on exit. | **Lazy Spawn & Idle Reap** — `npx` / `uvx` servers start only when `call_tool` hits them, sleep after idle timeout (optional **Keep Warm**), and are cleanly reaped via **Windows Job Objects** or **Unix Process Groups**. |
| **Plaintext Secrets on Disk** — PATs and API keys end up scattered in clear-text editor JSON files. | **OS-Native Encrypted Vault & Multi-Account OAuth** — Secrets stay inside `secrets.bin` encrypted with **Windows DPAPI** (`CryptProtectData`), **macOS Keychain (AES-256-GCM)**, or **Linux Secret Service + AES-256-GCM**, alongside centralized OAuth 2.1 + PKCE sign-in. |
| **Blind Tool Execution** — Agents can invoke write or destructive actions silently with zero oversight or inspectability. | **Safety Gate, Approval Modal, Diagnostics & Profiles** — Toggle **Safe Mode (Read-Only)**, flag tools for **Interactive Human Approval**, switch **Workspace Profiles**, export **Diagnostics ZIP** in Settings (or run `waystone doctor` / `waystone status` / `waystone export-diagnostics`), and inspect live `stderr` + SQLite audit logs (`desktop-pilot__get_action_log`). |
| **Heavy / Brittle Desktop Automation** — Separate Python/Docker computer-use sidecars burn hundreds of MBs of RAM and rely on blind screenshot clicks that break across DPI scales. | **Built-In Desktop Pilot (Native Computer Use)** — 25 in-process Rust tools with zero extra RAM: native accessibility trees (`interactive_only`, `diff_only`), Set-of-Mark overlays (`som_overlay`), pure-Rust 4:2:0 JPEG encoding, native WinRT/Tesseract OCR, Windows Graphics Capture, Wayland `grim`/`ydotool`, Guide Mode overlays, multi-monitor `PerMonitorV2` physical pixels, and read-back verification. |

---

## 🖼️ Interface Showcase

<p align="center">
  <img src="assets/screenshots/catalog-en-dark.png" alt="Waystone Dark Mode — English Catalog" width="92%" />
  <br />
  <sub><b>Dark Theme (English)</b> — Curated official MCP servers, instant search, category filters, and live Gateway status (~20 MB RAM).</sub>
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/catalog-en-light.png" alt="Waystone Light Mode — English Catalog" width="100%" />
      <br />
      <sub><b>Light Theme (English)</b> — Native light palette persisted in <code>config.toml</code>.</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/catalog-zh-hk.png" alt="Waystone Traditional Chinese Hong Kong Catalog" width="100%" />
      <br />
      <sub><b>繁體中文（香港）</b> — Full Traditional Chinese UI across Settings, Catalog, Clients, Skills, and System Tray / Menu Bar.</sub>
    </td>
  </tr>
</table>

---

## 🏗️ How Waystone Works

```mermaid
flowchart LR
    subgraph Clients["21 Supported Windows & macOS AI Clients"]
        CC["Claude Code / Desktop"]
        VSC["VS Code / Cursor / Windsurf"]
        GEM["Gemini CLI / Antigravity / Codex"]
        OT["OpenCode / Qwen / Copilot / Roo / Kiro / Amp / Cline / Zed / LM Studio / Freebuff / Hermes / Pi"]
    end

    subgraph GW["Waystone Gateway (127.0.0.1:18964/mcp & stdio)"]
        DISC["search_tools & call_tool (Code Mode)<br/>(BM25 + TS Signatures + QuickJS Sandbox)"]
        SAFE["Safety Policy, Approval Modal<br/>& Tool Playground / Logs"]
        AUTH["Chrome OAuth 2.1 + PKCE<br/>Windows DPAPI / macOS Keychain Vault"]
        PROJ["Guidance Monitor (Skill / Rule)<br/>& Auto Skill Projection"]
    end

    subgraph Servers["28 Official & Built-In MCP Servers + 36 External Skills"]
        DP["Built-In Computer Use (1)<br/>Desktop Pilot (25 cross-platform UI, screen & guide tools)"]
        ST["Lazy npx / uvx Stdio (6)<br/>Playwright · Chrome DevTools · Git · Firebase · MongoDB · gflow"]
        OA["Remote HTTP & OAuth 2.1 (12)<br/>Docs · GitHub · GitLab · Stripe · Figma · Cloudflare..."]
        GWSP["Google Workspace OAuth (9)<br/>Gmail · Drive · Docs · Sheets · Calendar..."]
    end

    Clients -->|"Single MCP Endpoint"| GW
    GW --> Servers
    PROJ -.->|"Opt-in SKILL.md sync"| Clients
```

---

## ✨ Highlights

- 🖥️ **Adaptive Native Cross-Platform Desktop UI & Tray / Menu Bar** *(Slint Software Renderer)*:
  - Pure Rust native binary with prebuilt releases for **Windows (`x64` & `ARM64`)** and **Linux (`x86_64` & `aarch64` ARM64)** (macOS supported via build-from-source) — ~15–28 MB RAM with window open, ~4–8 MB minimized.
  - Fully adaptive layouts across compact (`800×600`), default, and wide windows with shrink-to-fit Inspector drawers, responsive server cards/badges, quick dismiss (`×`) on **My Catalog**, bilingual UI (**English** & **繁體中文（香港）**), **Dark / Light** themes, **Minimize to System Tray / Menu Bar**, and **Start on Login**.
- 🖱️ **Built-In Desktop Pilot (Native Computer Use, 25 Tools, Zero Extra RAM)**:
  - Runs in-process inside Waystone with zero child processes across **Windows, macOS & Linux** (25 tools including `element_at_point`, `get_focused_element`, `clipboard`, `manage_window`, `get_action_log`, and `reset_kill_switch`).
  - Full **multi-monitor & mixed-DPI awareness** (`PerMonitorV2`, `normalized` `0..=1000` & physical screen coordinates, `capture_screen` per-display or full virtual desktop, exact `move_window` across scaling boundaries), click-through **Guide Mode** overlays (`annotate_screen`), **Slim & Fast** engine (`interactive_only` compact filtering, pure-Rust zero-dep baseline JPEG encoder, `O(1)` live UIA re-acquisition, zero-copy GDI capture, and a warm 30s auto-expiring worker thread with 0 idle background threads), Read-Only Safe Mode compatibility, live **Global Physical Input & Shortcuts** toggle, and optional deterministic safety gate (`WAYSTONE_DESKTOP_SAFETY_GATE=1`).
- 🧩 **28 Curated Official & Built-In MCP Servers (Zero Docker)**:
  - **1 built-in native Computer Use plugin** (`Desktop Pilot`), **6 lazy-spawned `npx` / `uvx` / CLI stdio servers** (including **Google Flow (`gflow`)**, Windows Job Object / Unix PGID supervision, neutral `npx` working directory, and direct Windows `node.exe` + bundled `npx-cli.js` invocation), **3 public no-auth Docs HTTP servers**, **2 secret/key remote servers** (`GitHub`, `Google Developer Knowledge`), **7 OAuth 2.1 + DCR remote servers**, and **9 Google Workspace `/mcp/v1` remote servers** with real-time MCP `list_changed` SSE / stdio notifications and dynamic `add_tool` / `remove_tool` support.
- 🛡️ **Per-Tool Safety Gate, Auto-Allowed Elicitation, Playground & Live Logs**:
  - Enable **Safe Mode (Read-Only)** per server to block write/destructive calls, pause individual tools, auto-allow **MCP Stateless HTTP Form Elicitation (`2026-07-28`)** prompts seamlessly, test any tool in the **Tool Playground**, and read live `stderr` logs.
- 🔐 **Auth-Before-Enable Gating, Multi-Account OAuth & Encrypted Vault**:
  - Prevents enabling unauthenticated OAuth or secret-required servers until signed in or configured.
  - Supports multi-account Chrome OAuth 2.1 + PKCE `S256` switching and encrypts all tokens/secrets in `secrets.bin` via **Windows DPAPI** on Windows or **macOS Keychain + AES-256-GCM** on macOS.
- 🔄 **SHA-256 Verified In-App Auto-Updater**:
  - Checks GitHub Releases (auto or manual), downloads the platform installer (`-x64-setup.exe` / `-arm64-setup.exe` on Windows, `-linux-x86_64.AppImage` / `-linux-aarch64.AppImage` / `.deb` on Linux), and verifies it against `SHA256SUMS.txt` before launching (Windows installer cleanly stops any running tray-minimized `waystone.exe` before upgrading).
- 📚 **36 Verified External Skills (Automatic Multi-Agent Projection)**:
  - Ships **36 verified upstream `SKILL.md` playbooks** (including all **15 official Firebase Agent Skills**) and imports custom skills (`owner/repo`, GitHub/GitLab URL, raw `SKILL.md`, or JSON catalog) with live sync progress.
  - Exposes skills via MCP `prompts/*`, `resources/*`, `io.modelcontextprotocol/skills`, REST API (`/api/skills/...`), and automatically projects enabled skills across all present AI agent directories (removing them cleanly when disabled).
- 🔌 **1-Click Integration & Dynamic Guidance for 21 AI Clients**:
  - Auto-detects **21 Windows / macOS AI clients**, writes atomic configs (with `.waystone.bak` backup), and lets each client choose **`None` / `Skill` / `Skill + Rule`** dynamic router guidance (non-destructive fenced/isolated rules, continuously drift-monitored in the background, and hidden from the Skills catalog).

---

## 🖱️ Desktop Pilot — Built-In Computer Use

**Desktop Pilot** (`desktop-pilot`, powered by `waystone-desktop`) is Waystone's built-in native Computer Use MCP server. It runs **in-process inside Waystone with zero child processes and zero extra RAM**, and exposes **25 tools** to every connected AI client through `search_tools` → `call_tool`.

### Key Capabilities

- **Accessibility-First + Adaptive Vision**: Inspects native UI accessibility trees (`include_screenshot=false` by default, with `interactive_only` compact filtering and `ax_delta_summary` / `only_if_changed` delta checks), and captures resized screenshots using a **pure-Rust zero-dep baseline JPEG encoder**, **zero-copy GDI/`BitBlt` capture**, and `max_image_bytes` adaptive budgets only when visual inspection is needed.
- **Slim & Fast Execution Engine**: Reuses a single warm worker thread that auto-exits after 30s idle (**0 idle background threads**), caches thread-local UIA/COM interfaces, skips redundant pre-action tree walks via fresh session hashes, performs `O(1)` live UIA element re-acquisition before bounded DFS fallback, and uses **Adaptive Accessibility-Event Settling** (Win32 `SetWinEventHook` `WINEVENT_OUTOFCONTEXT` on Windows, `zbus` AT-SPI2 signals on Linux, 30s idle auto-shutdown) with noisy-control suppression, per-PID adaptive pacing, automatic silent-app fallback for games/`<canvas>`/RDP, and an opt-out kill-switch (`WAYSTONE_DESKTOP_EVENT_SETTLE=0`) to accelerate post-action waits, `batch_actions`, and event-woken `wait_for_state`.
- **Multi-Monitor & Mixed-DPI Native**: Full `PerMonitorV2` DPI awareness using physical virtual-desktop pixel coordinates (including negative-origin displays) and `normalized` `0..=1000` coordinates, `list_displays`, per-display or full virtual-desktop `capture_screen`, and 2-pass DWM-frame-compensated cross-DPI `move_window` for exact window placement across scaling boundaries.
- **Lean Defaults & Reliable Verification**: Action tools default to `return_state: "none"` (lean receipts; pass `ax` or `full` when needed, or override with `WAYSTONE_DESKTOP_DEFAULT_RETURN_STATE`), direct `window_id` targeting that keeps working even after window titles change, automatic Chrome/Chromium cold-start accessibility warm-up, ComboBox dropdown auto-collapse, read-back verification for `type_text` / `set_value` / title-bar `drag`, and auto-refreshed window bounds on chained actions.
- **Safety & Input Controls**: Full **Safe Mode (Read-Only)** support (permits observation tools + `annotate_screen` Guide Mode and blocks all 11 input/window mutation tools), a live **Global Physical Input & Shortcuts** toggle in Desktop Pilot's inspector drawer (enabled by default; disable to restrict input to background-safe accessibility and window messages), and an opt-in **Deterministic Safety Gate** (`WAYSTONE_DESKTOP_SAFETY_GATE=1`, off by default) that blocks obfuscated destructive terminal commands and requires `confirm: true` on risky shortcuts/targets.

### All 25 Tools

| Tool | Category | Read-Only Safe Mode | Description |
| :--- | :--- | :---: | :--- |
| `list_displays` | Observation & Multi-Monitor | Allowed | List all active physical displays (bounds, work area, DPI, `scale_factor`, primary flag) and overall `virtual_bounds` |
| `capture_screen` | Observation & Multi-Monitor | Allowed | Capture a display, full virtual desktop, `private_app`, or zoomed `region` (`normalized` / `screenshot` / pixel space; supports `only_if_changed`) |
| `list_apps` | Observation & Multi-Monitor | Allowed | List running desktop GUI applications (name, PID, executable, window count, focus, `is_elevated`, Taskbar entries) |
| `list_windows` | Observation & Multi-Monitor | Allowed | List visible top-level and popup windows for an app with `window_id`, title, physical bounds, `is_elevated`, `display_id`, and `scale_factor` |
| `get_app_state` | Observation & Multi-Monitor | Allowed | Return indexed UI accessibility tree (with `diff_only` incremental diffs, `interactive_only`, rich states) and/or adaptive screenshot with optional `som_overlay` Set-of-Mark badges, `include_ocr`, `diff_crop`, and zoomed `region` |
| `query_elements` | Observation & Multi-Monitor | Allowed | Search a window's accessibility elements by `text`, `role`, or `automation_id` without rendering the full tree |
| `wait_for_state` | Observation & Multi-Monitor | Allowed | Poll accessibility-only window state until target text/role appears/disappears, visual changes occur, or the UI tree settles |
| `element_at_point` | Observation & Multi-Monitor | Allowed | O(1) hit-test at screen/window/normalized/screenshot coordinates returning the live element underneath and occlusion detection |
| `get_focused_element` | Observation & Multi-Monitor | Allowed | O(1) lookup of the currently keyboard-focused control, text selection, and caret rectangle |
| `annotate_screen` | Guide Mode Overlay | Allowed | Draw or clear non-activating, click-through visual highlights (`box`, `circle`, `arrow`, `badge`, `label`) on screen |
| `click` | Input & Window Control | Blocked | Click an element (`element_index`/`element_id`), visible `ocr_text` phrase, or coordinates (`window`, `normalized`, `screen`, `screenshot`) with `modifiers` and `verify_patch` |
| `hover` | Input & Window Control | Blocked | Hover over an element, `ocr_text` phrase, or coordinates without clicking to reveal tooltips or menus |
| `perform_secondary_action` | Input & Window Control | Blocked | Invoke an accessibility pattern (`invoke`, `default_action`, `toggle`, `select`, `expand`, `collapse`, `focus`, `scroll_into_view`, `increment`, `decrement`) |
| `scroll` | Input & Window Control | Blocked | Scroll an element or coordinate up, down, left, or right by viewport `pages` (supports fractional values) |
| `drag` | Input & Window Control | Blocked | Smoothly drag between elements (`from_element_id`/`index` → `to_element_id`/`index`) or coordinates with `mouse_button`, `modifiers`, and `steps`/`duration_ms` |
| `type_text` | Input & Window Control | Blocked | Type or fast-paste (`input_mode: "paste"`) Unicode text with optional `clear_first`, `submit`, and read-back verification |
| `press_key` | Input & Window Control | Blocked | Press a single key or modifier shortcut (`Return`, `Tab`, `Escape`, `Ctrl+A`, `Ctrl+L`, `F5`, etc.) |
| `set_value` | Input & Window Control | Blocked | Programmatically set and verify an element's value via UIA/AX/AT-SPI (`""` clears) |
| `focus_window` | Input & Window Control | Blocked | Restore if minimized and bring the target window into the foreground |
| `move_window` | Input & Window Control | Blocked | Place and optionally resize a window in physical screen pixels (or relative to a `display` work area) across mixed-DPI monitors |
| `batch_actions` | Input & Window Control | Blocked | Execute `1..=32` ordered UI steps (including `wait_for_state` and `optional: true` steps) in one call with a single settled final snapshot |
| `clipboard` | System & Diagnostics | Allowed | Read, write, or clear the OS clipboard (secrets such as `sk-ws-*` are redacted on read when SafetyMode is active; contents are never logged) |
| `manage_window` | Input & Window Control | Blocked | Minimize, maximize, restore, close (`confirm: true` required), snap left/right, or center a window |
| `get_action_log` | System & Diagnostics | Allowed | Return recent gateway SQLite audit activity (matching Overview → Recent Gateway Activity) plus in-process Desktop Pilot trace entries |
| `reset_kill_switch` | System & Diagnostics | Allowed | Reset the Desktop Pilot double-Esc kill switch latch after user interruption |

### Coordinate Spaces & Typical Agent Workflow

- **Four Coordinate Spaces**:
  - `window` *(default)*: Window-local physical pixels relative to the target window's top-left corner.
  - `normalized`: Window-relative `0..=1000` normalized coordinates.
  - `screen`: Physical virtual-desktop pixels (may include negative `x`/`y` on extended monitors — **not** logical DIPs).
  - `screenshot`: Pixel coordinates on a captured image (pass `screenshot_id` from `get_app_state` when clicking after a region crop).
- **Typical 3-Step Loop**:
  1. `list_apps` / `list_windows` (or `list_displays` / `capture_screen`) to locate the target `window_id` or display.
  2. `get_app_state` / `query_elements` to inspect the live accessibility tree and element handles.
  3. `click`, `hover`, `type_text`, `set_value`, `scroll`, `move_window`, or `batch_actions` to act and verify the updated state.

### Platform Support

- **Windows (`x64` & `ARM64`)**: All 25 tools via cached UI Automation (UIA, including UWP `CoreWindow`, `ScrollItemPattern` & `LegacyIAccessible`) + Win32 + `PerMonitorV2` multi-monitor + Windows Graphics Capture (WGC) / GDI capture + native WinRT OCR (`Windows.Media.Ocr`).
- **macOS (`Apple Silicon arm64`)**: All 25 tools via Accessibility (`AXUIElement`) + `CGEvent` (with private `CGEventSource` & PID/window routing) + `CoreGraphics` screen/window capture — grant **Accessibility** and **Screen Recording** permissions to Waystone in **System Settings → Privacy & Security**.
- **Linux (`x86_64` & `aarch64` ARM64, Wayland & X11)**: All 25 tools with Wayland-first session & compositor detection across **GNOME** (`Mutter.DisplayConfig` D-Bus + `gnome-screenshot`/Portal), **KDE Plasma** (`kscreen-doctor` + silent `spectacle` + `kdotool`), **Hyprland** (`hyprctl`), **Sway** (`swaymsg`), **Niri** (`niri msg`), **wlroots** (`wlr-randr`/`grim`/`wlrctl`), and **X11** (`x11rb` EWMH/XComposite/XTest/XFixes cursor shape + virtual-desktop filtering + clamped off-screen capture + `Xft.dpi` scaling); pure-Rust `zbus` AT-SPI2 with thread-local connection reuse, `org.a11y.atspi.Cache.GetItems` batch prefetch, `Text.GetCharacterExtents` caret rect, `Selection.SelectChild`, `EditableText` read-back verification, and universal Wayland window discovery; plus `ydotool` (evdev keycodes) / `dotool` / `wtype` / `wlrctl` / persistent XDG `RemoteDesktop` Portal Wayland input.

---

## 🧩 28 Official & Built-In MCP Servers (With Official Icons)

### Built-In Native Server (1) — Zero Extra Processes

| Icon | Server | Runtime | Notes |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/desktop-pilot.svg" width="22" height="22" alt="Desktop Pilot" /> | **Desktop Pilot** (`desktop-pilot`) | Built-in Rust (`waystone-desktop`) | 25 Computer Use tools across Windows/macOS/Linux: multi-monitor `list_displays`, `capture_screen`, `element_at_point`, `get_focused_element`, `move_window`, `manage_window`, `clipboard`, `get_action_log`, `reset_kill_switch`, `annotate_screen` Guide Mode, `batch_actions`, SoM overlays, WinRT/Tesseract OCR, WGC, Wayland `grim`/`ydotool`, UI tree diffs, clicks, hover, drag, scroll, typing, and shortcuts |

### Local `npx` / `uvx` / CLI Stdio Servers (6) — Lazy-Spawned & Idle-Reaped

| Icon | Server | Runtime | Notes |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/playwright.svg" width="22" height="22" alt="Playwright" /> | **Playwright** (`playwright`) | `npx @playwright/mcp@latest` | Automated Chromium/Edge browser driving & DOM snapshots |
| <img src="assets/plugin-icons/chrome-devtools.svg" width="22" height="22" alt="Chrome DevTools" /> | **Chrome DevTools** (`chrome-devtools`) | `npx chrome-devtools-mcp@latest` | Live Chrome tabs, console logs, network, CSS & Lighthouse |
| <img src="assets/plugin-icons/git.svg" width="22" height="22" alt="Git" /> | **Git** (`git`) | `uvx mcp-server-git` | Repository status, commit logs, diffs & branches |
| <img src="assets/plugin-icons/firebase.svg" width="22" height="22" alt="Firebase" /> | **Firebase** (`firebase`) | `npx -y firebase-tools@latest mcp` | Firestore, Auth, Realtime DB, Hosting, Security Rules & Crashlytics (+ all 15 official `firebase/agent-skills`) |
| <img src="assets/plugin-icons/mongodb-atlas.svg" width="22" height="22" alt="MongoDB Atlas" /> | **MongoDB Atlas** (`mongodb-atlas`) | `npx mongodb-mcp-server@latest` | Collections, schemas & queries (`MDB_MCP_CONNECTION_STRING` required) |
| <img src="assets/plugin-icons/gflow.svg" width="22" height="22" alt="Google Flow" /> | **Google Flow (gflow)** (`gflow`) | `gflow mcp run` | Google Flow AI video/image generation CLI MCP server |

### Public No-Auth Remote HTTP Servers (3)

| Icon | Server | Category | Endpoint |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/cloudflare-docs.svg" width="22" height="22" alt="Cloudflare Docs" /> | **Cloudflare Docs** (`cloudflare-docs`) | Docs | `https://docs.mcp.cloudflare.com/mcp` |
| <img src="assets/plugin-icons/gemini-api-docs.svg" width="22" height="22" alt="Gemini API Docs" /> | **Gemini API Docs** (`gemini-api-docs`) | Docs | `https://gemini-api-docs-mcp.dev` |
| <img src="assets/plugin-icons/anthropic-docs.svg" width="22" height="22" alt="Anthropic Docs" /> | **Anthropic Docs** (`anthropic-docs`) | Docs | `https://platform.claude.com/docs/mcp` |

### Remote Authenticated MCP Servers (9) — API Keys, Bearer PAT & OAuth 2.1 + DCR

| Icon | Server | Auth | Category |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/google-developer-knowledge.svg" width="22" height="22" alt="Google Developer Knowledge" /> | **Google Developer Knowledge** (`google-developer-knowledge`) | Header (`X-Goog-Api-Key`) | Docs |
| <img src="assets/readme-icons/github.svg" width="22" height="22" alt="GitHub" /> | **GitHub** (`github`) | Bearer (`GITHUB_PAT`) | VCS |
| <img src="assets/plugin-icons/gitlab.svg" width="22" height="22" alt="GitLab" /> | **GitLab** (`gitlab`) | OAuth 2.1 + DCR / PAT | VCS |
| <img src="assets/plugin-icons/atlassian.svg" width="22" height="22" alt="Atlassian" /> | **Atlassian** (`atlassian`) | OAuth 2.1 + DCR / Token | Productivity |
| <img src="assets/plugin-icons/cloudflare.svg" width="22" height="22" alt="Cloudflare" /> | **Cloudflare** (`cloudflare`) | OAuth 2.1 + DCR / PAT | Cloud |
| <img src="assets/plugin-icons/figma.svg" width="22" height="22" alt="Figma" /> | **Figma** (`figma`) | OAuth 2.1 + DCR / PAT | Design |
| <img src="assets/plugin-icons/stripe.svg" width="22" height="22" alt="Stripe" /> | **Stripe** (`stripe`) | OAuth 2.1 + DCR / PAT | Payments |
| <img src="assets/plugin-icons/paypal.svg" width="22" height="22" alt="PayPal" /> | **PayPal** (`paypal`) | OAuth 2.1 + DCR | Payments |
| <img src="assets/readme-icons/square.svg" width="22" height="22" alt="Square" /> | **Square** (`square`) | OAuth 2.1 + DCR | Payments |

### Google Workspace Official Remote MCP Servers (9) — 1-Click Chrome OAuth

| Icon | Server | Service | Endpoint |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/google-gmail.svg" width="22" height="22" alt="Gmail" /> | **Gmail** (`google-gmail`) | Search, read, label, draft, reply & send emails | `gmailmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-drive.svg" width="22" height="22" alt="Google Drive" /> | **Google Drive** (`google-drive`) | Search files, metadata & folders | `drivemcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-docs.svg" width="22" height="22" alt="Google Docs" /> | **Google Docs** (`google-docs`) | Read, create & edit documents | `docsmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-sheets.svg" width="22" height="22" alt="Google Sheets" /> | **Google Sheets** (`google-sheets`) | Read ranges, update cells & append rows | `sheetsmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-slides.svg" width="22" height="22" alt="Google Slides" /> | **Google Slides** (`google-slides`) | Inspect slides, speaker notes & edits | `slidesmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-calendar.svg" width="22" height="22" alt="Google Calendar" /> | **Google Calendar** (`google-calendar`) | Free/busy checks, events & scheduling | `calendarmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-chat.svg" width="22" height="22" alt="Google Chat" /> | **Google Chat** (`google-chat`) | Spaces, threads, memberships & messages | `chatmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-tasks.svg" width="22" height="22" alt="Google Tasks" /> | **Google Tasks** (`google-tasks`) | Task lists, due dates & action items | `tasksmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-people.svg" width="22" height="22" alt="Google People" /> | **Google People** (`google-people`) | Directory profiles & read-only contacts | `people.googleapis.com/mcp/v1` |

*Plus unlimited custom Stdio or Streamable HTTP MCP servers via **+ Add Custom Server** (single entry or pasted `mcpServers` JSON), with delete buttons on custom servers and live Catalog / My Catalog sync when agents call `add_tool` or `remove_tool`.*

---

## 📦 Installation

### Windows 10 / 11 (`x64` & `ARM64`)

1. **Installer *(Recommended)***: Download **`Waystone-1.0.1-x64-setup.exe`** (or **`Waystone-1.0.1-arm64-setup.exe`** for Windows on ARM) from [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v1.0.1). Per-user install (no Administrator privileges required), optional Desktop shortcut & Windows login autostart.
2. **Scoop**:
   ```powershell
   scoop install https://raw.githubusercontent.com/paulwongkwan/Waystone/main/packaging/scoop/waystone.json
   ```
3. **Portable ZIP**: Download **`Waystone-1.0.1-x64-portable.zip`** (or **`-arm64-portable.zip`**), extract anywhere, and run `waystone.exe`. Data lives cleanly in `%APPDATA%\Waystone\` (or your custom Data Directory).
4. **WinGet**: *Official manifest submitted ([microsoft/winget-pkgs#521102](https://github.com/microsoft/winget-pkgs/pull/521102)) — `winget install waystone` (or `winget install prism6.Waystone`) will be available once merged.*

### Linux (`x86_64` & `aarch64` ARM64, X11 & Wayland)

1. **AppImage *(Universal)***: Download **`Waystone-1.0.1-linux-x86_64.AppImage`** (or **`-linux-aarch64.AppImage`**) from [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v1.0.1), then run:
   ```bash
   chmod +x Waystone-1.0.1-linux-x86_64.AppImage
   ./Waystone-1.0.1-linux-x86_64.AppImage
   ```
2. **Debian / Ubuntu (`.deb`)**:
   ```bash
   sudo apt install ./Waystone-1.0.1-linux-amd64.deb   # or Waystone-1.0.1-linux-arm64.deb on ARM64
   ```
3. **Arch Linux (`PKGBUILD`)**:
   ```bash
   curl -LO https://raw.githubusercontent.com/paulwongkwan/Waystone/main/packaging/aur/PKGBUILD
   makepkg -si
   ```
4. **Portable Tarball**: Download **`Waystone-1.0.1-linux-x86_64.tar.gz`** (or **`-linux-aarch64.tar.gz`**), extract, and run `./waystone`. Data lives in `~/.config/Waystone/` (or `$XDG_CONFIG_HOME/Waystone/`).

### Build from Source (Windows & Linux; macOS community build)

**Build requirements**:
- Rust toolchain (`rustup` / `cargo` 1.80+) — MSVC build tools on Windows, `pkg-config libssl-dev libfontconfig1-dev libxkbcommon-dev libxcb-shape0-dev libxcb-xfixes0-dev` on Debian/Ubuntu Linux (or Xcode Command Line Tools if building locally on macOS)
- Optional Windows installer packaging: [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`ISCC.exe`)

```powershell
# Windows (x64 or arm64)
cargo test --workspace
cargo build --release
.\target\release\waystone.exe
.\scripts\build-installer.ps1 -Version "1.0.1" -Arch x64
.\scripts\build-installer.ps1 -Version "1.0.1" -Arch arm64
```

```bash
# Linux (x86_64 or aarch64)
cargo test --workspace
bash scripts/build-linux.sh 1.0.1
```

### Runtime Prerequisites *(Optional, Per Plugin Type)*

| Plugin Type | Prerequisite |
| :--- | :--- |
| Node.js stdio servers (`playwright`, `chrome-devtools`, `firebase`, `mongodb-atlas`) | [Node.js 20+](https://nodejs.org/) (`npx` in `PATH`) |
| Python `uvx` stdio server (`git`) | [`uv` / `uvx`](https://docs.astral.sh/uv/) (`uvx` / `uvx.exe`) |
| Remote OAuth / Google Workspace | Google Chrome (for OAuth browser sign-in; falls back to default browser on macOS) |

---

## 🚀 Quick Start Guide

### 1. Launch & System Tray / Menu Bar

- Opening Waystone launches the GUI, tray / menu bar icon, and local MCP & Skill gateway at `http://127.0.0.1:18964/mcp`.
- Closing (or minimizing on Windows) when **Minimize to Tray / Menu Bar** is enabled keeps Waystone running quietly in the background (~4–8 MB RAM). Double-click the tray icon / open menu bar or run `waystone` again to restore and focus the window.
- Right-click (Windows) or click (macOS) the tray icon to jump to any tab, toggle **Start on Login**, or **Quit**.

### 2. Connect Your AI Clients (**Clients** Tab)

Waystone scans your user profile and OS application support directories for **21 AI clients**:

| Client | Windows Config Path | macOS Config Path | Key |
| :--- | :--- | :--- | :--- |
| **Claude Code** | `%USERPROFILE%\.claude.json` | `~/.claude.json` | `mcpServers` |
| **Claude Desktop** | `%APPDATA%\Claude\claude_desktop_config.json` | `~/Library/Application Support/Claude/claude_desktop_config.json` | `mcpServers` |
| **VS Code** | `%APPDATA%\Code\User\mcp.json` | `~/Library/Application Support/Code/User/mcp.json` | `servers` |
| **Cursor** | `%USERPROFILE%\.cursor\mcp.json` | `~/.cursor/mcp.json` | `mcpServers` |
| **Windsurf** | `%USERPROFILE%\.codeium\windsurf\mcp_config.json` | `~/.codeium/windsurf/mcp_config.json` | `mcpServers` |
| **Gemini CLI** | `%USERPROFILE%\.gemini\settings.json` | `~/.gemini/settings.json` | `mcpServers` |
| **Antigravity** | `%USERPROFILE%\.gemini\config\mcp_config.json` | `~/.gemini/config/mcp_config.json` | `mcpServers` |
| **OpenAI Codex CLI** | `%USERPROFILE%\.codex\config.toml` | `~/.codex/config.toml` | `mcp_servers` |
| **Cline** | `%APPDATA%\Code\User\globalStorage\saoudrizwan.claude-dev\settings\cline_mcp_settings.json` | `~/Library/Application Support/Code/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json` | `mcpServers` |
| **Zed** | `%APPDATA%\Zed\settings.json` | `~/.config/zed/settings.json` | `context_servers` |
| **OpenCode** | `%USERPROFILE%\.config\opencode\opencode.json` | `~/.config/opencode/opencode.json` | `mcp` |
| **Qwen Code** | `%USERPROFILE%\.qwen\settings.json` | `~/.qwen/settings.json` | `mcpServers` |
| **GitHub Copilot CLI** | `%USERPROFILE%\.copilot\mcp-config.json` | `~/.copilot/mcp-config.json` | `mcpServers` |
| **Roo Code** | `%APPDATA%\Code\User\globalStorage\rooveterinaryinc.roo-cline\settings\mcp_settings.json` | `~/Library/Application Support/Code/User/globalStorage/rooveterinaryinc.roo-cline/settings/mcp_settings.json` | `mcpServers` |
| **Kiro (AWS)** | `%USERPROFILE%\.kiro\settings\mcp.json` | `~/.kiro/settings/mcp.json` | `mcpServers` |
| **Amp (Sourcegraph)** | `%USERPROFILE%\.config\amp\settings.json` | `~/.config/amp/settings.json` | `amp.mcpServers` |
| **LM Studio** | `%USERPROFILE%\.lmstudio\mcp.json` | `~/.lmstudio/mcp.json` | `mcpServers` |
| **Freebuff CLI** | `%USERPROFILE%\.agents\mcp.json` | `~/.agents/mcp.json` | `mcpServers` |
| **Freebuff Desktop** | `%USERPROFILE%\.agents\mcp.json` | `~/.agents/mcp.json` | `mcpServers` |
| **Hermes** | `%LOCALAPPDATA%\hermes\config.yaml` | `~/.hermes/config.yaml` | `mcp_servers` |
| **Pi Agent** | `%USERPROFILE%\.pi\agent\mcp.json` | `~/.pi/agent/mcp.json` | `mcpServers` |

For each detected client, choose **Streamable HTTP** (`http://127.0.0.1:18964/mcp`, default) or **Stdio** (`waystone stdio`), pick a per-client **Guidance Mode** (`None` / `Skill` / `Skill + Rule` with live token estimates), and toggle **Connected** ON.

### 3. Enable, Configure & Inspect Servers (**Catalog** & **My Catalog** Tabs)

- **No-Auth Servers** *(`npx`/`uvx` without required key and public docs HTTP)*: Flip **Enable** ON to immediately index tools.
- **API Key / Secret Servers** (`github`, `mongodb-atlas`, `google-developer-knowledge`): Flipping **Enable** opens the config drawer asking for the required key, encrypts it into `secrets.bin`, and enables the server.
- **OAuth 2.1 + DCR & Multi-Account Servers** (`gitlab`, `figma`, `stripe`, `cloudflare`, `atlassian`, `paypal`, `square`):
  1. Flip **Enable** ON — Waystone prompts **Sign in with Chrome & Enable** (or open **Accounts & Setup** to add/switch labeled OAuth accounts or configure a fallback PAT).
  2. Complete sign-in in Chrome; Waystone exchanges the PKCE code, stores tokens encrypted on disk, enables the server, and indexes tools automatically.
- **Inspect & Test** *(Tool Policy, Approval Gate, Playground & Logs)*:
  - Toggle **Safe Mode (Read-Only)** on any server, enable/pause individual tools, or flag tools to require interactive **Human Approval**.
  - Use **Playground** to run any indexed tool directly with prefilled sample JSON, and inspect live `stderr` server output under **Logs**.
- **Custom MCP Servers**: Click **+ Add Custom Server** to add either a single Stdio/HTTP server or paste a full `mcpServers` / `servers` / `context_servers` JSON block.

### 4. 🖱️ Using Desktop Pilot (Built-In Computer Use)

1. Open **Catalog** (or **Browse Plugins**) and flip **Enable** ON for **Desktop Pilot** — it runs natively inside Waystone with zero external dependencies or setup.
2. *(Optional)* Open Desktop Pilot's inspector drawer to toggle **Safe Mode (Read-Only)** (observation tools + `annotate_screen` Guide Mode only), toggle **Allow Global Physical Input & Shortcuts** (enabled by default for real pointer & keyboard chords), or enable the deterministic safety gate (`WAYSTONE_DESKTOP_SAFETY_GATE=1`, off by default).
3. Ask any connected AI client to inspect or automate a desktop window — the agent discovers Desktop Pilot tools via `search_tools` (`plugin: "desktop-pilot"`) and invokes them through `call_tool`.

### 5. 🔐 Google Workspace MCP Setup (Through Chrome)

All **9 Google Workspace servers** (`/mcp/v1`) work out of the box via Waystone's PKCE OAuth relay and support **Stateless HTTP Form Elicitation (`2026-07-28`)** *(tokens stay encrypted locally — zero Client Secret required)*:

1. Flip **Enable** on any Google Workspace server (or click **Sign in with Chrome**).
2. Approve the requested permissions in Google Chrome — on the first sign-in, click **Advanced → Go to Waystone (unsafe)** to proceed.
3. *(Optional BYO GCP Project)* Open **Accounts & Setup** to override with your own Google Cloud OAuth 2.0 Client ID & Client Secret (or paste `client_secret_*.json` directly — shared across all 9 Workspace servers).

> **Note on Google OAuth Verification & 100-User Cap:** Waystone's default Google OAuth client is published **In Production** (so refresh tokens do not expire every 7 days) as an **unverified app** with Google's standard **100-user cap** for restricted scopes (Gmail, full Drive search, Chat history). Google requires an annual third-party **ADA-CASA security assessment (~$540+/year)** to lift the warning screen and 100-user cap — even for local open-source desktop apps. If the 100-user cap is reached (or you prefer your own quota), simply paste your own free Google Cloud OAuth Client ID/Secret in **Accounts & Setup** (tip: click **Publish App** in your personal Cloud Console so tokens don't expire every 7 days). Community donations via [Buy Me a Coffee](https://buymeacoffee.com/prism6) or [PayPal](https://paypal.me/wongkwan) help fund the annual ADA-CASA verification for everyone!

### 6. 📚 Skills Catalog (**Skills** Tab)

- **Built-in External Skills**: Ships **36 curated upstream `SKILL.md` playbooks**, including all **15 official Firebase Agent Skills** (`extension-to-functions-codebase`, `firebase-ai-logic-basics`, `firebase-analytics`, `firebase-app-hosting-basics`, `firebase-auth-basics`, `firebase-basics`, `firebase-crashlytics`, `firebase-data-connect`, `firebase-firestore`, `firebase-hosting-basics`, `firebase-remote-config-basics`, `firebase-security-rules-auditor`, `firebase-ssr`, `firestore-rules-creation`, `xcode-project-setup`), alongside `cloudflare`, `github`, `microsoft/playwright-cli`, `anthropics`, `stripe`, `googleworkspace/cli`, `figma`, `mongodb`, `ChromeDevTools`, `atlassian`, and `google-gemini`.
- **Add Custom Skill by Link**: Paste `owner/repo`, a GitHub/GitLab tree/file/blob URL, raw `SKILL.md` URL, or JSON skill catalog URL with live progress tracking.
- **Watched Folders & Automatic Multi-Agent Projection**: Toggle any skill **Enabled / Disabled** to automatically project (or cleanly remove) its `SKILL.md` across all present AI agent folders while also exposing it via MCP `prompts/*` and `resources/*` without touching unmanaged files.

---

## ⚙️ Settings & Data Storage

By default, all mutable state lives in **`%APPDATA%\Waystone\`** on Windows, **`~/Library/Application Support/Waystone/`** on macOS, or **`~/.config/Waystone/`** (`$XDG_CONFIG_HOME/Waystone/`) on Linux:

| File / Folder | Purpose |
| :--- | :--- |
| `config.toml` | Port (`18964`), language (`en` / `zh-HK`), theme, tray/startup & approval preferences, enabled plugins, linked skill URLs, watched folders, client prefs |
| `waystone.db` | SQLite FTS5 / metadata database for cached MCP tool schemas, Skills, projections, and gateway audit logs |
| `secrets.bin` | Encrypted OAuth tokens, client secrets, PATs, and server environment variables (**Windows DPAPI** on Windows; **macOS Keychain + AES-256-GCM** on macOS; **Linux Secret Service + AES-256-GCM** on Linux) |
| `plugins/` | Cached external `SKILL.md` snapshots per catalog server |
| `linked-skills/` | Synced custom skill repositories and sidecar files |
| `logs/YYYY_MM_DD.log` | Same-day debug log (e.g. `logs/2026_12_10.log`); previous days' log files are automatically deleted |
| `data_dir.txt` *(in default app data dir)* | Pointer file created when you choose a custom Data Directory in the **Settings** tab |

You can change the Data Directory in **Settings**, or override it per-process with the `WAYSTONE_DATA_DIR` environment variable.

---

## 💻 CLI Modes, Gateway Meta-Tools & REST API

### CLI Modes

*(Use `waystone.exe` on Windows or `/Applications/Waystone.app/Contents/MacOS/waystone` / `waystone` on macOS.)*

- `waystone` — Launch GUI + System Tray / Menu Bar + Streamable HTTP & Skill Gateway (`http://127.0.0.1:18964`).
- `waystone --minimized` — Start minimized in the system tray / menu bar (used by Login Startup registration).
- `waystone --port <PORT>` — Override the listening localhost port.
- `waystone daemon` — Run the HTTP MCP (`/mcp`) and Skill Gateway headlessly without GUI.
- `waystone stdio` — Lightweight stdio JSON-RPC bridge for AI clients that require stdio transport (auto-starts daemon if not running).
- `waystone sync-routers` — Refresh Waystone router skills on connected AI clients.

### MCP Gateway Endpoints (`POST /mcp` or `stdio`)

- **Discovery & Execution Meta-Tools (5, Always Allowed)**: `search_tools` *(discovers both MCP tools and Skills)*, `call_tool`, `load_skill`, `add_tool`, `remove_tool`
- **Skill Channels**: `prompts/list`, `prompts/get`, `resources/list`, `resources/read` (including sidecar files), and `skills/list` / `skills/get` / `resources/directory/read` (`io.modelcontextprotocol/skills`)

### Skill Gateway REST API (`http://127.0.0.1:18964/api/skills...`)

- `GET /api/skills` — Hybrid search, filter (`owner`, `category`, `tags`, `available`), sort (`name` / `usage`), paginate
- `GET /api/skills/{qualifiedName}` — Full skill detail and files
- `GET /api/skills/stats` — Catalog totals and usage analytics
- `GET /api/skills/owners` — Distinct skill owners with counts
- `POST /api/skills/metadata` — Batch metadata lookup (1–100 deduplicated names)
- `GET /api/skills/facets` — Tag, category, and owner facet counts across the filtered catalog

---

## 🛠️ Troubleshooting

- **macOS says "Waystone is damaged" or Gatekeeper blocks opening**: The release `.dmg` is ad-hoc signed. Run `xattr -cr /Applications/Waystone.app` in Terminal or **Right-click → Open**.
- **Stdio server fails on first enable (`npx` / `uvx`)**: Ensure [Node.js 20+](https://nodejs.org/) or [`uv`](https://docs.astral.sh/uv/) is installed. Waystone isolates `npx` in a neutral working directory so stale home-folder `node_modules` packages (such as old `firebase-tools`) cannot shadow `@latest`, and on macOS it automatically searches Homebrew (`/opt/homebrew/bin`), `nvm`, `volta`, `asdf`, and `mise` shims. On Windows, if an interrupted `npx` install left a stale folder in `%LOCALAPPDATA%\npm-cache\_npx`, delete it and click **Refresh Tools**.
- **Playwright opens no browser yet**: Enabling **Playwright** indexes tools (`browser_*`); Chromium only launches when an AI agent or Playground calls a browser tool.
- **Port `18964` already in use**: Change the gateway port in **Settings** (or pass `--port <PORT>`).

---

## 🌐 MCP Directories

Waystone is listed on public MCP registries:

- **[mcpservers.org](https://mcpservers.org/servers/paulwongkwan/waystone)** — [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/paulwongkwan/waystone)
- **[Glama MCP Registry](https://glama.ai/mcp/servers/paulwongkwan/Waystone)** — Browse Waystone's metadata, quality checks, and inspect MCP servers online with [Glama MCP Inspector](https://glama.ai/mcp/inspector).

<a href="https://glama.ai/mcp/servers/paulwongkwan/Waystone">
  <img width="380" height="200" src="https://glama.ai/mcp/servers/paulwongkwan/Waystone/badge" alt="Waystone MCP server" />
</a>

---

## 📄 License

MIT — see [LICENSE](LICENSE).
