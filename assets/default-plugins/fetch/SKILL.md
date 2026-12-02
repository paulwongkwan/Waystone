---
name: web-doc-research
qualifiedName: waystone/web-doc-research
owner: waystone
category: web
tags: [fetch, http, docs, markdown]
version: "1.0"
plugin: fetch
description: Fetch public web pages and documentation URLs cleanly as stripped Markdown/text via Waystone's native Rust fetch plugin.
---
# Web Documentation Research

1. Call `call_tool` on `fetch__fetch_url` with `{ "url": "https://...", "max_chars": 24000 }`.
2. HTML `<script>`, `<style>`, and boilerplate tags are stripped automatically into clean readable text.
3. Prefer specific documentation pages over root homepages to stay concise in context.
