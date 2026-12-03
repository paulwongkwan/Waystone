# Waystone

[English](README.md) | [繁體中文（香港）](README.zh-HK.md)

**Slim, Native Windows Skill & MCP Gateway in Pure Rust** *(No Docker, No WSL, No WebView2)*

Waystone gives Windows AI coding agents a single, lightweight discovery gateway for **Model Context Protocol (MCP) tools** and **Agent Skills (`SKILL.md`)** without flooding your agent's context window or keeping dozens of idle Node.js / Python background processes running.

---

## Highlights

- **Native Windows Fluent UI & System Tray** *(Slint Software Renderer + Win32 Tray)*:
  - Runs natively on Windows 10/11 (~15–28 MB RAM with window open, ~4–8 MB minimized to tray).
  - Supports **English** and **繁體中文（香港）**, plus **Dark / Light** theme and **Minimize to Tray** / **Start with Windows** in Settings.
  - Auto-dismissing status toast notifications (4s info, 8s error, 15s background actions) with manual dismiss.
- **45 Curated Official MCP Servers (Zero Docker)**:
  - **4 Built-in Rust servers** (zero extra runtime/RAM): `filesystem`, `fetch`, `time`, `windows-diagnostics`.
  - **8 Local `npx` / `uvx` stdio servers** (lazy-spawned on first `call_tool`, auto-reaped after idle timeout, hidden console windows via `CREATE_NO_WINDOW` + Windows Job Object cleanup): `memory`, `sequential-thinking`, `context7`, `playwright`, `git`, `chrome-devtools`, `firebase`, `mongodb-atlas`.
  - **4 No-Auth Remote Streamable HTTP servers**: `cloudflare-docs`, `gemini-api-docs`, `anthropic-docs`, `deepwiki`.
  - **1 Bearer PAT Remote server**: `github`.
  - **19 Remote OAuth 2.1 + Dynamic Client Registration (DCR) servers**: `linear`, `notion`, `sentry`, `cloudflare`, `stripe`, `figma`, `supabase`, `netlify`, `gitlab`, `atlassian`, `vercel`, `clickup`, `intercom`, `posthog`, `paypal`, `square`, `neon`, `prisma`, `webflow`.
  - **9 Google Workspace Remote OAuth servers**: `google-gmail`, `google-drive`, `google-docs`, `google-sheets`, `google-slides`, `google-calendar`, `google-chat`, `google-tasks`, `google-people`.
- **Auth-Before-Enable Gating & Windows DPAPI Vault**:
  - Prevents enabling unauthenticated OAuth or credential-required servers until signed in or configured.
  - Supports RFC 9728 / RFC 8414 / RFC 7591 OAuth 2.1 + PKCE `S256` with Chrome sign-in and Windows DPAPI (`CryptProtectData`) encrypted token storage in `secrets.bin`.
- **31 Verified External Skills + Custom Skill Links & AI Client Projection**:
  - Default skills link directly to verified upstream official `SKILL.md` sources (GitHub raw / upstream repos).
  - Add custom skills by link (`owner/repo`, GitHub/GitLab URL, raw `SKILL.md`, or JSON catalog) with live sync progress.
  - Expose active skills to AI clients via MCP `prompts/list` + `prompts/get`, `resources/list` + `resources/read` (including sidecar files), `io.modelcontextprotocol/skills` (`skills/list`, `skills/get`, `resources/directory/read`), REST API (`/api/skills/...`), or opt-in file projection to **Claude Code** (`~/.claude/skills/`), **Antigravity** (`~/.gemini/antigravity/skills/`), and **`.agents`** (`~/.agents/skills/`).
- **1-Click AI Client Integration**:
  - Auto-detects **10 Windows AI clients**: Claude Code, Claude Desktop, VS Code, Cursor, Windsurf, Gemini CLI, Antigravity, OpenAI Codex CLI, Cline, and Zed.
  - Toggle ON to atomically inject Waystone (saving a `.waystone.bak` backup); toggle OFF to cleanly remove only Waystone.

---

## Installation

### Option 1: Windows Installer *(Recommended)*

1. Download `Waystone-0.1.0-beta.1-x64-setup.exe` from the [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases) page.
2. Run the installer (per-user install, no Administrator privileges required by default).
3. Optional installer tasks:
   - Create a Desktop shortcut.
   - Start Waystone minimized to system tray on Windows sign-in.
4. Launch **Waystone** from the Start Menu. Uninstalling via Windows **Installed Apps** cleanly removes application shortcuts and startup entry.

### Option 2: Portable ZIP

