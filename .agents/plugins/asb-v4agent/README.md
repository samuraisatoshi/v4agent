# `asb-v4agent` Workspace Plugin

Project-scoped Antigravity plugin for `/Users/jfoc/Development/v4agent`.

## What It Provides

- **Isolated ASB MCP Servers (`v4agent-asb-*`)**: Launches dedicated stdio MCP server instances with `ASB_WORKSPACE_ID=v4agent` so Kanban, Code, and Workspace operations never collide with concurrent ASB sessions (such as `agent-c`).
- **Project Guardrails (`rules/AGENTS.md`)**: Enforces ASB workspace routing, strict separation of `v4stream`/`v4stream-ffi` from `v4agent`, zero comments in code, and ASD-STE1000 documentation.
