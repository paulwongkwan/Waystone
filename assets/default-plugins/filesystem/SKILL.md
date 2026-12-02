---
name: safe-workspace-exploration
qualifiedName: waystone/safe-workspace-exploration
owner: waystone
category: filesystem
tags: [files, workspace, search, read]
version: "1.0"
plugin: filesystem
description: Explore local Windows folders, inspect file metadata, and search files safely using the Waystone built-in filesystem plugin without spawning external processes.
---
# Safe Workspace Exploration

Use the built-in `filesystem` MCP plugin via `call_tool` to inspect files in permitted directories:

1. Call `search_tools` with `"filesystem"` or call `filesystem__list_directory` first to understand the directory layout.
2. Narrow large directories using `filesystem__search_files` with glob patterns (e.g. `*.rs`, `*.toml`) instead of listing huge trees recursively.
3. Read targeted files with `filesystem__read_file` using `start_line` and `max_lines` for large files.
4. Keep directory roots scoped in Waystone's plugin settings; sensitive user credential directories (`.ssh`, `.aws`, `Windows\System32`) are blocked by default.