1. Download `Waystone-0.1.0-beta.1-x64-portable.zip` from [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases).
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
.\scripts\build-installer.ps1 -Version "0.1.0-beta.1"
```

### Runtime Prerequisites (Optional, Per Plugin Type)

| Plugin Type | Prerequisite |
| :--- | :--- |
| Built-in Rust (`filesystem`, `fetch`, `time`, `windows-diagnostics`) | None |
| Node.js stdio servers (`playwright`, `memory`, `sequential-thinking`, `context7`, `chrome-devtools`, `firebase`, `mongodb-atlas`) | [Node.js 20+](https://nodejs.org/) (`npx` in `PATH`) |
| Python `uvx` stdio server (`git`) | [`uv` / `uvx`](https://docs.astral.sh/uv/) (`uvx.exe`) |
| Remote OAuth / Google Workspace | Google Chrome (for OAuth browser sign-in) |

---

## Quick Start Guide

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
- **API Key / Secret Servers** (`github`, `mongodb-atlas`): Flipting **Enable** opens the config drawer asking for the required secret (`GITHUB_PAT`, `MDB_MCP_CONNECTION_STRING`), encrypts it via DPAPI, and enables the server.
- **OAuth 2.1 + DCR Servers** (e.g., `linear`, `notion`, `gitlab`, `figma`, `stripe`, `sentry`, `cloudflare`, `atlassian`, `vercel`, `neon`, `supabase`, `netlify`, etc.):
  1. Flip **Enable** ON — Waystone prompts **Sign in with Chrome & Enable** (or **Configure / Token** to enter a fallback PAT).
  2. Complete sign-in in Chrome; Waystone exchanges the PKCE code, saves tokens in `secrets.bin`, enables the server, and indexes its tools automatically.
- **Custom MCP Servers**: Click **+ Add Custom Server** to add either a single Stdio/HTTP server or paste a full `mcpServers` / `servers` / `context_servers` JSON block.

### 4. Google Workspace MCP Setup (Through Chrome)

All **9 Google Workspace servers** (`google-gmail`, `google-drive`, `google-docs`, `google-sheets`, `google-slides`, `google-calendar`, `google-chat`, `google-tasks`, `google-people`) share **one** OAuth Client ID + Client Secret pair:

1. Flip **Enable** on any Google Workspace server (or click **Setup / Configure**).
2. Click **Open Google Auth Clients in Chrome** (`https://console.cloud.google.com/auth/clients`).
3. Create an OAuth 2.0 Client in your Google Cloud project:
   - Check **"Use this client for an AI-powered agent"** (`is_agentic`).
   - Either select **Desktop app**, or select **Web application** and add Authorized Redirect URI `http://127.0.0.1:47200/oauth/callback`.
   - Ensure the corresponding Google Workspace / Workspace MCP API is enabled in your project and your Google account is listed as a Test User if the OAuth consent screen is in Testing mode.
4. Copy the Client ID & Client Secret (or paste the downloaded `client_secret_*.json` directly into the JSON shortcut box in Waystone) and click **Save & Sign in with Chrome**.
5. Approve the scopes in Chrome *(if in Testing mode, click Advanced -> Go to app)*. Once signed in, the shared Client ID & Secret automatically cover all 9 Workspace servers.

### 5. Skills Catalog (**Skills** Tab)

- **Built-in External Skills**: Waystone ships 31 curated skills sourced from upstream official repositories (Cloudflare, GitHub, Microsoft Playwright, Anthropic, Stripe, Google Workspace CLI, Figma, Supabase, Netlify, Vercel, Sentry, PostHog, Neon, Prisma, MongoDB, Firebase, Context7, Chrome DevTools, Atlassian, Webflow).
- **Add Custom Skill by Link**: Paste any of the following in the **Add Custom Skill by Link** bar:
  - GitHub shorthand: `owner/repo`
  - GitHub or GitLab tree / file / blob URL
  - Direct raw `SKILL.md` URL
  - JSON skill catalog URL
  A live progress bar tracks sync progress (`current / total` + updated/unchanged/failed counts).
- **Watched Folders**: Add local directories containing `SKILL.md` folders for live file watching.
- **AI Agent Interaction**:
  - Toggle **Active (Prompts & Resources)** ON/OFF per skill to control visibility on `/mcp`.
  - Click **Claude Code**, **Antigravity**, or **`.agents`** projection chips to copy/remove Waystone-managed skill directories (`~/.claude/skills/`, `~/.gemini/antigravity/skills/`, `~/.agents/skills/`) cleanly without overwriting unmanaged user files.

---

## Settings & Data Storage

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

## CLI Modes, Gateway Meta-Tools & REST API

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

## Troubleshooting

- **Stdio server fails on first enable (`npx` / `uvx`)**: Ensure [Node.js 20+](https://nodejs.org/) or [`uv`](https://docs.astral.sh/uv/) is installed. If an earlier interrupted `npx` download left a broken cache directory in `%LOCALAPPDATA%\npm-cache\_npx`, clear that stale `_npx` subfolder and click **Refresh Tools**.
- **Playwright opens no browser yet**: Enabling **Playwright** indexes tools (`browser_*`); Chromium only launches when an AI agent calls a browser tool.
- **"Google hasn't verified this app" during Workspace OAuth**: Expected when your Google Cloud OAuth consent screen is in **Testing** mode—click **Advanced -> Go to \<App Name\> (unsafe)** with your test user account.
- **Port `47200` already in use**: Change the gateway port in **Settings** (or pass `--port <PORT>`).

---

## License

MIT — see [Cargo.toml](Cargo.toml).
