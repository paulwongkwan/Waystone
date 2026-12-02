---
name: knowledge-graph-memory
qualifiedName: waystone/knowledge-graph-memory
owner: waystone
category: memory
tags: [memory, knowledge-graph, persistence]
version: "1.0"
plugin: memory
description: Persist entities, observations, and relationships across coding sessions using the official MCP Memory knowledge graph server.
---
# Knowledge Graph Memory Playbook

1. Discover memory tools via `search_tools` (`query: "memory entity graph"`).
2. Always search existing nodes (`search_nodes` / `read_graph`) before creating duplicate entities.
3. Store atomic, factual observations attached to clearly named entities (project, person, service, decision).
