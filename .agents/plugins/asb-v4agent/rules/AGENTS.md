# Project Rules — `v4agent` Orchestrator Workspace

1. **ASB Workspace Isolation**:
   - Always use the project-scoped `v4agent-asb-*` MCP servers (`v4agent-asb-kanban`, `v4agent-asb-workspace`, `v4agent-asb-code`, `v4agent-asb-data`, `v4agent-asb-infra`, `v4agent-asb-security`, `v4agent-asb-system`) instead of unprefixed global `asb-*` servers.
   - Always pass `workspace_id: "v4agent"` (`workspaceId: "v4agent"`) on ASB orchestrator operations. Component workspaces are `v4zip` (`/Users/jfoc/Development/v4zip`) and `v4stream` (`/Users/jfoc/Development/v4agent/crates/v4stream`).

2. **Strict Acyclic Architecture (DDD / Hexagonal / SOLID)**:
   - `crates/v4stream`, `crates/v4stream-ffi`, `crates/v4proto`, and `crates/v4zip-sys` MUST NOT depend on `crates/v4agent`, LLM/MCP/ACP libraries, or `tokio`/`tonic`.
   - `crates/v4stream-ffi` MUST export a clean C99 header (`include/v4stream.h`) and `staticlib`/`cdylib` (`libv4stream`) usable directly from native C programs without `v4agent`.

3. **Code Hygiene & Documentation Protocol**:
   - Write zero comments in source code files (`.rs`, `.c`, `.h`, `.cpp`, `.hpp`, `.proto`, `.spock`, `CMakeLists.txt`).
   - Follow **ASD-STE1000** across all Markdown documentation, release notes, benchmark reports, and ASB Kanban v2 cards (`<= 25` words per descriptive sentence, `<= 20` words per criterion sentence, active voice, one metric per table column).
