---
name: timezone-scheduling
qualifiedName: waystone/timezone-scheduling
owner: waystone
category: utilities
tags: [time, timezone, scheduling, utc]
version: "1.0"
plugin: time
description: Query current UTC/local time and convert timestamps accurately across IANA timezones using Waystone's native time plugin.
---
# Timezone & Scheduling

1. Use `time__get_current_time` with an optional IANA timezone (e.g. `America/New_York`, `Asia/Taipei`, `Europe/Berlin`, `UTC`).
2. Use `time__convert_timezone` to convert RFC3339 or `YYYY-MM-DD HH:MM` timestamps between `from_tz` and `to_tz`.
