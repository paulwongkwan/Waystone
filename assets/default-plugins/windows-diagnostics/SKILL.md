---
name: windows-env-triage
qualifiedName: waystone/windows-env-triage
owner: waystone
category: windows
tags: [windows, diagnostics, processes, ports, clipboard]
version: "1.0"
plugin: windows-diagnostics
description: Inspect Windows OS/RAM info, running processes, localhost port availability, and clipboard contents safely using native Win32 tools.
---
# Windows Environment Triage

1. Use `windows-diagnostics__system_info` to check OS version, CPU count, and physical memory usage.
2. Use `windows-diagnostics__list_processes` with an optional `filter` to inspect memory usage of active Windows processes.
3. Use `windows-diagnostics__check_port` to verify whether a local dev server port is listening on `127.0.0.1`.
4. Use `windows-diagnostics__read_clipboard` when the user asks you to examine copied text or stack traces.
