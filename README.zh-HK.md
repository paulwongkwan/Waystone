# Waystone

[English](README.md) | [繁體中文（香港）](README.zh-HK.md)

**純 Rust 打造的輕量級 Windows 原生 Skill 及 MCP Gateway** *（毋須 Docker、毋須 WSL、毋須 WebView2）*

Waystone 為 Windows 上的 AI 編程助手提供單一、超輕量的 **Model Context Protocol (MCP) 工具** 及 **Agent Skills (`SKILL.md`)** 探索閘道，避免一次載入過多工具 schema 撐爆 context window，亦毋須長期在背景執行大量閒置的 Node.js / Python 程序。

---

## 核心特色

- **原生 Windows Fluent 介面與系統匣** *（Slint 軟件渲染 + Win32 系統匣）*：
  - 原生執行於 Windows 10/11（開啟視窗約 15–28 MB RAM；縮小至系統匣約 4–8 MB）。
  - 支援 **English** 與 **繁體中文（香港）**、**深色／淺色主題**、**關閉視窗時縮小至系統匣** 及 **開機自動啟動**。
  - 頂部通知橫幅支援自動消失（一般提示 4 秒、錯誤 8 秒、背景進行中 15 秒），亦可隨時手動關閉。
- **45 個官方 MCP 伺服器目錄（免 Docker）**：
  - **4 個內置 Rust 伺服器**（零額外執行環境或記憶體）：`filesystem`、`fetch`、`time`、`windows-diagnostics`。
  - **8 個本機 `npx` / `uvx` stdio 伺服器**（僅於呼叫 `call_tool` 時延遲啟動，閒置自動回收；透過 `CREATE_NO_WINDOW` 隱藏視窗並以 Windows Job Object 自動清理子程序）：`memory`、`sequential-thinking`、`context7`、`playwright`、`git`、`chrome-devtools`、`firebase`、`mongodb-atlas`。
  - **4 個免驗證遠端 Streamable HTTP 伺服器**：`cloudflare-docs`、`gemini-api-docs`、`anthropic-docs`、`deepwiki`。
  - **1 個 Bearer PAT 遠端伺服器**：`github`。
  - **19 個遠端 OAuth 2.1 + Dynamic Client Registration (DCR) 伺服器**：`linear`、`notion`、`sentry`、`cloudflare`、`stripe`、`figma`、`supabase`、`netlify`、`gitlab`、`atlassian`、`vercel`、`clickup`、`intercom`、`posthog`、`paypal`、`square`、`neon`、`prisma`、`webflow`。
  - **9 個 Google Workspace 官方遠端 OAuth 伺服器**：`google-gmail`、`google-drive`、`google-docs`、`google-sheets`、`google-slides`、`google-calendar`、`google-chat`、`google-tasks`、`google-people`。
- **啟用前驗證把關與 Windows DPAPI 加密保險庫**：
  - 需要登入或金鑰的 MCP 伺服器必須完成認證／設定後才會正式啟用。
  - 支援 RFC 9728 / RFC 8414 / RFC 7591 OAuth 2.1 + PKCE `S256`，透過 Google Chrome 登入並使用 Windows DPAPI（`CryptProtectData`）加密儲存憑證於 `secrets.bin`。
- **31 項已驗證外部官方技能 ＋ 自訂連結與用戶端投影**：
  - 內建技能均直接對應各官方上游外部儲存庫的 `SKILL.md`（不依賴 Waystone 佔位檔案）。
  - 支援以 `owner/repo`、GitHub / GitLab 連結、Raw `SKILL.md` 或 JSON 目錄連結匯入自訂技能，並顯示即時同步進度條。
  - 支援以 MCP `prompts/list` + `prompts/get`、`resources/list` + `resources/read`（含附屬檔案）、`io.modelcontextprotocol/skills`（`skills/list`、`skills/get`、`resources/directory/read`）、REST API（`/api/skills/...`），以及一鍵投影至 **Claude Code**（`~/.claude/skills/`）、**Antigravity**（`~/.gemini/antigravity/skills/`）與 **`.agents`**（`~/.agents/skills/`）。
