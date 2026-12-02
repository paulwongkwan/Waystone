---
name: sentry-error-triage
qualifiedName: waystone/sentry-error-triage
owner: waystone
category: observability
tags: [sentry, errors, stacktrace, oauth]
version: "1.0"
plugin: sentry
description: Investigate production exceptions, stack traces, and release regressions using Sentry's OAuth-protected remote MCP server.
---
# Sentry Error Triage

1. Sign in to Sentry via Waystone's "Sign in with Chrome" button.
2. Use `search_tools` (`query: "sentry issue event"`).
3. Inspect the latest event stack trace and release tag before correlating with local source files.
