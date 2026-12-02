---
name: cloudflare-platform-ops
qualifiedName: antigravity/cloudflare-platform-ops
owner: antigravity
category: cloud
tags: [cloudflare, workers, r2, d1, oauth]
version: "1.0"
plugin: cloudflare
description: Manage Cloudflare Workers, KV, D1, R2, and DNS configurations through Cloudflare's OAuth-protected remote MCP server.
---
# Cloudflare Platform Operations

1. Sign in to Cloudflare via Waystone's **"Sign in with Chrome"** button (`cloudflare` plugin).
2. Use `search_tools` (`query: "cloudflare workers d1 r2"`) to locate account and resource tools.
3. Verify target account ID and staging/production bindings before mutating Workers or DNS records.