- **一鍵連接本機 AI 用戶端**：
  - 自動偵測 **10 款 Windows AI 開發工具**：Claude Code、Claude Desktop、VS Code、Cursor、Windsurf、Gemini CLI、Antigravity、OpenAI Codex CLI、Cline 及 Zed。
  - 開啟即自動原子化寫入設定（先備份為 `.waystone.bak`）；關閉即只移除 Waystone 項目，保留原有設定。

---

## 安裝方式

### 方法一：使用 Windows 安裝程式 *（建議）*

1. 前往 [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases) 下載 `Waystone-0.1.0-beta.1-x64-setup.exe`。
2. 執行安裝程式（預設為單一使用者安裝，毋須系統管理員權限）。
3. 安裝時可選擇：
   - 建立桌面捷徑。
   - 登入 Windows 時自動於背景系統匣啟動 Waystone。
4. 從「開始」功能表啟動 **Waystone**。如需解除安裝，於 Windows「已安裝的應用程式」解除安裝即可清除捷徑與開機啟動項目。

### 方法二：免安裝便攜版 ZIP

1. 下載 `Waystone-0.1.0-beta.1-x64-portable.zip`。
2. 解壓縮至任意資料夾（例如 `D:\Tools\Waystone\`）。
3. 執行 `waystone.exe`。設定檔與資料庫同樣會儲存於 `%APPDATA%\Waystone\`（或你指定的自訂資料目錄）。

### 方法三：從原始碼建置（Windows）

**建置需求**：
- Rust 工具鏈（`rustup` / `cargo` 1.80+）與 MSVC 建置工具
- 選用（如要編譯 `.exe` 安裝檔）：[Inno Setup 6](https://jrsoftware.org/isinfo.php)（`ISCC.exe`）

```powershell
cargo test --workspace
cargo build --release
.\target\release\waystone.exe
```

建置 Windows 安裝檔（`.exe`）及便攜版（`.zip`）：

```powershell
.\scripts\build-installer.ps1 -Version "0.1.0-beta.1"
```

### 執行期選用前置需求（視乎啟用的 MCP 類型）

| MCP 伺服器類型 | 前置需求 |
| :--- | :--- |
| 內置 Rust（`filesystem`、`fetch`、`time`、`windows-diagnostics`） | 無 |
| Node.js stdio 伺服器（`playwright`、`memory`、`sequential-thinking`、`context7`、`chrome-devtools`、`firebase`、`mongodb-atlas`） | [Node.js 20+](https://nodejs.org/)（`npx` 須在 `PATH` 內） |
| Python `uvx` stdio 伺服器（`git`） | [`uv` / `uvx`](https://docs.astral.sh/uv/)（`uvx.exe`） |
| 遠端 OAuth / Google Workspace | Google Chrome（用於 OAuth 瀏覽器登入） |

---

## 快速上手指南

### 1. 啟動與系統匣操作

- 執行 `waystone.exe` 會同時開啟介面、系統匣圖示及本機閘道 `http://127.0.0.1:47200/mcp`。
- 若於設定啟用了「縮小至系統匣」，關閉主視窗只會縮入右下角通知區域（僅佔約 4–8 MB RAM）；按兩下系統匣圖示或再次執行 `waystone.exe` 會喚回現有視窗。
- 右鍵點擊系統匣圖示可快速切換各頁面（**伺服器目錄**、**我的目錄**、**AI 用戶端**、**技能目錄**、**閘道紀錄**、**設定**）、切換「開機自動啟動」，或「結束」。

### 2. 連接 AI 用戶端（**AI 用戶端** 分頁）

Waystone 會自動掃描以下 10 款用戶端設定檔位置：

| 用戶端 | 設定檔路徑 | JSON / TOML 欄位 |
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

在偵測到的用戶端上選擇 **Streamable HTTP**（`http://127.0.0.1:47200/mcp`，預設）或 **Stdio**（`waystone.exe stdio`），亦可選擇是否安裝「Waystone 路由技能」，再切換「已連接」即可。

### 3. 啟用與設定 MCP 伺服器（**伺服器目錄**／**我的目錄** 分頁）

