---
name: supabase-postgres-workflow
qualifiedName: antigravity/supabase-postgres-workflow
owner: antigravity
category: database
tags: [supabase, postgres, sql, auth, oauth]
version: "1.0"
plugin: supabase
description: Query Supabase Postgres schemas, run migrations, inspect RLS policies, and manage Edge Functions via Supabase's official MCP server.
---
# Supabase & Postgres Workflow

1. Sign in to Supabase via Waystone's **"Sign in with Chrome"** button.
2. Call `search_tools` (`query: "supabase sql table migration"`).
3. Always inspect existing Row-Level Security (RLS) policies and run read-only `SELECT` checks before applying schema migrations.
