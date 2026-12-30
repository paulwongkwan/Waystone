<p align="center">
  <img src="assets/banner.png" alt="Waystone — 原生 MCP Gateway 與技能中樞" width="100%" />
</p>

<div align="center">

**純 Rust 打造的輕量級跨平台 Skill 及 MCP Gateway**  
*（毋須 Docker · 毋須 WSL · 毋須 WebView2）*

[English](README.md) · [繁體中文（香港）](README.zh-HK.md)

[![發佈版本](https://img.shields.io/badge/發佈-v1.0.1-2563EB?style=for-the-badge&logo=github)](https://github.com/paulwongkwan/Waystone/releases/tag/v1.0.1)
[![Windows](https://img.shields.io/badge/Windows-x64%20%7C%20ARM64-0078D4?style=for-the-badge&logo=windows)](https://github.com/paulwongkwan/Waystone/releases)
[![Linux](https://img.shields.io/badge/Linux-x86__64%20%7C%20ARM64-FCC624?style=for-the-badge&logo=linux&logoColor=black)](https://github.com/paulwongkwan/Waystone/releases)
[![技術架構](https://img.shields.io/badge/Rust-Slint%20原生介面-F97316?style=for-the-badge&logo=rust)](Cargo.toml)
[![MCP 伺服器](https://img.shields.io/badge/MCP%20目錄-28%20個伺服器-10B981?style=for-the-badge)](#-28-個官方及內置-mcp-伺服器目錄官方圖示總覽)
[![Desktop Pilot](https://img.shields.io/badge/電腦操作-Desktop%20Pilot%20(25%20項工具)-EC4899?style=for-the-badge)](#-desktop-pilot--內置原生電腦操作computer-use)
[![AI 用戶端](https://img.shields.io/badge/AI%20用戶端-支援%2021%20款-0EA5E9?style=for-the-badge)](#-2-連接-ai-用戶端ai-用戶端-分頁)
[![外部官方技能](https://img.shields.io/badge/技能庫-36%20項外部官方技能-8B5CF6?style=for-the-badge)](#-6-技能目錄技能庫分頁)
[![授權條款: MIT](https://img.shields.io/badge/License-MIT-64748B?style=for-the-badge)](LICENSE)
[![Buy Me a Coffee](https://img.shields.io/badge/Buy%20Me%20a%20Coffee-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black)](https://buymeacoffee.com/prism6)
[![PayPal](https://img.shields.io/badge/PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white)](https://paypal.me/wongkwan)
[![Glama MCP](https://img.shields.io/badge/Glama-MCP%20目錄-6366F1?style=for-the-badge)](https://glama.ai/mcp/servers/paulwongkwan/Waystone)

[![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/paulwongkwan/waystone)

</div>

Waystone 為 **Windows（`x64` 與 `ARM64`）** 與 **Linux（`x86_64` 與 `aarch64` ARM64）** 的 AI 編程助手提供單一、超輕量的 **Model Context Protocol (MCP) 工具**、**原生桌面電腦操作（Desktop Pilot）** 及 **Agent Skills (`SKILL.md`)** 統一閘道，避免一次載入過多工具 schema 撐爆 context window，亦毋須長期在背景執行大量閒置的 Node.js / Python 程序。*（預先編譯發行版提供 Windows 與 Linux；macOS 仍可從原始碼自行建置。）*

---

## ☕ 贊助與支持 Waystone

Waystone 是免費、本機優先的開源專案。如果 Waystone 幫你節省了時間與 Token，歡迎贊助支持持續開發、跨平台發佈，並協助籌措 Google 每年的 **ADA-CASA 安全驗證費用（約 US$540+/年）**，讓所有使用者都能享有免警告、無上限的一鍵 Google Workspace OAuth 體驗：

<p align="center">
  <a href="https://buymeacoffee.com/prism6"><img src="https://img.shields.io/badge/Buy%20Me%20a%20Coffee-prism6-FFDD00?style=for-the-badge&logo=buy-me-a-coffee&logoColor=black" alt="Buy Me a Coffee" /></a>
  &nbsp;
  <a href="https://paypal.me/wongkwan"><img src="https://img.shields.io/badge/PayPal-paypal.me%2Fwongkwan-00457C?style=for-the-badge&logo=paypal&logoColor=white" alt="PayPal" /></a>
</p>

<p align="center">
  <a href="https://paypal.me/wongkwan"><img src="assets/paypal-qr.png" alt="PayPal 二維碼 — paypal.me/wongkwan" width="180" /></a>
  <br />
  <sub>掃描二維碼透過 PayPal 贊助（<code>paypal.me/wongkwan</code>）</sub>
</p>

---

## 🤔 甚麼是 MCP Gateway？為甚麼你需要閘道？

**MCP Gateway（MCP 閘道）** 是部署在本機的單一控制平面與探索代理，統一管理你所有的 MCP 伺服器與 Agent Skills。你毋須在每個 AI 編輯器重複設定相同的伺服器和權杖，只需讓 Claude Code、Claude Desktop、Cursor、VS Code、Windsurf、Gemini CLI、Antigravity、Codex CLI、Cline、Zed、OpenCode、Qwen Code、Copilot CLI、Roo Code、Kiro、Amp、LM Studio、Freebuff CLI、Freebuff Desktop、Hermes 與 Pi Agent 全部連向 **同一個端點**（`http://127.0.0.1:18964/mcp` 或 `waystone stdio`）。

| 沒有閘道時的常見痛點 | 使用 Waystone MCP Gateway 後 |
| :--- | :--- |
| **Context Window 暴漲** — 每次對話把 150–400 個原始 MCP 工具定義塞進 Prompt，還沒提問已消耗 3 萬–8 萬 Tokens。 | **雙工具 Code Mode（`search_tools` + `call_tool`）** — 用戶端只載入 2 個預設自動放行的精簡 Meta-Tools，支援無狀態相容 Streamable HTTP（`DELETE /mcp` 終止工作階段並清除快取），透過 **BM25 + SQLite FTS5** 傳回精簡 TypeScript 簽章（支援 `page` 分頁）、不可預測的工作階段隔離 >12 KB 暫存區 ID，並內置 **QuickJS** 沙盒（預設 15 秒 `timeout_ms`、需 `await` 的 `saveVar`/`getVar`、`Promise.all`）。 |
| **多用戶端重複設定** — 每換一個編輯器都要重新貼上 JSON/TOML 與 API 金鑰。 | **一次設定、全工具互通** — 在 Waystone 設定一次 28 個官方及內置 MCP 伺服器與自訂伺服器，一鍵連接多達 **21 款 AI 用戶端**（並自動建立 `.waystone.bak` 備份）。 |
| **記憶體與背景殭屍程序失控** — 編輯器開啟大量常駐 stdio 子程序，關閉時容易遺留孤兒程序。 | **延遲啟動與閒置回收** — `npx` / `uvx` 伺服器只在呼叫 `call_tool` 時啟動，閒置自動關閉（亦可選 **保持常駐**），並以 **Windows Job Object**／**Unix Process Group** 乾淨回收。 |
| **明文金鑰外洩風險** — API Key 與 Token 明文散落於各款編輯器設定檔。 | **系統級加密保險庫與多帳戶 OAuth** — 機密資料統一加密存放於 `secrets.bin`（**Windows DPAPI**、**macOS 鑰匙圈 AES-256-GCM** 或 **Linux 密鑰服務 + AES-256-GCM**），支援 Chrome OAuth 2.1 + PKCE 一鍵登入。 |
| **缺乏執行把關與除錯視角** — AI 代理直接調用寫入／刪除工具卻無人工審查或紀錄。 | **安全審查閘道、測試場與即時日誌** — 支援 **唯讀模式（Safe Mode）**、個別工具停用、高風險工具 **互動式人工審批彈窗**、**工具測試場（Playground）** 及 `stderr` 即時日誌。 |
| **傳統桌面自動化笨重易錯** — 另開 Python/Docker 電腦操作服務動輒佔用數百 MB 記憶體，且純靠截圖盲點在跨 DPI 螢幕容易失準。 | **內置 Desktop Pilot（原生 Computer Use）** — 25 項零額外記憶體 Rust 原生工具，預設精簡回傳（`return_state: "none"`），結合系統無障礙樹（`interactive_only`／`diff_only`）、Set-of-Mark 徽章（`som_overlay`）、純 Rust 零依賴 JPEG 編碼、原生 WinRT/Tesseract OCR、WGC、Wayland `grim`/`ydotool`、導引覆蓋層與回讀驗證。 |

---

## 🖼️ 介面預覽

<p align="center">
  <img src="assets/screenshots/catalog-zh-hk.png" alt="Waystone 繁體中文（香港）深色主題介面" width="92%" />
  <br />
  <sub><b>繁體中文（香港）深色主題</b> — 精選官方 MCP 伺服器目錄、即時搜尋篩選與閘道狀態監察（約 20 MB RAM）。</sub>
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
      <sub><b>淺色主題</b> — 原生淺色外觀並持久儲存於 <code>config.toml</code>。</sub>
    </td>
  </tr>
</table>

---

## 🏗️ 運作架構

```mermaid
flowchart LR
    subgraph Clients["21 款支援的 Windows 與 macOS AI 用戶端"]
        CC["Claude Code / Desktop"]
        VSC["VS Code / Cursor / Windsurf"]
        GEM["Gemini CLI / Antigravity / Codex"]
        OT["OpenCode / Qwen / Copilot / Roo / Kiro / Amp / Cline / Zed / LM Studio / Freebuff / Hermes / Pi"]
    end

    subgraph GW["Waystone 閘道 (127.0.0.1:18964/mcp 及 stdio)"]
        DISC["search_tools 及 call_tool (Code Mode)<br/>(BM25 + TS 簽章 + QuickJS 沙盒)"]
        SAFE["安全策略、互動審批彈窗<br/>工具測試場及即時日誌"]
        AUTH["Chrome OAuth 2.1 + PKCE<br/>Windows DPAPI / macOS 鑰匙圈保險庫"]
        PROJ["動態導引監控 (Skill / Rule)<br/>及全代理自動技能投影"]
    end

    subgraph Servers["28 個官方及內置 MCP 伺服器 + 36 項外部官方技能"]
        DP["內置電腦操作 (1)<br/>Desktop Pilot（25 項跨平台多螢幕桌面自動化及導引工具）"]
        ST["延遲啟動 npx / uvx Stdio (6)<br/>Playwright · Chrome DevTools · Git · Firebase · MongoDB · gflow"]
        OA["遠端 HTTP 與 OAuth 2.1 (12)<br/>文件 · GitHub · GitLab · Stripe · Figma · Cloudflare..."]
        GWSP["Google Workspace OAuth (9)<br/>Gmail · Drive · Docs · Sheets · Calendar..."]
    end

    Clients -->|"單一閘道入口"| GW
    GW --> Servers
    PROJ -.->|"選擇性投影 SKILL.md"| Clients
```

---

## ✨ 核心特色

- 🖥️ **自適應原生跨平台桌面介面與系統匣／選單列** *（Slint 軟件渲染）*：
  - 同一套 Rust 程式碼編譯，預先編譯發行版原生支援 **Windows（`x64` 與 `ARM64`）** 及 **Linux（`x86_64` 與 `aarch64` ARM64）**（macOS 支援從原始碼建置；開啟視窗約 15–28 MB RAM，縮小待機約 4–8 MB）。
  - 全面適配精簡（`800×600`）、預設與寬螢幕視窗（檢查器抽屜自動貼合內容高度、卡片／標籤自動換行、「我的目錄」一鍵 `×` 移除）、**繁體中文（香港）** 與 **English**、**深色／淺色主題**、**最小化至系統匣／選單列**及 **開機自動啟動**。
- 🖱️ **內置 Desktop Pilot（原生 Computer Use 電腦操作，25 項工具，零額外記憶體）**：
  - 直接在 Waystone 處理程序內原生執行，毋須額外啟動 Node.js／Python 子程序（含 `element_at_point`、`get_focused_element`、`clipboard`、`manage_window`、`get_action_log`、`reset_kill_switch` 等全部 25 項工具）。
  - 預設精簡回傳（`return_state: "none"`），完整支援 **Windows／macOS／Linux 全平台 25/25 工具**、**多螢幕與混合 DPI 縮放**（`PerMonitorV2`、`normalized` 0..=1000 座標空間、兩段式區域縮放裁切、Set-of-Mark `som_overlay` 編號徽章、原生 WinRT/Tesseract OCR、Windows Graphics Capture、Wayland `grim`/`ydotool`、增量無障礙樹差異 `diff_only`）、點擊穿透螢幕導引覆蓋層（`annotate_screen`）、智慧批次動作（`batch_actions`）、唯讀模式（Safe Mode）相容，以及全域實體輸入、應用程式白名單與確定性安全閘門。
- 🧩 **28 個精選官方及內置 MCP 伺服器目錄（免 Docker）**：
  - **1 個內置原生電腦操作外掛**（`Desktop Pilot`）、**6 個延遲啟動 `npx` / `uvx` / CLI stdio 伺服器**（包含 **Google Flow (`gflow`)**、Windows Job Object / Unix PGID 程序管理、隔離 `npx` 中性工作目錄）、**3 個免驗證遠端文件伺服器**、**2 個金鑰／PAT 遠端伺服器**（`GitHub`、`Google Developer Knowledge`）、**7 個 OAuth 2.1 + DCR 伺服器**，以及 **9 個 Google Workspace `/mcp/v1` 遠端伺服器**，支援 `add_tool`／`remove_tool` 動態增刪與即時 MCP `list_changed` 通知。
- 🛡️ **每工具安全審查、互動表單授權彈窗、測試場與即時日誌**：
  - 可為任何伺服器開啟 **唯讀模式（Safe Mode）** 封鎖寫入操作、逐一開關工具、支援 **MCP 無狀態 HTTP 表單授權（`2026-07-28`）** 及高風險工具 **人工審批彈窗確認**（附參數 JSON 預覽），並透過 **工具測試場（Playground）** 測試工具與檢視 `stderr` 即時日誌。
- 🔐 **啟用前驗證把關、多帳戶 OAuth 與加密保險庫**：
  - 必須先完成登入／設定才會正式啟用需認證的伺服器，支援多帳戶標籤切換與一鍵重新連線。
  - 所有 Token 與金鑰均以 **Windows DPAPI**（`CryptProtectData`）、**macOS 鑰匙圈（AES-256-GCM）** 或 **Linux 密鑰服務 + AES-256-GCM** 加密儲存於 `secrets.bin`。
- 🔄 **內建 SHA-256 驗證自動更新器**：
  - 自動或手動檢查 GitHub Releases，下載對應平台安裝包（Windows `-x64-setup.exe` / `-arm64-setup.exe`，或 Linux `-linux-x86_64.AppImage` / `-linux-aarch64.AppImage` / `.deb`），並與 `SHA256SUMS.txt` 雜湊比對驗證無誤後才啟動安裝（Windows 安裝程式升級時會自動強制結束背景執行中的 `waystone.exe`）。
- 📚 **36 項已驗證外部官方技能（全代理自動投影）**：
  - 內建來自官方上游儲存庫的 **36 項 `SKILL.md`**（完整收錄全部 **15 項官方 Firebase Agent Skills**），並支援 `owner/repo`、GitHub / GitLab、Raw `SKILL.md` 或 JSON 目錄連結匯入（附即時進度條）。
  - 透過 MCP `prompts/*`、`resources/*`、`io.modelcontextprotocol/skills` 與 REST API（`/api/skills/...`）暴露技能，切換 **已啟用／已停用** 時會自動投影或移除至電腦上所有支援的 AI 代理技能目錄。
- 🔌 **一鍵連接 21 款 AI 用戶端與動態導引模式**：
  - 自動偵測 **21 款 Windows / macOS AI 開發工具**並原子化寫入設定（先備份 `.waystone.bak`），同時支援為每款用戶端獨立選擇 **`無` / `技能` / `技能 + 規則`** 動態導引模式（附即時 Token 預估與背景漂移自動修復，且不會混入技能庫列表）。

---

## 🖱️ Desktop Pilot — 內置原生電腦操作（Computer Use）

**Desktop Pilot**（`desktop-pilot`，由 `waystone-desktop` 驅動）是 Waystone 內置的原生 Computer Use MCP 伺服器，直接在 Waystone 處理程序內執行，**零額外子程序、零額外記憶體負擔**；所有已連接的 AI 用戶端皆可透過 `search_tools` → `call_tool` 呼叫全部 **25 項工具**。

### 核心能力

- **無障礙樹優先 + 自適應視覺截圖**：預設只讀取原生 UI 無障礙樹（`include_screenshot=false`，支援 `interactive_only` 精簡過濾及 `ax_delta_summary`／`only_if_changed` 增量檢查）以大幅節省 Token，僅在需要視覺確認時透過 **純 Rust 零依賴基線 JPEG 編碼器** 與 **零複製 GDI/`BitBlt` 擷取** 回傳按 `max_image_bytes` 自適應壓縮的截圖。
- **Slim & Fast 執行引擎**：使用單一會在閒置 30 秒後自動退出的熱工作執行緒（**零閒置背景執行緒**），快取執行緒區域 UIA/COM 介面、透過新鮮工作階段雜湊略過冗餘的操作前整樹遍歷、以 `O(1)` 快速路徑優先重新鎖定即時 UIA 元件，並內建 **自適應無障礙事件靜止偵測**（Windows 採用零注入 `SetWinEventHook` `WINEVENT_OUTOFCONTEXT`，Linux 採用 `zbus` AT-SPI2 訊號監聽，閒置 30 秒自動退出），結合雜訊元件過濾、每程序自適應節奏、無事件應用程式自動回退與停用開關（`WAYSTONE_DESKTOP_EVENT_SETTLE=0`），全面加速操作後等待、`batch_actions` 及事件喚醒的 `wait_for_state`。
- **原生多螢幕與混合 DPI 縮放支援**：全面支援 `PerMonitorV2` DPI 感知，採用虛擬桌面實體像素座標（支援負座標延伸螢幕），提供 `list_displays`、單螢幕或全桌面 `capture_screen`，以及支援跨縮放邊界 DWM 邊框補償兩段式修正的 `move_window`。
- **精簡預設與可靠驗證**：操作工具預設 `return_state: "none"`（精簡回執；需要時傳入 `ax` 或 `full`，亦可用 `WAYSTONE_DESKTOP_DEFAULT_RETURN_STATE` 覆寫），支援 `window_id` 直接鎖定視窗（即使視窗標題變更仍有效）、Chrome/Chromium 冷啟動無障礙樹自動預熱、ComboBox 下拉選單自動收合、`type_text` / `set_value` / 標題列 `drag` 回讀驗證，以及連續操作時自動更新視窗邊界快取。
- **安全與輸入控制**：完整相容 **唯讀模式（Safe Mode）**（放行觀測工具與 `annotate_screen` 導引覆蓋層，封鎖全部 11 項輸入與視窗操作工具），並可在 Desktop Pilot 檢查器抽屜即時切換 **允許全域實體輸入與快捷鍵**（預設開啟）及可選的 **確定性安全閘門（`WAYSTONE_DESKTOP_SAFETY_GATE=1`，預設關閉）**（攔截混淆的破壞性終端指令，並要求高風險捷徑／目標傳入 `confirm: true`）。

### 全部 25 項工具一覽

| 工具名稱 | 分類 | 唯讀模式 | 說明 |
| :--- | :--- | :---: | :--- |
| `list_displays` | 觀測與多螢幕 | 允許 | 列出所有啟用中的實體螢幕（邊界、工作區域、DPI、`scale_factor`、主螢幕旗標）及整體 `virtual_bounds` |
| `capture_screen` | 觀測與多螢幕 | 允許 | 擷取指定螢幕、全桌面或單一 `private_app` 截圖（支援 `only_if_changed` + `since_image_hash`） |
| `list_apps` | 觀測與多螢幕 | 允許 | 列出執行中的桌面 GUI 應用程式（名稱、PID、執行檔、視窗數、焦點狀態及工作列項目） |
| `list_windows` | 觀測與多螢幕 | 允許 | 列出指定應用的可見頂層與彈出視窗，含 `window_id`、標題、實體邊界、`display_id` 與 `scale_factor`（支援 `display` 篩選） |
| `get_app_state` | 觀測與多螢幕 | 允許 | 取得視窗的帶索引 UI 無障礙樹及／或自適應 JPEG/PNG 截圖、`ax_delta_summary`、增量雜湊觀測與 `interactive_only` 精簡過濾 |
| `query_elements` | 觀測與多螢幕 | 允許 | 依 `text`、`role` 或 `automation_id` 搜尋視窗無障礙元件，毋須輸出整棵元件樹 |
| `wait_for_state` | 觀測與多螢幕 | 允許 | 純無障礙輪詢視窗狀態，直到目標文字／角色出現、消失、畫面變動或 UI 樹穩定 |
| `element_at_point` | 觀測與多螢幕 | 允許 | O(1) 座標命中測試，回傳該點下的即時 UI 元件並偵測是否遭其他視窗遮擋 |
| `get_focused_element` | 觀測與多螢幕 | 允許 | O(1) 查詢目前鍵盤焦點控制項、選取文字與輸入游標位置 |
| `annotate_screen` | 導引覆蓋層 | 允許 | 在螢幕繪製或清除不搶焦點的點擊穿透視覺標記（`box`、`circle`、`arrow`、`badge`、`label`） |
| `click` | 輸入與視窗控制 | 封鎖 | 依 `element_index` / `element_id` 或座標（`window`、`normalized` `0..=1000`、`screen` 或 `screenshot`）點擊元件（支援 `modifiers` 與 `verify_patch`） |
| `hover` | 輸入與視窗控制 | 封鎖 | 將滑鼠指標移至目標元件或座標而不點擊，以顯示工具提示或懸停選單 |
| `perform_secondary_action` | 輸入與視窗控制 | 封鎖 | 執行無障礙次要動作（`invoke`、`default_action`、`toggle`、`select`、`expand`、`collapse`、`focus`、`increment`、`decrement`） |
| `scroll` | 輸入與視窗控制 | 封鎖 | 依視窗頁面比例 `pages`（支援小數）向上、下、左、右捲動元件或座標 |
| `drag` | 輸入與視窗控制 | 封鎖 | 平滑拖曳（支援 `mouse_button`、`modifiers`、`steps`/`duration_ms` 與標題列驗證） |
| `type_text` | 輸入與視窗控制 | 封鎖 | 向焦點控制項或目標元件輸入 Unicode 文字，並進行回讀驗證 |
| `press_key` | 輸入與視窗控制 | 封鎖 | 按下單鍵或組合快捷鍵（如 `Return`、`Tab`、`Escape`、`Ctrl+A`、`Ctrl+L`、`F5`） |
| `set_value` | 輸入與視窗控制 | 封鎖 | 透過 UIA/AX/AT-SPI 設定並驗證元件數值（傳入 `""` 可清空） |
| `focus_window` | 輸入與視窗控制 | 封鎖 | 若視窗已最小化則還原，並將目標視窗帶到前景取得焦點 |
| `move_window` | 輸入與視窗控制 | 封鎖 | 以實體螢幕像素（或相對於 `display` 工作區域）精準移動並調整視窗大小，支援跨混合 DPI 螢幕 |
| `batch_actions` | 輸入與視窗控制 | 封鎖 | 單次呼叫依序執行 `1..=32` 個 UI 動作，支援失敗即止與單次最終穩定快照 |
| `clipboard` | 系統與診斷 | 允許 | 讀取、寫入或清空系統剪貼簿（SafetyMode 啟用時自動遮罩 `sk-ws-*` 等機密；永不記錄內容） |
| `manage_window` | 輸入與視窗控制 | 封鎖 | 最小化、最大化、還原、關閉（須 `confirm: true`）、貼齊左／右或置中視窗 |
| `get_action_log` | 系統與診斷 | 允許 | 回傳近期閘道 SQLite 稽核紀錄（對應總覽 → 最近閘道活動）與 Desktop Pilot 追蹤項目 |
| `reset_kill_switch` | 系統與診斷 | 允許 | 使用者雙擊 Esc 中斷後重置 Desktop Pilot 安全鎖定 |

### 座標空間與典型代理工作流程

- **四種座標空間**：
  - `window` *（預設）*：相對於目標視窗左上角的視窗局部實體像素。
  - `normalized`：相對於目標視窗的 `0..=1000` 正規化座標。
  - `screen`：虛擬桌面實體像素（延伸螢幕可能包含負數 `x`/`y`，**並非**邏輯 DIP）。
  - `screenshot`：截圖影像上的像素座標（區域裁切後點擊須帶入 `get_app_state` 回傳的 `screenshot_id`）。
- **典型三步驟循環**：
  1. 呼叫 `list_apps` / `list_windows`（或 `list_displays` / `capture_screen`）取得目標 `window_id` 或螢幕資訊。
  2. 呼叫 `get_app_state` / `query_elements` 讀取即時無障礙樹與元件控制代碼。
  3. 呼叫 `click`、`hover`、`type_text`、`set_value`、`scroll`、`move_window` 或 `batch_actions` 執行操作並驗證最新狀態。

### 平台支援說明

- **Windows（`x64` 與 `ARM64`）**：支援全部 25 項工具，採用快取式 UI Automation (UIA，含 UWP `CoreWindow`、`ScrollItemPattern` 與 `LegacyIAccessible`) + Win32 + `PerMonitorV2` 多螢幕 + Windows Graphics Capture (WGC) / GDI 截圖 + 原生 WinRT OCR（`Windows.Media.Ocr`）。
- **macOS（Apple Silicon `arm64`）**：支援全部 25 項工具，採用 Accessibility（`AXUIElement`）+ `CGEvent`（獨立事件源與 PID／視窗路由）+ `CoreGraphics` 螢幕／視窗截圖 — 請於 **系統設定 → 私隱與安全性** 授權 Waystone **輔助使用** 與 **螢幕錄影** 權限。
- **Linux（`x86_64` 與 `aarch64` ARM64，Wayland 與 X11）**：支援全部 25 項工具，採用 Wayland 優先工作階段與合成器偵測，全面支援 **GNOME**（`Mutter.DisplayConfig` D-Bus + `gnome-screenshot`／Portal）、**KDE Plasma**（`kscreen-doctor` + 背景 `spectacle` + `kdotool`）、**Hyprland**（`hyprctl`）、**Sway**（`swaymsg`）、**Niri**（`niri msg`）、**wlroots**（`wlr-randr`／`grim`／`wlrctl`）及 **X11**（純 Rust `x11rb` EWMH／XComposite 遮擋視窗截圖／XTest／XFixes 游標形狀、虛擬桌面過濾、螢幕外裁切保護與 `Xft.dpi` 縮放）；純 Rust `zbus` AT-SPI2 支援連線快取、`org.a11y.atspi.Cache.GetItems` 批次預取、`Text.GetCharacterExtents` 輸入游標位置、`Selection.SelectChild`、`EditableText` 回讀驗證及通用 Wayland 視窗探索；並支援 `ydotool`（evdev 鍵碼）／`dotool`／`wtype`／`wlrctl`／持久憑證 XDG `RemoteDesktop` Portal Wayland 輸入。

---

## 🧩 28 個官方及內置 MCP 伺服器目錄（官方圖示總覽）

### 內置原生伺服器（1 個）— 零額外子程序

| 圖示 | 伺服器名稱 | 執行方式 | 說明 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/desktop-pilot.svg" width="22" height="22" alt="Desktop Pilot" /> | **Desktop Pilot** (`desktop-pilot`) | 內置 Rust（`waystone-desktop`） | 25 項跨平台電腦操作工具：支援 Windows／macOS／Linux 多螢幕 `list_displays`、`capture_screen`、`element_at_point`、`get_focused_element`、`move_window`、`manage_window`、`clipboard`、`get_action_log`、`reset_kill_switch`、`annotate_screen` 導引覆蓋層、`batch_actions`、SoM 徽章、WinRT/Tesseract OCR、WGC、Wayland `grim`/`ydotool`、無障礙樹差異檢視、點擊、懸停、拖曳、捲動、輸入及快捷鍵 |

### 本機 `npx` / `uvx` / CLI Stdio 伺服器（6 個）— 按需啟動、閒置自動回收

| 圖示 | 伺服器名稱 | 執行指令 | 說明 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/playwright.svg" width="22" height="22" alt="Playwright" /> | **Playwright** (`playwright`) | `npx @playwright/mcp@latest` | 自動化 Chromium/Edge 瀏覽器操作與 DOM 快照 |
| <img src="assets/plugin-icons/chrome-devtools.svg" width="22" height="22" alt="Chrome DevTools" /> | **Chrome DevTools** (`chrome-devtools`) | `npx chrome-devtools-mcp@latest` | 檢查即時 Chrome 分頁、Console、網路封包與 Lighthouse |
| <img src="assets/plugin-icons/git.svg" width="22" height="22" alt="Git" /> | **Git** (`git`) | `uvx mcp-server-git` | 儲存庫狀態、Commit 歷史、Diff 與分支操作 |
| <img src="assets/plugin-icons/firebase.svg" width="22" height="22" alt="Firebase" /> | **Firebase** (`firebase`) | `npx -y firebase-tools@latest mcp` | Firestore、Auth、Realtime DB、Hosting、安全規則與 Crashlytics（內附全部 15 項官方 `firebase/agent-skills`） |
| <img src="assets/plugin-icons/mongodb-atlas.svg" width="22" height="22" alt="MongoDB Atlas" /> | **MongoDB Atlas** (`mongodb-atlas`) | `npx mongodb-mcp-server@latest` | 集合、Schema 與查詢（須填寫 `MDB_MCP_CONNECTION_STRING`） |
| <img src="assets/plugin-icons/gflow.svg" width="22" height="22" alt="Google Flow" /> | **Google Flow (gflow)** (`gflow`) | `gflow mcp run` | Google Flow AI 影片／影像生成 CLI MCP 伺服器 |

### 免驗證遠端文件 HTTP 伺服器（3 個）

| 圖示 | 伺服器名稱 | 分類 | 端點網址 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/cloudflare-docs.svg" width="22" height="22" alt="Cloudflare Docs" /> | **Cloudflare Docs** (`cloudflare-docs`) | Docs | `https://docs.mcp.cloudflare.com/mcp` |
| <img src="assets/plugin-icons/gemini-api-docs.svg" width="22" height="22" alt="Gemini API Docs" /> | **Gemini API Docs** (`gemini-api-docs`) | Docs | `https://gemini-api-docs-mcp.dev` |
| <img src="assets/plugin-icons/anthropic-docs.svg" width="22" height="22" alt="Anthropic Docs" /> | **Anthropic Docs** (`anthropic-docs`) | Docs | `https://platform.claude.com/docs/mcp` |

### 需要認證的遠端 MCP 伺服器（9 個）— API 金鑰、Bearer PAT 與 OAuth 2.1 + DCR

| 圖示 | 伺服器名稱 | 驗證方式 | 分類 |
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

### Google Workspace 官方遠端 MCP 伺服器（9 個）— 一鍵 Chrome OAuth 登入

| 圖示 | 伺服器名稱 | 服務功能 | 端點 |
| :---: | :--- | :--- | :--- |
| <img src="assets/plugin-icons/google-gmail.svg" width="22" height="22" alt="Gmail" /> | **Gmail** (`google-gmail`) | 搜尋、閱讀、標記、草擬、回覆及傳送電郵 | `gmailmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-drive.svg" width="22" height="22" alt="Google Drive" /> | **Google Drive** (`google-drive`) | 搜尋檔案、讀取中繼資料及資料夾管理 | `drivemcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-docs.svg" width="22" height="22" alt="Google Docs" /> | **Google Docs** (`google-docs`) | 閱讀、建立及編輯文件 | `docsmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-sheets.svg" width="22" height="22" alt="Google Sheets" /> | **Google Sheets** (`google-sheets`) | 讀取試算表範圍、更新儲存格及新增列 | `sheetsmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-slides.svg" width="22" height="22" alt="Google Slides" /> | **Google Slides** (`google-slides`) | 檢視簡報、講者備忘及編輯投影片 | `slidesmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-calendar.svg" width="22" height="22" alt="Google Calendar" /> | **Google Calendar** (`google-calendar`) | 查閱空檔、活動及安排會議 | `calendarmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-chat.svg" width="22" height="22" alt="Google Chat" /> | **Google Chat** (`google-chat`) | 聊天室、訊息串搜尋、成員及發送訊息 | `chatmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-tasks.svg" width="22" height="22" alt="Google Tasks" /> | **Google Tasks** (`google-tasks`) | 管理待辦清單、到期日與工作項目 | `tasksmcp.googleapis.com/mcp/v1` |
| <img src="assets/plugin-icons/google-people.svg" width="22" height="22" alt="Google People" /> | **Google People** (`google-people`) | 查閱組織聯絡人與個人檔案（唯讀） | `people.googleapis.com/mcp/v1` |

*另可透過 **+ 新增自訂伺服器** 自由新增任意數量的自訂 Stdio / Streamable HTTP MCP 伺服器（單一表單或貼上 `mcpServers` JSON），支援刪除按鈕，並於 AI 代理呼叫 `add_tool` / `remove_tool` 時即時更新介面目錄。*

---

## 📦 安裝方式

### Windows 10 / 11（`x64` 與 `ARM64`）

1. **安裝程式 *（建議）***：前往 [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v1.0.1) 下載 **`Waystone-1.0.1-x64-setup.exe`**（或 Windows ARM64 專用 **`Waystone-1.0.1-arm64-setup.exe`**）。預設單一使用者安裝，毋須系統管理員權限，可選擇建立桌面捷徑及登入自動啟動。
2. **Scoop**：
   ```powershell
   scoop install https://raw.githubusercontent.com/paulwongkwan/Waystone/main/packaging/scoop/waystone.json
   ```
3. **免安裝便攜版 ZIP**：下載 **`Waystone-1.0.1-x64-portable.zip`**（或 **`-arm64-portable.zip`**），解壓後直接執行 `waystone.exe`。設定檔與資料庫仍儲存於 `%APPDATA%\Waystone\`（或自訂資料目錄）。
4. **WinGet**：*官方清單已提交審核（[microsoft/winget-pkgs#521102](https://github.com/microsoft/winget-pkgs/pull/521102)）— 合併後即可透過 `winget install waystone`（或 `winget install prism6.Waystone`）安裝。*

### Linux（`x86_64` 與 `aarch64` ARM64，支援 X11 與 Wayland）

1. **AppImage *（通用版）***：前往 [GitHub Releases](https://github.com/paulwongkwan/Waystone/releases/tag/v1.0.1) 下載 **`Waystone-1.0.1-linux-x86_64.AppImage`**（或 **`-linux-aarch64.AppImage`**），然後執行：
   ```bash
   chmod +x Waystone-1.0.1-linux-x86_64.AppImage
   ./Waystone-1.0.1-linux-x86_64.AppImage
   ```
2. **Debian / Ubuntu（`.deb`）**：
   ```bash
   sudo apt install ./Waystone-1.0.1-linux-amd64.deb   # ARM64 請改用 Waystone-1.0.1-linux-arm64.deb
   ```
3. **Arch Linux（`PKGBUILD`）**：
   ```bash
   curl -LO https://raw.githubusercontent.com/paulwongkwan/Waystone/main/packaging/aur/PKGBUILD
   makepkg -si
   ```
4. **免安裝壓縮檔**：下載 **`Waystone-1.0.1-linux-x86_64.tar.gz`**（或 **`-linux-aarch64.tar.gz`**）解壓後執行 `./waystone`。資料儲存於 `~/.config/Waystone/`（或 `$XDG_CONFIG_HOME/Waystone/`）。

### 從原始碼建置（Windows 與 Linux；macOS 可自行從原始碼建置）

**建置需求**：
- Rust 工具鏈（`rustup` / `cargo` 1.80+）— Windows 須安裝 MSVC 建置工具；Debian/Ubuntu Linux 須安裝 `pkg-config libssl-dev libfontconfig1-dev libxkbcommon-dev libxcb-shape0-dev libxcb-xfixes0-dev`（於 macOS 本地建置則須 Xcode Command Line Tools）
- 選用（編譯 Windows `.exe` 安裝檔）：[Inno Setup 6](https://jrsoftware.org/isinfo.php)（`ISCC.exe`）

```powershell
# Windows (x64 或 arm64)
cargo test --workspace
cargo build --release
.\target\release\waystone.exe
.\scripts\build-installer.ps1 -Version "1.0.1" -Arch x64
.\scripts\build-installer.ps1 -Version "1.0.1" -Arch arm64
```

```bash
# Linux (x86_64 或 aarch64)
cargo test --workspace
bash scripts/build-linux.sh 1.0.1
```

### 執行期選用前置需求 *（視乎啟用的 MCP 類型）*

| MCP 伺服器類型 | 前置需求 |
| :--- | :--- |
| Node.js stdio 伺服器（`playwright`、`chrome-devtools`、`firebase`、`mongodb-atlas`） | [Node.js 20+](https://nodejs.org/)（`npx` 須在 `PATH` 內） |
| Python `uvx` stdio 伺服器（`git`） | [`uv` / `uvx`](https://docs.astral.sh/uv/)（`uvx` / `uvx.exe`） |
| 遠端 OAuth / Google Workspace | Google Chrome（用於 OAuth 瀏覽器登入；macOS 若未安裝則回退至系統預設瀏覽器） |

---

## 🚀 快速上手指南

### 1. 啟動與系統匣／選單列操作

- 啟動 Waystone 會同時開啟介面、系統匣／選單列圖示及本機閘道 `http://127.0.0.1:18964/mcp`。
- 啟用「最小化至系統匣／選單列」後，關閉視窗會轉入背景待機（僅佔約 4–8 MB RAM）；點擊系統匣或選單列圖示即可快速切換分頁、開關 **開機／登入自動啟動** 或 **結束 Waystone**。

### 2. 連接 AI 用戶端（**AI 用戶端** 分頁）

Waystone 會自動掃描以下 **21 款** Windows / macOS 用戶端設定檔位置：

| 用戶端 | Windows 設定檔路徑 | macOS 設定檔路徑 | 欄位 |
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

在偵測到的用戶端上選擇 **Streamable HTTP**（`http://127.0.0.1:18964/mcp`，預設）或 **Stdio**（`waystone stdio`），為每款用戶端獨立揀選 **導引模式**（`無` / `技能` / `技能 + 規則`，附即時 Token 預估），再切換 **已連接** 即可。

### 3. 啟用、設定與檢查伺服器（**伺服器目錄**／**我的目錄** 分頁）

- **免驗證伺服器** *（無需必填金鑰的 `npx`/`uvx`、公開文件 HTTP）*：直接開啟 **啟用** 開關即可索引工具。
- **金鑰／權杖伺服器**（`github`、`mongodb-atlas`、`google-developer-knowledge`）：點擊 **啟用** 會開啟設定抽屜要求輸入必填金鑰，儲存後經系統級加密並自動啟用。
- **OAuth 2.1 + DCR 與多帳戶伺服器**（`gitlab`、`figma`、`stripe`、`cloudflare`、`atlassian`、`paypal`、`square`）：
  1. 點擊 **啟用** 後會提示 **使用 Chrome 登入並啟用**（或進入 **帳戶與設定** 新增／切換多個已標籤 OAuth 帳戶，或改用後備 PAT）。
  2. 於 Chrome 完成授權後，Waystone 會自動交換 Token、加密寫入 `secrets.bin`、啟用伺服器並索引工具。
- **檢查與測試** *（工具策略、審批彈窗、測試場與即時日誌）*：
  - 可開啟單一伺服器的 **唯讀模式（Safe Mode）**、開關特定工具、設定高風險工具須經 **人工審批彈窗** 放行。
  - 在 **測試場（Playground）** 預填範例 JSON 直接試跑工具，並於 **日誌（Logs）** 檢視伺服器即時 `stderr` 輸出。
- **自訂 MCP 伺服器**：點擊 **+ 新增自訂伺服器**，可填寫單一 Stdio/HTTP 設定或直接貼上 `mcpServers` / `servers` / `context_servers` JSON。

### 4. 🖱️ 使用 Desktop Pilot（內置電腦操作）

1. 開啟 **伺服器目錄**，將 **Desktop Pilot** 的 **啟用** 開關切為開啟即可（純內置外掛，毋須額外安裝任何執行環境）。
2. *（選用）* 點開 Desktop Pilot 檢查器抽屜，可按需切換 **唯讀模式（Safe Mode）**（僅允許觀測與 `annotate_screen`）、**允許全域實體輸入與快捷鍵**（預設開啟），或 **確定性安全閘門**（`WAYSTONE_DESKTOP_SAFETY_GATE=1`，預設關閉）。
3. 直接指示任何已連接的 AI 用戶端檢視或操作桌面視窗 — 用戶端會透過 `search_tools`（`plugin: "desktop-pilot"`）探索工具並經 `call_tool` 執行。

### 5. 🔐 Google Workspace MCP 設定（透過 Chrome 登入）

所有 **9 個 Google Workspace 伺服器**（`/mcp/v1`）已預設透過 Waystone 的 PKCE OAuth 中繼服務實現開箱即用，並支援 **無狀態 HTTP 表單授權（`2026-07-28`）** *（Token 僅加密儲存於本機，毋須填寫 Client Secret）*：

1. 點擊任一 Google Workspace 伺服器的 **啟用**（或按 **使用 Chrome 登入**）。
2. 於 Chrome 確認授權權限 — 首次登入時點擊「**進階 → 前往 Waystone（不安全）**」即可繼續。
3. *（選用自訂 GCP 專案）* 開啟 **帳戶與設定** 即可覆寫為你自己的 Google Cloud OAuth 2.0 Client ID 與 Client Secret（或直接貼上 `client_secret_*.json`，9 個 Workspace 伺服器共用）。

> **關於 Google OAuth 驗證與 100 位使用者上限：** Waystone 預設的 Google OAuth 用戶端已發佈至 **正式版（In Production）**（Token 不會每 7 天過期），目前屬於**未驗證應用程式**，受 Google 受限權限範圍（Gmail、完整 Drive 搜尋、Chat 訊息紀錄）的 **100 位使用者上限**限制。Google 規定所有使用受限權限的公開應用程式（即使是本機開源桌面應用）每年必須支付第三方 **ADA-CASA 安全審核費用（約 US$540+/年）**。如已達 100 人上限或希望使用個人配額，只需在 **帳戶與設定** 填入自己免費建立的 Google Cloud OAuth Client ID／Secret 即可（小貼士：在你的個人 Cloud Console 點擊「發佈應用程式」，Token 就不會每 7 天過期）。透過 [Buy Me a Coffee](https://buymeacoffee.com/prism6) 或 [PayPal](https://paypal.me/wongkwan) 贊助將用於支付每年的 ADA-CASA 審核費用，讓所有用戶享有免警告、無人數上限的一鍵 Google Workspace 登入！

### 6. 📚 技能目錄（**技能庫** 分頁）

- **官方外部技能**：內置 **36 個來自各官方上游 GitHub 儲存庫的 `SKILL.md`**，完整收錄 **15 項官方 Firebase Agent Skills**（`extension-to-functions-codebase`、`firebase-ai-logic-basics`、`firebase-analytics`、`firebase-app-hosting-basics`、`firebase-auth-basics`、`firebase-basics`、`firebase-crashlytics`、`firebase-data-connect`、`firebase-firestore`、`firebase-hosting-basics`、`firebase-remote-config-basics`、`firebase-security-rules-auditor`、`firebase-ssr`、`firestore-rules-creation`、`xcode-project-setup`），以及 Cloudflare、GitHub、Playwright、Anthropic、Stripe、Google Workspace、Figma、MongoDB、Chrome DevTools、Atlassian 與 Gemini API。
- **以連結新增自訂技能**：輸入 `owner/repo`、GitHub / GitLab tree/blob/raw 網址或 JSON 技能目錄網址，即時顯示匯入與更新進度。
- **監控資料夾與全代理自動投影**：於右上方開關切換技能 **已啟用／已停用**，即會透過 MCP `prompts/*`、`resources/*` 暴露並自動安全投影（或移除）至本機所有 AI 代理的技能資料夾，絕不覆寫你原有的未管理檔案。

---

## ⚙️ 設定與資料儲存位置

預設所有設定與快取均儲存於 Windows 的 **`%APPDATA%\Waystone\`**、macOS 的 **`~/Library/Application Support/Waystone/`** 或 Linux 的 **`~/.config/Waystone/`**（`$XDG_CONFIG_HOME/Waystone/`）：

| 檔案／資料夾 | 用途 |
| :--- | :--- |
| `config.toml` | 閘道連接埠（`18964`）、語言（`en` / `zh-HK`）、主題、系統匣／選單列及開機啟動選項、工具審批策略、已啟用伺服器、技能連結與監看資料夾 |
| `waystone.db` | SQLite FTS5 資料庫，儲存 MCP 工具目錄、技能內容與索引、投影紀錄及閘道調用日誌 |
| `secrets.bin` | 經加密儲存的 OAuth Token、Client Secret、PAT 與環境變數金鑰（Windows 使用 **DPAPI**；macOS 使用 **鑰匙圈 + AES-256-GCM**；Linux 使用 **密鑰服務 + AES-256-GCM**） |
| `plugins/` | 官方外部 `SKILL.md` 本機快取 |
| `linked-skills/` | 透過連結匯入的自訂技能及附屬檔案 |
| `logs/YYYY_MM_DD.log` | 當日除錯日誌（例如 `logs/2026_12_10.log`）；前幾日的舊日誌會於啟動及換日後自動刪除 |
| `data_dir.txt` *(位於預設資料目錄)* | 於 **設定** 頁面自訂資料目錄時寫入的路徑指標檔 |

你亦可隨時於 **設定** 頁面更改資料目錄，或透過 `WAYSTONE_DATA_DIR` 環境變數覆寫。

---

## 💻 CLI 模式、閘道 Meta-Tools 與 REST API

### CLI 執行模式

*（Windows 使用 `waystone.exe`；macOS 使用 `/Applications/Waystone.app/Contents/MacOS/waystone` 或 `waystone`。）*

- `waystone` — 啟動完整桌面介面、系統匣／選單列與 HTTP/Skill 閘道（`http://127.0.0.1:18964`）。
- `waystone --minimized` — 啟動後直接縮小至系統匣／選單列（開機啟動預設參數）。
- `waystone --port <PORT>` — 指定本機監聽連接埠。
- `waystone daemon` — 僅在背景無介面執行 Streamable HTTP (`/mcp`) 與 Skill Gateway。
- `waystone stdio` — 超輕量 stdio JSON-RPC 橋接模式（如閘道尚未啟動會自動喚起背景 daemon）。
- `waystone sync-routers` — 重新同步已連接 AI 用戶端的 Waystone 路由技能。

### MCP 閘道端點（`POST /mcp` 或 `stdio`）

- **工具與技能 Meta-Tools（5 個，預設自動放行）**：`search_tools` *（同時搜尋 MCP 工具與技能）*、`call_tool`、`load_skill`、`add_tool`、`remove_tool`
- **技能協定通道**：`prompts/list`、`prompts/get`、`resources/list`、`resources/read`（支援附屬檔案）、`skills/list`、`skills/get`、`resources/directory/read`（`io.modelcontextprotocol/skills`）

### Skill Gateway REST API（`http://127.0.0.1:18964/api/skills...`）

- `GET /api/skills` — 混合搜尋、篩選（`owner`、`category`、`tags`、`available`）、排序（`name` / `usage`）與分頁
- `GET /api/skills/{qualifiedName}` — 讀取指定技能詳情與檔案清單
- `GET /api/skills/stats` — 技能總數與使用統計
- `GET /api/skills/owners` — 各作者／組織統計
- `POST /api/skills/metadata` — 批量查詢 1–100 個技能的中繼資料
- `GET /api/skills/facets` — 依目前篩選條件計算分類、標籤與作者分佈

---

## 🛠️ 常見問題排查

- **macOS 顯示「無法打開 Waystone」或「檔案已損毀」**：因為 `.dmg` 採用 Ad-hoc 簽章，請於終端機執行 `xattr -cr /Applications/Waystone.app`，或對應用程式按 **右鍵 → 打開**。
- **首次啟用 stdio 伺服器（`npx` / `uvx`）失敗**：請確認已安裝 [Node.js 20+](https://nodejs.org/) 或 [`uv`](https://docs.astral.sh/uv/)。Waystone 會於獨立中性工作目錄啟動 `npx`，避免使用者家目錄的舊版 `node_modules`（例如舊版 `firebase-tools`）遮蔽 `@latest`；macOS 版即使由 Finder 啟動亦會自動搜尋 Homebrew（`/opt/homebrew/bin`）、`nvm`、`volta`、`asdf` 與 `mise` 路徑；Windows 若先前中斷下載導致 `%LOCALAPPDATA%\npm-cache\_npx` 殘留損壞快取，刪除後按 **重新整理工具** 即可。
- **啟用 Playwright 後未立即開啟瀏覽器**：屬正常現象。啟用時只會註冊 `browser_*` 工具，實際瀏覽器只在 AI 代理或測試場呼叫工具時啟動。
- **連接埠 `18964` 已被佔用**：於 **設定** 頁面修改連接埠，或使用 `waystone --port <PORT>` 啟動。

---

## 🌐 MCP 目錄收錄

Waystone 已獲以下公開 MCP 目錄收錄：

- **[mcpservers.org](https://mcpservers.org/servers/paulwongkwan/waystone)** — [![Listed on mcpservers.org](https://mcpservers.org/badge.svg)](https://mcpservers.org/servers/paulwongkwan/waystone)
- **[Glama MCP 目錄](https://glama.ai/mcp/servers/paulwongkwan/Waystone)** — 瀏覽伺服器資訊與品質評估，或配合 [Glama MCP Inspector](https://glama.ai/mcp/inspector) 線上測試。

<a href="https://glama.ai/mcp/servers/paulwongkwan/Waystone">
  <img width="380" height="200" src="https://glama.ai/mcp/servers/paulwongkwan/Waystone/badge" alt="Waystone MCP server" />
</a>

---

## 📄 授權條款

MIT — 詳見 [LICENSE](LICENSE)。
