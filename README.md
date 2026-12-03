<div align="center">

<img src="assets/icon.png" width="88" height="88" alt="Waystone Logo" />

# Waystone

**Slim, Native Windows Skill & MCP Gateway in Pure Rust**  
*(No Docker · No WSL · No WebView2)*

[English](README.md) · [繁體中文（香港）](README.zh-HK.md)

[![Beta Release](https://img.shields.io/badge/release-v0.1.0--beta.2-2563EB?style=for-the-badge&logo=github)](https://github.com/paulwongkwan/Waystone/releases/tag/v0.1.0-beta.2)
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D4?style=for-the-badge&logo=windows)](https://github.com/paulwongkwan/Waystone/releases)
[![Built with Rust](https://img.shields.io/badge/Rust-Slint%20Fluent-F97316?style=for-the-badge&logo=rust)](Cargo.toml)
[![MCP Servers](https://img.shields.io/badge/MCP%20Catalog-46%20Servers-10B981?style=for-the-badge)](#-46-official-mcp-servers-with-official-icons)
[![External Skills](https://img.shields.io/badge/Skills-31%20External%20Playbooks-8B5CF6?style=for-the-badge)](#-5-skills-catalog-skills-tab)
[![License: MIT](https://img.shields.io/badge/License-MIT-64748B?style=for-the-badge)](Cargo.toml)

</div>

Waystone gives Windows AI coding agents a single, lightweight discovery gateway for **Model Context Protocol (MCP) tools** and **Agent Skills (`SKILL.md`)** without flooding your agent's context window or keeping dozens of idle Node.js / Python background processes running.

---

## 🖼️ Interface Showcase

<p align="center">
  <img src="assets/screenshots/catalog-en-dark.png" alt="Waystone Dark Mode — English Catalog" width="92%" />
  <br />
  <sub><b>Dark Theme (English)</b> — 46 official MCP servers, instant search, category filters, and live Gateway status (~20 MB RAM).</sub>
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/catalog-en-light.png" alt="Waystone Light Mode — English Catalog" width="100%" />
      <br />
      <sub><b>Light Theme (English)</b> — Fluent light palette persisted in <code>config.toml</code>.</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/catalog-zh-hk.png" alt="Waystone Traditional Chinese Hong Kong Catalog" width="100%" />
      <br />
      <sub><b>繁體中文（香港）</b> — Full Traditional Chinese UI across Settings, Catalog, Clients, Skills, and System Tray.</sub>
    </td>
  </tr>
</table>

---

## 🏗️ How Waystone Works

```mermaid
flowchart LR
    subgraph Clients["10 Supported Windows AI Clients"]
        CC["Claude Code / Desktop"]
        VSC["VS Code / Cursor / Windsurf"]
        GEM["Gemini CLI / Antigravity"]
        OT["Codex CLI / Cline / Zed"]
    end

    subgraph GW["Waystone Gateway (127.0.0.1:47200/mcp & stdio)"]
        DISC["search_tools & search_skills<br/>(BM25 + SQLite FTS5)"]
        AUTH["Chrome OAuth 2.1 + PKCE<br/>Windows DPAPI Secrets Vault"]
        PROJ["AI Client Skill Projection<br/>(~/.claude, ~/.gemini/antigravity, ~/.agents)"]
    end

    subgraph Servers["46 Official MCP Servers + 31 External Skills"]
        BI["Built-in Rust (4)<br/>filesystem · fetch · time · windows-diagnostics"]
        ST["Lazy npx / uvx Stdio (8)<br/>Spawned on call_tool, idle-reaped"]
        OA["Remote HTTP & OAuth 2.1 (25)<br/>Docs · GitHub · GitLab · Stripe · Linear..."]
        GWSP["Google Workspace OAuth (9)<br/>Gmail · Drive · Docs · Sheets · Calendar..."]
    end

    Clients -->|"Single MCP Endpoint"| GW
    GW --> Servers
    PROJ -.->|"Opt-in SKILL.md sync"| Clients
```

---

## ✨ Highlights

- 🖥️ **Native Windows Fluent UI & System Tray** *(Slint Software Renderer + Win32 Tray)*:
  - Pure Rust native binary (~15–28 MB RAM with window open, ~4–8 MB minimized to tray).
  - Bilingual UI (**English** & **繁體中文（香港）**), **Dark / Light** themes, **Minimize to Tray**, **Start with Windows**, and auto-dismissing status toast notifications (4s info, 8s error, 15s background actions).
- 🧩 **46 Curated Official MCP Servers (Zero Docker)**:
  - **4 Built-in Rust servers** (0 extra RAM), **8 lazy-spawned `npx` / `uvx` stdio servers** (`CREATE_NO_WINDOW` + Windows Job Object cleanup), **4 public no-auth Remote HTTP servers**, **2 secret/key remote servers** (`GitHub`, `Google Developer Knowledge`), **19 OAuth 2.1 + DCR remote servers**, and **9 Google Workspace remote servers** with clickable **Source** links and instant catalog refresh on `mcp-add` / `mcp-remove`.
- 🔐 **Auth-Before-Enable Gating & Windows DPAPI Vault**:
  - Prevents enabling unauthenticated OAuth or secret-required servers until signed in or configured.
  - Supports RFC 9728 / RFC 8414 / RFC 7591 OAuth 2.1 + PKCE `S256` via Google Chrome (plus one-click Google Workspace OAuth sign-in via relay or custom GCP Client override) and encrypts all tokens/secrets with Windows DPAPI (`CryptProtectData`) in `secrets.bin`.
- 📚 **31 Verified External Skills + Custom Links & Client Projection**:
  - Ships verified upstream external `SKILL.md` playbooks (no Waystone-hosted placeholders).
  - Add custom skills by link (`owner/repo`, GitHub/GitLab URL, raw `SKILL.md`, or JSON catalog) with a live progress bar.
  - Expose active skills via MCP `prompts/list` + `prompts/get`, `resources/list` + `resources/read`, `io.modelcontextprotocol/skills` (`skills/list`, `skills/get`, `resources/directory/read`), REST API (`/api/skills/...`), or opt-in file projection to **Claude Code**, **Antigravity**, and **`.agents`**.
- 🔌 **1-Click AI Client Integration**:
  - Auto-detects **10 Windows AI clients** and writes clean atomic configs (with `.waystone.bak` backup).

---

## 🧩 46 Official MCP Servers (With Official Icons)

### Built-in Rust Servers (4) — Zero External Runtime

| Icon | Server | Category | Notes |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/filesystem.svg" width="22" height="22" alt="Filesystem" /> | **Filesystem** (`filesystem`) | Core | Sandboxed local file read/list/search across allowed folders |
| <img src="assets/plugin-icons/fetch.svg" width="22" height="22" alt="Web Fetch" /> | **Web Fetch** (`fetch`) | Web | HTTP/HTTPS fetch with clean HTML-to-Markdown/text conversion |
| <img src="assets/plugin-icons/time.svg" width="22" height="22" alt="Time" /> | **Time & Timezones** (`time`) | Utilities | Current UTC/local clock and IANA timezone conversion |
| <img src="assets/plugin-icons/windows-diagnostics.svg" width="22" height="22" alt="Windows Diagnostics" /> | **Windows Diagnostics** (`windows-diagnostics`) | Windows | Read-only OS/RAM stats, process list, clipboard, and port check |

### Local `npx` / `uvx` Stdio Servers (8) — Lazy-Spawned & Idle-Reaped

| Icon | Server | Runtime | Notes |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/playwright.svg" width="22" height="22" alt="Playwright" /> | **Playwright** (`playwright`) | `npx @playwright/mcp@latest` | Automated Chromium/Edge browser driving & DOM snapshots |
| <img src="assets/plugin-icons/chrome-devtools.svg" width="22" height="22" alt="Chrome DevTools" /> | **Chrome DevTools** (`chrome-devtools`) | `npx chrome-devtools-mcp@latest` | Live Chrome tabs, console logs, network, CSS & Lighthouse |
| <img src="assets/plugin-icons/context7.png" width="22" height="22" alt="Context7" /> | **Context7** (`context7`) | `npx @upstash/context7-mcp` | Up-to-date framework & SDK documentation (optional `CONTEXT7_API_KEY`) |
| <img src="assets/plugin-icons/memory.svg" width="22" height="22" alt="Memory" /> | **Memory Knowledge Graph** (`memory`) | `npx @modelcontextprotocol/server-memory` | Persistent entity/relation knowledge graph (optional `MEMORY_FILE_PATH`) |
| <img src="assets/plugin-icons/sequential-thinking.svg" width="22" height="22" alt="Sequential Thinking" /> | **Sequential Thinking** (`sequential-thinking`) | `npx @modelcontextprotocol/server-sequential-thinking` | Structured step-by-step reflective reasoning |
| <img src="assets/plugin-icons/git.svg" width="22" height="22" alt="Git" /> | **Git** (`git`) | `uvx mcp-server-git` | Repository status, commit logs, diffs & branches |
| <img src="assets/plugin-icons/firebase.svg" width="22" height="22" alt="Firebase" /> | **Firebase** (`firebase`) | `npx firebase-tools@latest mcp` | Firestore, Auth, Security Rules & Hosting (via Firebase CLI login) |
| <img src="assets/plugin-icons/mongodb-atlas.svg" width="22" height="22" alt="MongoDB Atlas" /> | **MongoDB Atlas** (`mongodb-atlas`) | `npx mongodb-mcp-server@latest` | Collections, schemas & queries (`MDB_MCP_CONNECTION_STRING` required) |

### Public No-Auth Remote HTTP Servers (4)

| Icon | Server | Category | Endpoint |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/cloudflare-docs.svg" width="22" height="22" alt="Cloudflare Docs" /> | **Cloudflare Docs** (`cloudflare-docs`) | Docs | `https://docs.mcp.cloudflare.com/mcp` |
| <img src="assets/plugin-icons/gemini-api-docs.svg" width="22" height="22" alt="Gemini API Docs" /> | **Gemini API Docs** (`gemini-api-docs`) | Docs | `https://gemini-api-docs-mcp.dev` |
| <img src="assets/plugin-icons/anthropic-docs.svg" width="22" height="22" alt="Anthropic Docs" /> | **Anthropic Docs** (`anthropic-docs`) | Docs | `https://platform.claude.com/docs/mcp` |
| <img src="assets/plugin-icons/deepwiki.svg" width="22" height="22" alt="DeepWiki" /> | **DeepWiki** (`deepwiki`) | Docs | `https://mcp.deepwiki.com/mcp` |

### Remote Authenticated MCP Servers (21) — API Keys, Bearer PAT & OAuth 2.1 + DCR

| Icon | Server | Auth | Category |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/google-developer-knowledge.svg" width="22" height="22" alt="Google Developer Knowledge" /> | **Google Developer Knowledge** (`google-developer-knowledge`) | Header (`X-Goog-Api-Key`) | Docs |
| <img src="assets/readme-icons/github.svg" width="22" height="22" alt="GitHub" /> | **GitHub** (`github`) | Bearer (`GITHUB_PAT`) | VCS |
| <img src="assets/plugin-icons/gitlab.svg" width="22" height="22" alt="GitLab" /> | **GitLab** (`gitlab`) | OAuth 2.1 + DCR / PAT | VCS |
| <img src="assets/plugin-icons/linear.svg" width="22" height="22" alt="Linear" /> | **Linear** (`linear`) | OAuth 2.1 + DCR / PAT | Productivity |
| <img src="assets/readme-icons/notion.svg" width="22" height="22" alt="Notion" /> | **Notion** (`notion`) | OAuth 2.1 + DCR / PAT | Productivity |
| <img src="assets/plugin-icons/atlassian.svg" width="22" height="22" alt="Atlassian" /> | **Atlassian** (`atlassian`) | OAuth 2.1 + DCR / Token | Productivity |
| <img src="assets/plugin-icons/clickup.svg" width="22" height="22" alt="ClickUp" /> | **ClickUp** (`clickup`) | OAuth 2.1 + DCR / PAT | Productivity |
| <img src="assets/plugin-icons/sentry.svg" width="22" height="22" alt="Sentry" /> | **Sentry** (`sentry`) | OAuth 2.1 + DCR / PAT | Observability |
| <img src="assets/plugin-icons/posthog.svg" width="22" height="22" alt="PostHog" /> | **PostHog** (`posthog`) | OAuth 2.1 + DCR / Key | Observability |
| <img src="assets/plugin-icons/cloudflare.svg" width="22" height="22" alt="Cloudflare" /> | **Cloudflare** (`cloudflare`) | OAuth 2.1 + DCR / PAT | Cloud |
| <img src="assets/plugin-icons/netlify.svg" width="22" height="22" alt="Netlify" /> | **Netlify** (`netlify`) | OAuth 2.1 + DCR / PAT | Cloud |
| <img src="assets/readme-icons/vercel.svg" width="22" height="22" alt="Vercel" /> | **Vercel** (`vercel`) | OAuth 2.1 + DCR / Token | Cloud |
| <img src="assets/plugin-icons/figma.svg" width="22" height="22" alt="Figma" /> | **Figma** (`figma`) | OAuth 2.1 + DCR / PAT | Design |
| <img src="assets/plugin-icons/webflow.svg" width="22" height="22" alt="Webflow" /> | **Webflow** (`webflow`) | OAuth 2.1 + DCR | Design |
| <img src="assets/plugin-icons/supabase.svg" width="22" height="22" alt="Supabase" /> | **Supabase** (`supabase`) | OAuth 2.1 + DCR / PAT | Database |
| <img src="assets/plugin-icons/neon.svg" width="22" height="22" alt="Neon" /> | **Neon** (`neon`) | OAuth 2.1 + DCR / Key | Database |
| <img src="assets/plugin-icons/prisma.svg" width="22" height="22" alt="Prisma" /> | **Prisma** (`prisma`) | OAuth 2.1 + DCR | Database |
| <img src="assets/plugin-icons/stripe.svg" width="22" height="22" alt="Stripe" /> | **Stripe** (`stripe`) | OAuth 2.1 + DCR / PAT | Payments |
| <img src="assets/plugin-icons/paypal.svg" width="22" height="22" alt="PayPal" /> | **PayPal** (`paypal`) | OAuth 2.1 + DCR | Payments |
| <img src="assets/readme-icons/square.svg" width="22" height="22" alt="Square" /> | **Square** (`square`) | OAuth 2.1 + DCR | Payments |
| <img src="assets/plugin-icons/intercom.svg" width="22" height="22" alt="Intercom" /> | **Intercom** (`intercom`) | OAuth 2.1 + DCR / Token | Support |

### Google Workspace Official Remote MCP Servers (9) — 1-Click Chrome OAuth

| Icon | Server | Service | Endpoint |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/google-gmail.svg" width="22" height="22" alt="Gmail" /> | **Gmail** (`google-gmail`) | Search, read, label & draft emails | `gmailmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-drive.svg" width="22" height="22" alt="Google Drive" /> | **Google Drive** (`google-drive`) | Search files, metadata & folders | `drivemcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-docs.svg" width="22" height="22" alt="Google Docs" /> | **Google Docs** (`google-docs`) | Read, create & edit documents | `docsmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-sheets.svg" width="22" height="22" alt="Google Sheets" /> | **Google Sheets** (`google-sheets`) | Read ranges, update cells & append rows | `sheetsmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-slides.svg" width="22" height="22" alt="Google Slides" /> | **Google Slides** (`google-slides`) | Inspect slides, speaker notes & edits | `slidesmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-calendar.svg" width="22" height="22" alt="Google Calendar" /> | **Google Calendar** (`google-calendar`) | Free/busy checks, events & scheduling | `calendarmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-chat.svg" width="22" height="22" alt="Google Chat" /> | **Google Chat** (`google-chat`) | Spaces, threads, memberships & messages | `chatmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-tasks.svg" width="22" height="22" alt="Google Tasks" /> | **Google Tasks** (`google-tasks`) | Task lists, due dates & action items | `tasksmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-people.svg" width="22" height="22" alt="Google People" /> | **Google People** (`google-people`) | Directory profiles & read-only contacts | `people.googleapis.com/mcp/v1` |

*Plus unlimited custom Stdio or Streamable HTTP MCP servers via **+ Add Custom Server** (single entry or pasted `mcpServers` JSON), with delete buttons on custom servers and live Catalog / My Catalog sync when agents call `mcp-add` or `mcp-remove`.*

---

## 📦 Installation

### Option 1: Windows Installer *(Recommended)*

1. Download **`Waystone-0.1.0-beta.2-x64-setup.exe`** from [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v0.1.0-beta.2).
2. Run the installer (per-user install, no Administrator privileges required by default).
3. Optional installer tasks:
   - Create a Desktop shortcut.
   - Start Waystone minimized to system tray on Windows sign-in.
4. Launch **Waystone** from the Start Menu. Uninstalling via Windows **Installed Apps** cleanly removes application shortcuts and startup entry.

### Option 2: Portable ZIP

1. Download **`Waystone-0.1.0-beta.2-x64-portable.zip`** from [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v0.1.0-beta.2).
2. Extract to any folder (e.g., `D:\Tools\Waystone\`).
3. Run `waystone.exe`. Settings and databases still live cleanly in `%APPDATA%\Waystone\` (or your custom Data Directory).

### Option 3: Build from Source (Windows)

**Build requirements**:
- Rust toolchain (`rustup` / `cargo` 1.80+) with MSVC build tools
- Optional (for creating the `.exe` installer): [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`ISCC.exe`)

```powershell
cargo test --workspace
cargo build --release
.\target\release\waystone.exe
```

To build both the Windows installer (`.exe`) and portable archive (`.zip`):

```powershell
.\scripts\build-installer.ps1 -Version "0.1.0-beta.2"
```

### Runtime Prerequisites *(Optional, Per Plugin Type)*

| Plugin Type | Prerequisite |
| :--- | :--- |
| Built-in Rust (`filesystem`, `fetch`, `time`, `windows-diagnostics`) | None |
| Node.js stdio servers (`playwright`, `memory`, `sequential-thinking`, `context7`, `chrome-devtools`, `firebase`, `mongodb-atlas`) | [Node.js 20+](https://nodejs.org/) (`npx` in `PATH`) |
| Python `uvx` stdio server (`git`) | [`uv` / `uvx`](https://docs.astral.sh/uv/) (`uvx.exe`) |
| Remote OAuth / Google Workspace | Google Chrome (for OAuth browser sign-in) |

---

## 🚀 Quick Start Guide

### 1. Launch & System Tray

- Opening `waystone.exe` launches the GUI, system tray icon, and local MCP & Skill gateway at `http://127.0.0.1:47200/mcp`.
- Closing the window when **Minimize to Tray** is enabled keeps Waystone running in the notification area (~4–8 MB RAM). Double-click the tray icon or run `waystone.exe` again to restore and focus the existing window.
- Right-click the tray icon to jump straight to any tab (**Catalog**, **My Catalog**, **Clients**, **Skills**, **Gateway**, **Settings**), toggle **Start with Windows**, or **Quit**.

### 2. Connect Your AI Clients (**Clients** Tab)

Waystone scans your user profile and `%APPDATA%` for installed AI clients:

| Client | Config File Written | Key |
| :--- | :--- | :--- |
| **Claude Code** | `%USERPROFILE%\.claude.json` | `mcpServers` |
| **Claude Desktop** | `%APPDATA%\Claude\claude_desktop_config.json` | `mcpServers` |
| **VS Code** | `%APPDATA%\Code\User\mcp.json` | `servers` |
| **Cursor** | `%USERPROFILE%\.cursor\mcp.json` | `mcpServers` |
| **Windsurf** | `%USERPROFILE%\.codeium\windsurf\mcp_config.json` | `mcpServers` |
| **Gemini CLI** | `%USERPROFILE%\.gemini\settings.json` | `mcpServers` |
| **Antigravity** | `%USERPROFILE%\.gemini\config\mcp_config.json` | `mcpServers` |
| **OpenAI Codex CLI** | `%USERPROFILE%\.codex\config.toml` | `mcp_servers` |
| **Cline** | `%APPDATA%\Code\User\globalStorage\saoudrizwan.claude-dev\settings\cline_mcp_settings.json` | `mcpServers` |
| **Zed** | `%APPDATA%\Zed\settings.json` | `context_servers` |

For each detected client, choose **Streamable HTTP** (`http://127.0.0.1:47200/mcp`, default) or **Stdio** (`waystone.exe stdio`), optionally enable **Install Router Skill**, and toggle **Connected** ON.

### 3. Enable & Configure MCP Servers (**Catalog** & **My Catalog** Tabs)

- **No-Auth Servers** *(Built-in, `npx`/`uvx` without required key, and public docs HTTP)*: Flip **Enable** ON to immediately index tools.
- **API Key / Secret Servers** (`github`, `mongodb-atlas`): Flipping **Enable** opens the config drawer asking for the required secret (`GITHUB_PAT`, `MDB_MCP_CONNECTION_STRING`), encrypts it via DPAPI, and enables the server.
- **OAuth 2.1 + DCR Servers** (`linear`, `notion`, `gitlab`, `figma`, `stripe`, `sentry`, `cloudflare`, `atlassian`, `vercel`, `neon`, `supabase`, `netlify`, etc.):
  1. Flip **Enable** ON — Waystone prompts **Sign in with Chrome & Enable** (or **Configure / Token** to enter a fallback PAT).
  2. Complete sign-in in Chrome; Waystone exchanges the PKCE code, saves tokens in `secrets.bin`, enables the server, and indexes its tools automatically.
- **Custom MCP Servers**: Click **+ Add Custom Server** to add either a single Stdio/HTTP server or paste a full `mcpServers` / `servers` / `context_servers` JSON block.

### 4. 🔐 Google Workspace MCP Setup (Through Chrome)

All **9 Google Workspace servers** work out of the box via Waystone's stateless PKCE OAuth relay (tokens stay encrypted locally in Windows DPAPI — zero Client Secret required):

1. Flip **Enable** on any Google Workspace server (or click **Sign in with Chrome**).
2. Approve the requested permissions in Google Chrome *(until full Google app verification is completed, click **Advanced → Go to Waystone (unsafe)** to proceed)*.
3. *(Optional BYO GCP Project)* Open **Configure** to override with your own Google Cloud OAuth 2.0 Client ID & Client Secret (or paste `client_secret_*.json` directly — shared across all 9 Workspace servers).

### 5. 📚 Skills Catalog (**Skills** Tab)

- **Built-in External Skills**: Waystone ships 31 curated skills sourced from upstream official repositories (`cloudflare`, `github`, `microsoft/playwright-cli`, `anthropics`, `stripe`, `googleworkspace/cli`, `figma`, `supabase`, `netlify`, `vercel-labs`, `getsentry`, `PostHog`, `neondatabase`, `prisma`, `mongodb`, `firebase`, `upstash/context7`, `ChromeDevTools`, `atlassian`, `google-gemini`, `webflow`).
- **Add Custom Skill by Link**: Paste any of the following in the **Add Custom Skill by Link** bar:
  - GitHub shorthand: `owner/repo`
  - GitHub or GitLab tree / file / blob URL
  - Direct raw `SKILL.md` URL
  - JSON skill catalog URL  
  A live progress bar tracks sync progress (`current / total` + updated/unchanged/failed counts).
- **Watched Folders**: Add local directories containing `SKILL.md` folders for live file watching.
- **AI Agent Interaction & Projection**:
  - Toggle **Active (Prompts & Resources)** ON/OFF per skill to control visibility on `/mcp`.
  - Click **Claude Code**, **Antigravity**, or **`.agents`** projection chips to copy/remove Waystone-managed skill directories (`~/.claude/skills/`, `~/.gemini/antigravity/skills/`, `~/.agents/skills/`) cleanly without overwriting unmanaged user files.

---

## ⚙️ Settings & Data Storage

By default, all mutable state lives in **`%APPDATA%\Waystone\`**:

| File / Folder | Purpose |
| :--- | :--- |
| `config.toml` | Port (`47200`), language (`en` / `zh-HK`), theme, tray/startup preferences, enabled plugins, linked skill URLs, watched folders, client prefs |
| `waystone.db` | SQLite FTS5 / metadata database for cached MCP tool schemas, Skills, projections, and gateway audit logs |
| `secrets.bin` | Windows DPAPI (`CryptProtectData`) encrypted OAuth tokens, client secrets, PATs, and server environment variables |
| `plugins\` | Cached external `SKILL.md` snapshots per catalog server |
| `linked-skills\` | Synced custom skill repositories and sidecar files |
| `data_dir.txt` *(in default AppData)* | Pointer file created when you choose a custom Data Directory in the **Settings** tab |

You can change the Data Directory in **Settings**, or override it per-process with the `WAYSTONE_DATA_DIR` environment variable.

---

## 💻 CLI Modes, Gateway Meta-Tools & REST API

### CLI Modes

- `waystone.exe` — Launch GUI + System Tray + Streamable HTTP & Skill Gateway (`http://127.0.0.1:47200`).
- `waystone.exe --minimized` — Start minimized in the system tray (used by Startup registration).
- `waystone.exe --port <PORT>` — Override the listening localhost port.
- `waystone.exe daemon` — Run the HTTP MCP (`/mcp`) and Skill Gateway headlessly without GUI.
- `waystone.exe stdio` — Lightweight stdio JSON-RPC bridge for AI clients that require stdio transport (auto-starts daemon if not running).
- `waystone.exe sync-routers` — Refresh Waystone router skills on connected AI clients.

### MCP Gateway Endpoints (`POST /mcp` or `stdio`)

- **Discovery & Execution Meta-Tools**: `search_tools`, `call_tool`, `search_skills`, `get_skill`, `mcp-add`, `mcp-remove`
- **Skill Channels**: `prompts/list`, `prompts/get`, `resources/list`, `resources/read` (including sidecar files), and `skills/list` / `skills/get` / `resources/directory/read` (`io.modelcontextprotocol/skills`)

### Skill Gateway REST API (`http://127.0.0.1:47200/api/skills...`)

- `GET /api/skills` — Hybrid search, filter (`owner`, `category`, `tags`, `available`), sort (`name` / `usage`), paginate
- `GET /api/skills/{qualifiedName}` — Full skill detail and files
- `GET /api/skills/stats` — Catalog totals and usage analytics
- `GET /api/skills/owners` — Distinct skill owners with counts
- `POST /api/skills/metadata` — Batch metadata lookup (1–100 deduplicated names)
- `GET /api/skills/facets` — Tag, category, and owner facet counts across the filtered catalog

---

## 🛠️ Troubleshooting

- **Stdio server fails on first enable (`npx` / `uvx`)**: Ensure [Node.js 20+](https://nodejs.org/) or [`uv`](https://docs.astral.sh/uv/) is installed. If an earlier interrupted `npx` download left a broken cache directory in `%LOCALAPPDATA%\npm-cache\_npx`, clear that stale `_npx` subfolder and click **Refresh Tools**.
- **Playwright opens no browser yet**: Enabling **Playwright** indexes tools (`browser_*`); Chromium only launches when an AI agent calls a browser tool.
- **"Google hasn't verified this app" during Workspace OAuth**: Expected when your Google Cloud OAuth consent screen is in **Testing** mode — click **Advanced → Go to \<App Name\> (unsafe)** with your test user account.
- **Port `47200` already in use**: Change the gateway port in **Settings** (or pass `--port <PORT>`).

---

## 📄 License

MIT — see [Cargo.toml](Cargo.toml).
