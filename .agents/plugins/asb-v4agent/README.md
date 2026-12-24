# `asb-v4agent` Workspace Plugin

Project-scoped Antigravity plugin for `/Users/jfoc/Development/v4agent`.

## What It Provides

- **Isolated UKAR MCP Servers (`v4agent-ukar-*`)**: Connects to UKAR Streamable HTTP endpoints (`http://127.0.0.1:6583/mcp/<domain>?tool_style=underscore&workspace_id=v4agent`) so Kanban, Code, and Workspace operations stay bound to `workspace_id=v4agent`.
- **Project Guardrails (`rules/AGENTS.md`)**: Enforces UKAR workspace routing, strict separation of `v4stream`/`v4stream-ffi` from `v4agent`, zero comments in code, and ASD-STE1000 documentation.
