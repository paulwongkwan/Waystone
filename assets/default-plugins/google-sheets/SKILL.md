---
name: google-sheets-ops
qualifiedName: waystone/google-sheets-ops
owner: waystone
category: workspace
tags: [google-workspace, sheets, spreadsheets, oauth]
version: "1.0"
plugin: google-sheets
description: Read ranges, inspect sheet tabs, update cells, and append rows via the official Google Sheets remote MCP server.
---
# Google Sheets MCP Operations

1. Configure your shared Google Cloud OAuth 2.0 Client ID & Client Secret in Waystone (`Setup / Configure`) and complete **"Sign in with Chrome"**.
2. Discover Sheets tools via `search_tools` with `plugin: "google-sheets"`.
3. Always inspect sheet names and header rows before writing A1 ranges or formulas so existing columns stay aligned.
