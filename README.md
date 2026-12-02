# Waystone

**Slim, Native Windows Skill & MCP Gateway in Pure Rust** (No Docker, No WSL, No WebView2).

Waystone gives Windows AI agents a single, ultra-lightweight discovery gateway for **MCP tools** and **Agent Skills (`SKILL.md`)** without bloating the agent's context window or running dozens of idle Node/Python processes.

## Highlights

- **Native Windows Fluent GUI (Slint Software Renderer + Win32 System Tray)**: Runs natively on Windows with a tiny memory footprint (~15–28 MB with GUI open, ~4–8 MB minimized to tray).
- **AI Agent Auto-Detection & Toggle Injection**: Detects Claude Code, Claude Desktop, VS Code (Copilot MCP), Cursor, Windsurf, Gemini CLI, Antigravity, OpenAI Codex CLI, Cline, and Zed. Toggle ON to atomically inject Waystone (with `.waystone.bak` backup); toggle OFF to cleanly remove only Waystone.
- **Docker-MCP-Toolkit-Style Plugins (Zero Docker, 24 Default Plugins)**:
  - **Built-in Rust plugins** (0 extra RAM): `filesystem`, `fetch`, `time`, `windows-diagnostics`
  - **Local `npx` / `uvx` stdio plugins** (lazy-spawned on `call_tool` and auto-reaped when idle; hidden windows via `CREATE_NO_WINDOW` + Windows Job Object cleanup): `memory`, `sequential-thinking`, `context7`, `playwright`, `git`, `chrome-devtools`, `firebase`, `mongodb-atlas`
  - **Remote Streamable HTTP + OAuth 2.1 plugins** (including Antigravity official/partner MCPs): `cloudflare-docs`, `github`, `linear`, `notion`, `sentry`, `cloudflare`, `stripe`, `figma`, `canva`, `supabase`, `netlify`, `gemini-api-docs`
  - Each default plugin ships with bundled `SKILL.md` playbooks (`waystone/*` & `antigravity/*`).
- **Chrome OAuth 2.1 + Windows DPAPI Vault**: Supports RFC 9728 / RFC 8414 / RFC 7591 + PKCE `S256` with one-click **"Sign in with Chrome"** from the GUI and DPAPI (`CryptProtectData`) encrypted token storage.
- **MCP Gateway Discovery Meta-Tools (Local Stdio Only — `waystone.exe stdio`)**:
  - `search_tools` — Hybrid BM25 + prefix + trigram discovery across cached tool schemas without loading all tools into context.
  - `call_tool` — Routes `<plugin>__<tool>` (with collision shielding) to built-in, lazy-spawned stdio, or remote OAuth MCP servers.
  - `search_skills` & `get_skill` — Progressive-disclosure skill discovery and on-demand `SKILL.md` retrieval.
- **Skill Gateway REST API (`http://127.0.0.1:47200/api/skills...`)**:
  - `GET /api/skills` — Search, filter, sort (`name` or `usage`), paginate (filter before pagination, deterministic tie-breakers, freshness).
  - `GET /api/skills/{qualifiedName}` — Resolve exact skill detail metadata & optional `SKILL.md` content.
  - `GET /api/skills/stats` — Catalog statistics & usage metrics.
  - `GET /api/skills/owners` — Distinct owners with counts & usage.
  - `POST /api/skills/metadata` — Batch metadata lookup for 1–100 deduplicated names (omits files & analytics, includes freshness).
  - `GET /api/skills/facets` — Tag/category/owner counts and `uncategorized_count` across the full filtered catalog (OR for repeated tags, AND for other filters).

## Build & Run (Windows)

```powershell
cargo test --workspace
cargo build --release
.\target\release\waystone.exe
```

CLI modes:
- `waystone.exe` — Launches the native Windows GUI + System Tray + Skill Gateway (`127.0.0.1:47200`).
- `waystone.exe daemon` — Runs the shared background gateway & internal IPC headlessly.
- `waystone.exe stdio` — Ultra-slim stdio JSON-RPC bridge used by local AI agents (auto-starts daemon if needed).
