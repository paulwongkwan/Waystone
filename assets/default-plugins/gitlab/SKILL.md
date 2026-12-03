---
name: gitlab-dev-workflow
qualifiedName: waystone/gitlab-dev-workflow
owner: waystone
category: vcs
tags: [gitlab, merge-requests, issues, ci, oauth]
version: "1.0"
plugin: gitlab
description: Inspect repositories, issues, merge requests, and CI pipelines via the official GitLab remote MCP server.
---
# GitLab MCP Developer Workflow

1. Enable **GitLab** in Waystone and click **"Sign in with Chrome"** to authorize via OAuth 2.0 Dynamic Client Registration (`mcp` scope) or configure a fine-grained PAT with MCP Execute permission.
2. Discover GitLab tools via `search_tools` with `plugin: "gitlab"`.
3. Inspect project IDs, merge request diffs, and pipeline job statuses before posting comments or modifying repository state.
