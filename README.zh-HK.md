<div align="center">

<img src="assets/icon.png" width="88" height="88" alt="Waystone 標誌" />

# Waystone

**純 Rust 打造的輕量級 Windows 原生 Skill 及 MCP Gateway**  
*（毋須 Docker · 毋須 WSL · 毋須 WebView2）*

[English](README.md) · [繁體中文（香港）](README.zh-HK.md)

[![測試版發佈](https://img.shields.io/badge/發佈-v0.1.0--beta.2-2563EB?style=for-the-badge&logo=github)](https://github.com/paulwongkwan/Waystone/releases/tag/v0.1.0-beta.2)
[![支援平台](https://img.shields.io/badge/平台-Windows%2010%2F11%20x64-0078D4?style=for-the-badge&logo=windows)](https://github.com/paulwongkwan/Waystone/releases)
[![技術架構](https://img.shields.io/badge/Rust-Slint%20Fluent-F97316?style=for-the-badge&logo=rust)](Cargo.toml)
[![MCP 伺服器](https://img.shields.io/badge/MCP%20目錄-46%20個伺服器-10B981?style=for-the-badge)](#-46-個官方-mcp-伺服器目錄官方圖示總覽)
[![外部官方技能](https://img.shields.io/badge/技能庫-31%20項外部官方技能-8B5CF6?style=for-the-badge)](#-5-技能目錄技能庫分頁)
[![授權條款: MIT](https://img.shields.io/badge/License-MIT-64748B?style=for-the-badge)](Cargo.toml)

</div>

Waystone 為 Windows 上的 AI 編程助手提供單一、超輕量的 **Model Context Protocol (MCP) 工具** 及 **Agent Skills (`SKILL.md`)** 探索閘道，避免一次載入過多工具 schema 撐爆 context window，亦毋須長期在背景執行大量閒置的 Node.js / Python 程序。

---

## 🖼️ 介面預覽

<p align="center">
  <img src="assets/screenshots/catalog-zh-hk.png" alt="Waystone 繁體中文（香港）深色主題介面" width="92%" />
  <br />
  <sub><b>繁體中文（香港）深色主題</b> — 46 個官方 MCP 伺服器目錄、即時搜尋篩選與閘道狀態監察（約 20 MB RAM）。</sub>
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/catalog-en-dark.png" alt="Waystone 英文深色主題" width="100%" />
      <br />
      <sub><b>English 深色主題</b> — 可於設定頁隨時切換英文／繁體中文（香港）。</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/catalog-en-light.png" alt="Waystone 淺色主題" width="100%" />
      <br />
      <sub><b>淺色主題</b> — 原生 Fluent 淺色外觀並持久儲存於 <code>config.toml</code>。</sub>
    </td>
  </tr>
</table>

---

## 🏗️ 運作架構

```mermaid
flowchart LR
    subgraph Clients["10 款支援的 Windows AI 用戶端"]
        CC["Claude Code / Desktop"]
        VSC["VS Code / Cursor / Windsurf"]
        GEM["Gemini CLI / Antigravity"]
        OT["Codex CLI / Cline / Zed"]
    end

    subgraph GW["Waystone 閘道 (127.0.0.1:47200/mcp 及 stdio)"]
        DISC["search_tools 及 search_skills<br/>(BM25 + SQLite FTS5 混合搜尋)"]
        AUTH["Chrome OAuth 2.1 + PKCE<br/>Windows DPAPI 加密保險庫"]
        PROJ["AI 用戶端技能投影<br/>(~/.claude, ~/.gemini/antigravity, ~/.agents)"]
    end

    subgraph Servers["46 個官方 MCP 伺服器 + 31 項外部官方技能"]
        BI["內置 Rust (4)<br/>filesystem · fetch · time · windows-diagnostics"]
        ST["延遲啟動 npx / uvx Stdio (8)<br/>按需啟動、閒置自動回收"]
        OA["遠端 HTTP 與 OAuth 2.1 (25)<br/>文件 · GitHub · GitLab · Stripe · Linear..."]
        GWSP["Google Workspace OAuth (9)<br/>Gmail · Drive · Docs · Sheets · Calendar..."]
    end

    Clients -->|"單一閘道入口"| GW
    GW --> Servers
    PROJ -.->|"選擇性投影 SKILL.md"| Clients
```

---

## ✨ 核心特色

- 🖥️ **原生 Windows Fluent 介面與系統匣** *（Slint 軟件渲染 + Win32 系統匣）*：
  - 純 Rust 單一執行檔（開啟視窗約 15–28 MB RAM；縮小至系統匣約 4–8 MB）。
  - 支援 **繁體中文（香港）** 與 **English**、**深色／淺色主題**、**縮小至系統匣**、**開機自動啟動**，以及自動消失的狀態通知橫幅（一般提示 4 秒、錯誤 8 秒、背景操作 15 秒）。
- 🧩 **46 個官方 MCP 伺服器目錄（免 Docker）**：
  - **4 個內置 Rust 伺服器**（零額外執行環境）、**8 個延遲啟動 `npx` / `uvx` stdio 伺服器**（`CREATE_NO_WINDOW` 隱藏視窗 + Windows Job Object 自動清理）、**4 個免驗證遠端文件伺服器**、**2 個金鑰／PAT 遠端伺服器**（`GitHub`、`Google Developer Knowledge`）、**19 個 OAuth 2.1 + DCR 伺服器**，以及 **9 個 Google Workspace 遠端伺服器**，每個伺服器均提供可點擊的 **官方來源** 連結，並在代理呼叫 `mcp-add` / `mcp-remove` 時即時同步目錄。
- 🔐 **啟用前驗證把關與 Windows DPAPI 加密保險庫**：
  - 需要登入或金鑰的伺服器必須完成認證／設定後才會正式啟用。
  - 支援 RFC 9728 / RFC 8414 / RFC 7591 OAuth 2.1 + PKCE `S256` 透過 Google Chrome 登入（Google Workspace 支援一鍵 Chrome 登入或自訂 GCP 用戶端覆寫），並以 Windows DPAPI（`CryptProtectData`）加密儲存於 `secrets.bin`。
- 📚 **31 項已驗證外部官方技能 ＋ 自訂連結與用戶端投影**：
  - 所有內建技能均來自各官方上游外部儲存庫（不依賴 Waystone 佔位檔案）。
  - 支援 `owner/repo`、GitHub / GitLab 連結、Raw `SKILL.md` 或 JSON 目錄連結匯入，並顯示即時同步進度條。
  - 支援 MCP `prompts/list` + `prompts/get`、`resources/list` + `resources/read`、`io.modelcontextprotocol/skills`（`skills/list`、`skills/get`、`resources/directory/read`）、REST API（`/api/skills/...`）及一鍵投影至 **Claude Code**、**Antigravity** 與 **`.agents`**。
- 🔌 **一鍵連接本機 AI 用戶端**：
  - 自動偵測 **10 款 Windows AI 開發工具**並原子化寫入設定（先備份 `.waystone.bak`）。

---

## 🧩 46 個官方 MCP 伺服器目錄（官方圖示總覽）

### 內置 Rust 伺服器（4 個）— 零外部執行環境

| 圖示 | 伺服器名稱 | 分類 | 說明 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/filesystem.svg" width="22" height="22" alt="Filesystem" /> | **Filesystem** (`filesystem`) | Core | 安全沙盒讀取、列出與搜尋指定 Windows 資料夾 |
| <img src="assets/plugin-icons/fetch.svg" width="22" height="22" alt="Web Fetch" /> | **Web Fetch** (`fetch`) | Web | 抓取 HTTP/HTTPS 網頁並轉為乾淨 Markdown／純文字 |
| <img src="assets/plugin-icons/time.svg" width="22" height="22" alt="Time" /> | **Time & Timezones** (`time`) | Utilities | UTC／本機時間查詢與 IANA 時區換算 |
| <img src="assets/plugin-icons/windows-diagnostics.svg" width="22" height="22" alt="Windows Diagnostics" /> | **Windows Diagnostics** (`windows-diagnostics`) | Windows | 唯讀 Windows 系統資源、程序清單、剪貼簿與連接埠檢查 |

### 本機 `npx` / `uvx` Stdio 伺服器（8 個）— 按需啟動、閒置自動回收

| 圖示 | 伺服器名稱 | 執行指令 | 說明 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/playwright.svg" width="22" height="22" alt="Playwright" /> | **Playwright** (`playwright`) | `npx @playwright/mcp@latest` | 自動化 Chromium/Edge 瀏覽器操作與 DOM 快照 |
| <img src="assets/plugin-icons/chrome-devtools.svg" width="22" height="22" alt="Chrome DevTools" /> | **Chrome DevTools** (`chrome-devtools`) | `npx chrome-devtools-mcp@latest` | 檢查即時 Chrome 分頁、Console、網路封包與 Lighthouse |
| <img src="assets/plugin-icons/context7.png" width="22" height="22" alt="Context7" /> | **Context7** (`context7`) | `npx @upstash/context7-mcp` | 最新框架與 SDK 官方文件查詢（可選 `CONTEXT7_API_KEY`） |
| <img src="assets/plugin-icons/memory.svg" width="22" height="22" alt="Memory" /> | **Memory Knowledge Graph** (`memory`) | `npx @modelcontextprotocol/server-memory` | 持久化實體／關聯知識圖譜（可選 `MEMORY_FILE_PATH`） |
| <img src="assets/plugin-icons/sequential-thinking.svg" width="22" height="22" alt="Sequential Thinking" /> | **Sequential Thinking** (`sequential-thinking`) | `npx @modelcontextprotocol/server-sequential-thinking` | 結構化分步推理輔助工具 |
| <img src="assets/plugin-icons/git.svg" width="22" height="22" alt="Git" /> | **Git** (`git`) | `uvx mcp-server-git` | 儲存庫狀態、Commit 歷史、Diff 與分支操作 |
| <img src="assets/plugin-icons/firebase.svg" width="22" height="22" alt="Firebase" /> | **Firebase** (`firebase`) | `npx firebase-tools@latest mcp` | Firestore、Auth、Security Rules 與 Hosting（使用本機 CLI 登入） |
| <img src="assets/plugin-icons/mongodb-atlas.svg" width="22" height="22" alt="MongoDB Atlas" /> | **MongoDB Atlas** (`mongodb-atlas`) | `npx mongodb-mcp-server@latest` | 集合、Schema 與查詢（須填寫 `MDB_MCP_CONNECTION_STRING`） |

### 免驗證遠端文件 HTTP 伺服器（4 個）

| 圖示 | 伺服器名稱 | 分類 | 端點網址 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/cloudflare-docs.svg" width="22" height="22" alt="Cloudflare Docs" /> | **Cloudflare Docs** (`cloudflare-docs`) | Docs | `https://docs.mcp.cloudflare.com/mcp` |
| <img src="assets/plugin-icons/gemini-api-docs.svg" width="22" height="22" alt="Gemini API Docs" /> | **Gemini API Docs** (`gemini-api-docs`) | Docs | `https://gemini-api-docs-mcp.dev` |
| <img src="assets/plugin-icons/anthropic-docs.svg" width="22" height="22" alt="Anthropic Docs" /> | **Anthropic Docs** (`anthropic-docs`) | Docs | `https://platform.claude.com/docs/mcp` |
| <img src="assets/plugin-icons/deepwiki.svg" width="22" height="22" alt="DeepWiki" /> | **DeepWiki** (`deepwiki`) | Docs | `https://mcp.deepwiki.com/mcp` |

### 需要認證的遠端 MCP 伺服器（21 個）— API 金鑰、Bearer PAT 與 OAuth 2.1 + DCR

| 圖示 | 伺服器名稱 | 驗證方式 | 分類 |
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

### Google Workspace 官方遠端 MCP 伺服器（9 個）— 一鍵 Chrome OAuth 登入

| 圖示 | 伺服器名稱 | 服務功能 | 端點 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/google-gmail.svg" width="22" height="22" alt="Gmail" /> | **Gmail** (`google-gmail`) | 搜尋、閱讀、標記及草擬電郵 | `gmailmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-drive.svg" width="22" height="22" alt="Google Drive" /> | **Google Drive** (`google-drive`) | 搜尋檔案、讀取中繼資料及資料夾管理 | `drivemcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-docs.svg" width="22" height="22" alt="Google Docs" /> | **Google Docs** (`google-docs`) | 閱讀、建立及編輯文件 | `docsmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-sheets.svg" width="22" height="22" alt="Google Sheets" /> | **Google Sheets** (`google-sheets`) | 讀取試算表範圍、更新儲存格及新增列 | `sheetsmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-slides.svg" width="22" height="22" alt="Google Slides" /> | **Google Slides** (`google-slides`) | 檢視簡報、講者備忘及編輯投影片 | `slidesmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-calendar.svg" width="22" height="22" alt="Google Calendar" /> | **Google Calendar** (`google-calendar`) | 查閱空檔、活動及安排會議 | `calendarmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-chat.svg" width="22" height="22" alt="Google Chat" /> | **Google Chat** (`google-chat`) | 聊天室、訊息串搜尋、成員及發送訊息 | `chatmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-tasks.svg" width="22" height="22" alt="Google Tasks" /> | **Google Tasks** (`google-tasks`) | 管理待辦清單、到期日與工作項目 | `tasksmcp.googleapis.com/mcp/v1self` |
| <img src="assets/plugin-icons/google-people.svg" width="22" height="22" alt="Google People" /> | **Google People** (`google-people`) | 查閱組織聯絡人與個人檔案（唯讀） | `people.googleapis.com/mcp/v1` |

*另可透過 **+ 新增自訂伺服器** 自由新增任意數量的自訂 Stdio / Streamable HTTP MCP 伺服器（單一表單或貼上 `mcpServers` JSON），支援刪除按鈕，並於 AI 代理呼叫 `mcp-add` / `mcp-remove` 時即時更新介面目錄。*

---

## 📦 安裝方式

### 方法一：使用 Windows 安裝程式 *（建議）*

1. 前往 [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v0.1.0-beta.2) 下載 **`Waystone-0.1.0-beta.2-x64-setup.exe`**。
2. 執行安裝程式（預設為單一使用者安裝，毋須系統管理員權限）。
3. 安裝時可選擇：
   - 建立桌面捷徑。
   - 登入 Windows 時自動於背景系統匣啟動 Waystone。
4. 從「開始」功能表啟動 **Waystone**。如需解除安裝，於 Windows「已安裝的應用程式」解除安裝即可清除捷徑與開機啟動項目。

### 方法二：免安裝便攜版 ZIP

1. 下載 **`Waystone-0.1.0-beta.2-x64-portable.zip`**（[GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v0.1.0-beta.2)）。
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
.\scripts\build-installer.ps1 -Version "0.1.0-beta.2"
```

### 執行期選用前置需求 *（視乎啟用的 MCP 類型）*

| MCP 伺服器類型 | 前置需求 |
| :--- | :--- |
| 內置 Rust（`filesystem`、`fetch`、`time`、`windows-diagnostics`） | 無 |
| Node.js stdio 伺服器（`playwright`、`memory`、`sequential-thinking`、`context7`、`chrome-devtools`、`firebase`、`mongodb-atlas`） | [Node.js 20+](https://nodejs.org/)（`npx` 須在 `PATH` 內） |
| Python `uvx` stdio 伺服器（`git`） | [`uv` / `uvx`](https://docs.astral.sh/uv/)（`uvx.exe`） |
| 遠端 OAuth / Google Workspace | Google Chrome（用於 OAuth 瀏覽器登入） |

---

## 🚀 快速上手指南

### 1. 啟動與系統匣操作

- 執行 `waystone.exe` 會同時開啟介面、系統匣圖示及本機閘道 `http://127.0.0.1:47200/mcp`。
- 若於設定啟用了「縮小至系統匣」，關閉主視窗只會縮入右下角通知區域（僅佔約 4–8 MB RAM）；按兩下系統匣圖示或再次執行 `waystone.exe` 會喚回現有視窗。
- 右鍵點擊系統匣圖示可快速切換各頁面（**伺服器目錄**、**我的目錄**、**AI 用戶端**、**技能庫**、**閘道**、**設定**）、切換「開機自動啟動」，或「結束」。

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
- **OAuth 2.1 + DCR 伺服器**（`linear`、`notion`、`gitlab`、`figma`、`stripe`、`sentry`、`cloudflare`、`atlassian`、`vercel`、`neon`、`supabase`、`netlify` 等）：
  1. 點擊 **啟用** 後會提示 **使用 Chrome 登入並啟用**（或點「設定指南／權杖」改用後備 PAT）。
  2. 於 Chrome 完成授權後，Waystone 會自動交換 Token、加密寫入 `secrets.bin`、啟用伺服器並索引工具。
- **自訂 MCP 伺服器**：點擊 **+ 新增自訂伺服器**，可填寫單一 Stdio/HTTP 設定或直接貼上 `mcpServers` / `servers` / `context_servers` JSON。

### 4. 🔐 Google Workspace MCP 設定（透過 Chrome 登入）

所有 **9 個 Google Workspace 伺服器**已預設透過 Waystone 的無狀態 PKCE OAuth 中繼服務實現開箱即用（Token 僅以 Windows DPAPI 加密儲存於本機，毋須填寫 Client Secret）：

1. 點擊任一 Google Workspace 伺服器的 **啟用**（或按 **使用 Chrome 登入**）。
2. 於 Chrome 確認授權權限 *（在完整 Google 應用程式驗證完成前，請點「進階 → 前往 Waystone（不安全）」繼續）*。
3. *（選用自訂 GCP 專案）* 開啟 **設定指南／配置** 即可覆寫為你自己的 Google Cloud OAuth 2.0 Client ID 與 Client Secret（或直接貼上 `client_secret_*.json`，9 個 Workspace 伺服器共用）。

### 5. 📚 技能目錄（**技能庫** 分頁）

- **官方外部技能**：內置 31 個來自各官方上游 GitHub 儲存庫的 `SKILL.md`（Cloudflare、GitHub、Microsoft Playwright、Anthropic、Stripe、Google Workspace CLI、Figma、Supabase、Netlify、Vercel、Sentry、PostHog、Neon、Prisma、MongoDB、Firebase、Context7、Chrome DevTools、Atlassian、Gemini API、Webflow）。
- **以連結新增自訂技能**：在頂部「以連結新增自訂技能」列輸入：
  - `owner/repo` 簡寫
  - GitHub / GitLab tree、blob 或 raw `SKILL.md` 網址
  - JSON 技能目錄網址  
  匯入與批量檢查更新時會顯示即時進度條（已完成／總數與更新結果統計）。
- **AI 用戶端互動與投影**：
  - 每項技能可切換 **啟用中（Prompts / Resources）**，控制是否透過 MCP `prompts/list`、`prompts/get`、`resources/list`、`resources/read` 及 `io.modelcontextprotocol/skills` 提供給 AI 代理。
  - 可選擇性點擊 **Claude Code**、**Antigravity** 或 **`.agents`** 按鈕將技能安全投影至各用戶端目錄（`~/.claude/skills/`、`~/.gemini/antigravity/skills/`、`~/.agents/skills/`），並僅管理由 Waystone 建立的技能資料夾，不會覆寫你原有檔案。

---

## ⚙️ 設定與資料儲存位置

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

## 💻 CLI 模式、閘道 Meta-Tools 與 REST API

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

## 🛠️ 常見問題排查

- **首次啟用 stdio 伺服器（`npx` / `uvx`）失敗**：請確認已安裝 [Node.js 20+](https://nodejs.org/) 或 [`uv`](https://docs.astral.sh/uv/)。若先前下載 `npx` 套件曾被中斷導致 `%LOCALAPPDATA%\npm-cache\_npx` 殘留損壞快取，刪除該損壞子資料夾後再於 Waystone 按 **重新整理工具** 即可。
- **啟用 Playwright 後未立即開啟瀏覽器**：屬正常現象。啟用時只會向 Waystone 註冊 `browser_*` 工具，實際瀏覽器只會在 AI 代理呼叫相關工具時啟動。
- **Google Workspace 授權出現「Google 尚未驗證這個應用程式」**：若你的 Google Cloud OAuth 同意畫面尚處於 Testing 狀態，請於 Chrome 按「進階 → 前往應用程式（不安全）」完成測試帳號登入。
- **連接埠 `47200` 已被佔用**：於 **設定** 頁面修改連接埠，或使用 `waystone.exe --port <PORT>` 啟動。

---

## 📄 授權條款

MIT — 詳見 [Cargo.toml](Cargo.toml)。
