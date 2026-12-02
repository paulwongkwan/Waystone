---
name: browser-e2e-automation
qualifiedName: waystone/browser-e2e-automation
owner: waystone
category: browser
tags: [playwright, browser, testing, automation]
version: "1.0"
plugin: playwright
description: Automate real browser navigation, DOM inspection, screenshots, and E2E verification via Playwright MCP.
---
# Browser E2E Automation (Playwright)

1. Call `search_tools` (`query: "playwright navigate click snapshot"`) to inspect available browser tools.
2. Prefer accessibility snapshots (`browser_snapshot`) over raw HTML dumps when locating interactive elements.
3. Close browser pages cleanly after verification to free memory.
