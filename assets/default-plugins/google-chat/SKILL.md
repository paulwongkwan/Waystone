---
name: google-chat-ops
qualifiedName: waystone/google-chat-ops
owner: waystone
category: workspace
tags: [google-workspace, chat, messaging, oauth]
version: "1.0"
plugin: google-chat
description: Search Google Chat spaces, read threads/memberships, and post messages via the official Google Chat remote MCP server.
---
# Google Chat MCP Operations

1. Configure your shared Google Cloud OAuth 2.0 Client ID & Client Secret in Waystone (`Setup / Configure`) and complete **"Sign in with Chrome"**. Write operations also require configuring the Chat app in your Google Cloud project.
2. Discover Chat tools via `search_tools` with `plugin: "google-chat"`.
3. Confirm target space and message text before posting replies to shared team channels.