- **免驗證伺服器** *（內置、無需必填金鑰的 `npx`/`uvx`、公開文件 HTTP）*：直接開啟 **啟用** 開關即可索引工具。
- **金鑰／權杖伺服器**（`github`、`mongodb-atlas`）：點擊 **啟用** 會開啟設定抽屜要求輸入必填金鑰（`GITHUB_PAT` 或 `MDB_MCP_CONNECTION_STRING`），儲存後會經 DPAPI 加密並自動啟用。
- **OAuth 2.1 + DCR 伺服器**（如 `linear`、`notion`、`gitlab`、`figma`、`stripe`、`sentry`、`cloudflare`、`atlassian`、`vercel`、`neon`、`supabase`、`netlify` 等）：
  1. 點擊 **啟用** 後會提示 **使用 Chrome 登入並啟用**（或點「設定指南／權杖」改用後備 PAT）。
  2. 於 Chrome 完成授權後，Waystone 會自動交換 Token、加密寫入 `secrets.bin`、啟用伺服器並索引工具。
- **自訂 MCP 伺服器**：點擊 **+ 新增自訂伺服器**，可填寫單一 Stdio/HTTP 設定或直接貼上 `mcpServers` / `servers` / `context_servers` JSON。

### 4. Google Workspace MCP 設定（透過 Chrome 登入）

所有 **9 個 Google Workspace 伺服器**（Gmail、Drive、Docs、Sheets、Slides、Calendar、Chat、Tasks、People）共用**同一組** OAuth Client ID 與 Client Secret：

1. 點擊任一 Google Workspace 伺服器的 **啟用**（或「設定／配置」）。
2. 點擊 **在 Chrome 開啟 Google OAuth 用戶端頁面**（`https://console.cloud.google.com/auth/clients`）。
3. 於你的 Google Cloud 專案建立 OAuth 2.0 用戶端：
   - 勾選 **「Use this client for an AI-powered agent」**（`is_agentic`）。
   - 選擇 **Desktop app**（桌面應用程式），或選擇 **Web application** 並新增已授權的重新導向 URI：`http://127.0.0.1:47200/oauth/callback`。
   - 確認已在 Google Cloud 專案啟用相應 Workspace / Workspace MCP API；如 OAuth 同意畫面仍處於 Testing 狀態，請將自己的 Google 帳號加入 Test users。
4. 貼上 Client ID 及 Client Secret（或直接把下載的 `client_secret_*.json` 貼入快速輸入框），按 **儲存並使用 Chrome 登入**。
5. 於 Chrome 確認授權 *（Testing 狀態下請點「進階 -> 前往應用程式（不安全）」）*。完成一次後，所有 9 個 Google Workspace 伺服器均會共用該組 OAuth 用戶端設定。

### 5. 技能目錄與 AI 用戶端互動（**技能目錄** 分頁）

- **官方外部技能**：內置 31 個來自各官方上游 GitHub 儲存庫的 `SKILL.md`（Cloudflare、GitHub、Microsoft Playwright、Anthropic、Stripe、Google Workspace CLI、Figma、Supabase、Netlify、Vercel、Sentry、PostHog、Neon、Prisma、MongoDB、Firebase、Context7、Chrome DevTools、Atlassian、Webflow）。
- **以連結新增自訂技能**：在頂部「以連結新增自訂技能」列輸入：
  - `owner/repo` 簡寫
  - GitHub / GitLab tree、blob 或 raw `SKILL.md` 網址
  - JSON 技能目錄網址
  匯入與批量檢查更新時會顯示即時進度條（已完成／總數與更新結果統計）。
- **AI 用戶端互動與投影**：
  - 每項技能可切換 **啟用中（Prompts / Resources）**，控制是否透過 MCP `prompts/list`、`prompts/get`、`resources/list`、`resources/read` 及 `io.modelcontextprotocol/skills` 提供給 AI 代理。
  - 可選擇性點擊 **Claude Code**、**Antigravity** 或 **`.agents`** 按鈕將技能安全投影至各用戶端目錄（`~/.claude/skills/`、`~/.gemini/antigravity/skills/`、`~/.agents/skills/`），並僅管理由 Waystone 建立的技能資料夾，不會覆寫你原有檔案。

---

## 設定與資料儲存位置

