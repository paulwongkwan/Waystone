---
name: github-pr-review
qualifiedName: waystone/github-pr-review
owner: waystone
category: vcs
tags: [github, pull-request, code-review, pat]
version: "1.0"
plugin: github
description: Review GitHub pull requests, changed files, CI check runs, and review comments using the remote GitHub MCP plugin.
---
# GitHub Pull Request Review

1. Ensure the `github` plugin is configured with a GitHub Personal Access Token (`GITHUB_PAT`) in Waystone.
2. Discover tools via `search_tools` (`query: "github pull request"`).
3. Fetch PR metadata, changed files, and review threads before posting constructive inline feedback.
