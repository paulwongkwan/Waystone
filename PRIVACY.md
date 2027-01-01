# Privacy Policy — Waystone

**Effective Date:** January 1, 2027  
**Publisher:** prism6 (`paulwongkwan/Waystone`)  
**Repository:** https://github.com/paulwongkwan/Waystone

Waystone is a local-first, open-source MCP (Model Context Protocol) & Agent Skills Gateway with built-in Computer Use (**Desktop Pilot**). This privacy policy explains what data Waystone accesses, persists, or transmits on your device, how that data is protected, and how you can control or delete it.

---

## 1. Local-First Principle & Zero Developer Telemetry

- Waystone runs locally on your machine and binds its MCP HTTP gateway to `127.0.0.1` (localhost) only.
- Waystone does **not** include third-party analytics SDKs, advertising trackers, crash-telemetry uploads, or behavioral profiling.
- We do **not** sell, rent, or transfer your personal, account, or device data to third parties or data brokers.

---

## 2. Local App-Owned Persistence

Waystone stores its configuration and operational state strictly on your local device inside its data directory (`%APPDATA%\Waystone\` on Windows, `~/.config/Waystone/` on Linux, or a custom Data Directory you choose in Settings):

- **Configuration (`config.toml` and `.bak` backups):** Enabled plugins, skill toggles, connected AI client preferences, gateway port, and Settings options.
- **Local Index Database (`waystone.db`, SQLite):** Indexed MCP tool schemas, Agent Skills metadata, and local activity metadata.
- **Encrypted Credential Vault (`secrets.enc`):** API keys, environment secrets, and OAuth tokens you provide are encrypted at rest on your device using OS-native key protection (Windows DPAPI on Windows, or AES-256-GCM with OS-protected keys on Linux) and are never uploaded to Waystone developer servers.
- **Optional Local Error Logs:** Disabled by default. Only when you explicitly enable error logging in Settings does Waystone write local diagnostic logs to disk; inline tokens and secrets are redacted before writing, and you can clear the logs at any time from Settings.

---

## 3. Desktop Pilot (Computer Use: Accessibility, Screen Capture, OCR & Clipboard)

Desktop Pilot is **disabled by default** (`default_enabled: false`) and only operates when explicitly enabled by you and invoked by a local AI client connected to Waystone:

- **What data is processed:** Depending on the tool invoked, Desktop Pilot may inspect UI Accessibility trees (Windows UI Automation / Linux AT-SPI2 / macOS Accessibility `AXUIElement`), capture screenshots of a window or display (Screen Recording / GDI / DXGI / X11 / Wayland), perform optional local OCR, read or write the system clipboard, and dispatch keyboard/mouse input.
- **Where data goes:** All capture, inspection, and input processing happens **locally on your device**. Results are returned only to the local AI client connected to your `127.0.0.1` Waystone gateway. Waystone itself never uploads screenshots, Accessibility trees, keystrokes, or clipboard data to any Waystone developer server. *(Note: How your chosen AI client processes or sends tool outputs to its configured LLM provider is governed by that AI client's privacy policy.)*
- **Built-in privacy & safety controls:**
  - Password fields are masked/redacted in Accessibility trees and screenshots.
  - Sensitive credential/security applications are blocked by default via the SafetyGate denylist.
  - Destructive actions require explicit confirmation (`confirm: true`), optional Read-Only Safe Mode blocks all mutations, and pressing `Esc` twice immediately latches the kill switch.

---

## 4. AI Client Configuration Management

When you explicitly click **Connect** for a supported local AI client (such as Claude Code, Cursor, VS Code, Codex, Gemini CLI, Windsurf, Zed, etc.), Waystone edits that client's local configuration file—creating rotating local backups first—to register Waystone's `127.0.0.1` endpoint and optional router skill/rule instructions. Clicking **Disconnect** removes Waystone's entries.

---

## 5. Third-Party MCP Plugins & Optional Google Workspace OAuth Relay

- All bundled MCP plugins are **disabled by default**. When you enable a plugin, Waystone connects directly from your device to that local stdio server or remote MCP/API service (for example, Google Workspace, Cloudflare, GitHub, or custom servers you add). Data exchanged with third-party services is governed by those providers' privacy policies.
- **Google Workspace OAuth (optional):** If you sign in to Google Workspace plugins using Waystone's built-in OAuth flow, Waystone uses OAuth 2.1 Authorization Code + PKCE (`S256`) with a localhost callback (`127.0.0.1`). Where an optional stateless OAuth token-exchange relay is used to complete the desktop client exchange with `https://oauth2.googleapis.com/token`, the relay operates strictly in memory and never logs, caches, or stores OAuth tokens, authorization codes, emails, files, or account content. Waystone's use of Google APIs adheres to the [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy), including the Limited Use requirements. You may also configure your own Google Cloud OAuth Client ID and Secret inside Waystone.

---

## 6. Optional Network Requests

- **Update Checks:** When enabled in Settings (can be turned off at any time), Waystone queries the public GitHub Releases API (`https://api.github.com/repos/paulwongkwan/Waystone/releases/latest`) to check if a newer release is available.
- **Linked Skills:** Only when you manually add a remote skill URL does Waystone fetch that repository's skill markdown/files from the URL you specified.

---

## 7. Data Retention, Control & Deletion

Because Waystone stores user data locally on your device:

- You can disable Desktop Pilot or any plugin, sign out of connected OAuth accounts (immediately deleting local tokens), or clear local error logs at any time inside Waystone.
- You can revoke Google Workspace permissions at any time at https://myaccount.google.com/permissions.
- Uninstalling Waystone and deleting your local Waystone data directory (`%APPDATA%\Waystone\` on Windows or `~/.config/Waystone/` on Linux) permanently removes all locally stored configuration, database indices, logs, and encrypted credentials.

---

## 8. Policy Updates & Contact

Updates to this privacy policy will be published in `PRIVACY.md` in the Waystone repository with a revised effective date.

For privacy questions or inquiries, please open an issue at:  
https://github.com/paulwongkwan/Waystone/issues