預設所有設定與快取均儲存於 **`%APPDATA%\Waystone\`**：

| 檔案／資料夾 | 用途 |
| :--- | :--- |
| `config.toml` | 閘道連接埠（`47200`）、語言（`en` / `zh-HK`）、主題、系統匣及開機啟動選項、已啟用伺服器、技能連結與監看資料夾 |
| `waystone.db` | SQLite FTS5 資料庫，儲存 MCP 工具目錄、技能內容與索引、投影紀錄及閘道調用日誌 |
| `secrets.bin` | 經 Windows DPAPI（`CryptProtectData`）加密的 OAuth Token、Client Secret、PAT 與環境變數金鑰 |
| `plugins\` | 官方外部 `SKILL.md` 本機快取 |
| `linked-skills\` | 透過連結匯入的自訂技能及附屬檔案 |
| `data_dir.txt` *(位於預設 AppData)* | 於 **設定** 頁面自訂資料目錄時寫入的路徑指標檔 |

你亦可隨時於 **設定** 頁面更改資料目錄，或透過 `WAYSTONE_DATA_DIR` 環境變數覆寫（適合多環境或隔離測試）。

---

## CLI 模式、閘道 Meta-Tools 與 REST API

### CLI 執行模式

- `waystone.exe` — 啟動完整 Windows 介面、系統匣與 HTTP/Skill 閘道（`http://127.0.0.1:47200`）。
- `waystone.exe --minimized` — 啟動後直接縮小至系統匣（開機啟動預設參數）。
- `waystone.exe --port <PORT>` — 指定本機監聽連接埠。
- `waystone.exe daemon` — 僅在背景無介面執行 Streamable HTTP (`/mcp`) 與 Skill Gateway。
- `waystone.exe stdio` — 超輕量 stdio JSON-RPC 橋接模式（如閘道尚未啟動會自動喚起背景 daemon）。
- `waystone.exe sync-routers` — 重新同步已連接 AI 用戶端的 Waystone 路由技能。

### MCP 閘道端點（`POST /mcp` 或 `stdio`）

- **工具與技能 Meta-Tools**：`search_tools`、`call_tool`、`search_skills`、`get_skill`、`mcp-add`、`mcp-remove`
- **技能協定通道**：`prompts/list`、`prompts/get`、`resources/list`、`resources/read`（支援附屬檔案）、`skills/list`、`skills/get`、`resources/directory/read`（`io.modelcontextprotocol/skills`）

### Skill Gateway REST API（`http://127.0.0.1:47200/api/skills...`）

- `GET /api/skills` — 混合搜尋、篩選（`owner`、`category`、`tags`、`available`）、排序（`name` / `usage`）與分頁
- `GET /api/skills/{qualifiedName}` — 讀取指定技能詳情與檔案清單
- `GET /api/skills/stats` — 技能總數與使用統計
- `GET /api/skills/owners` — 各作者／組織統計
- `POST /api/skills/metadata` — 批量查詢 1–100 個技能的中繼資料
- `GET /api/skills/facets` — 依目前篩選條件計算分類、標籤與作者分佈

---

## 常見問題排查

- **首次啟用 stdio 伺服器（`npx` / `uvx`）失敗**：請確認已安裝 [Node.js 20+](https://nodejs.org/) 或 [`uv`](https://docs.astral.sh/uv/)。若先前下載 `npx` 套件曾被中斷導致 `%LOCALAPPDATA%\npm-cache\_npx` 殘留損壞快取，刪除該損壞子資料夾後再於 Waystone 按 **重新整理工具** 即可。
- **啟用 Playwright 後未立即開啟瀏覽器**：屬正常現象。啟用時只會向 Waystone 註冊 `browser_*` 工具，實際瀏覽器只會在 AI 代理呼叫相關工具時啟動。
- **Google Workspace 授權出現「Google 尚未驗證這個應用程式」**：若你的 Google Cloud OAuth 同意畫面尚處於 Testing 狀態，請於 Chrome 按「進階 -> 前往應用程式（不安全）」完成測試帳號登入。
- **連接埠 `47200` 已被佔用**：於 **設定** 頁面修改連接埠，或使用 `waystone.exe --port <PORT>` 啟動。

---

## 授權條款

MIT — 詳見 [Cargo.toml](Cargo.toml)。
