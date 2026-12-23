# Workbench Integrations (MCP and ACP)

This guide helps researchers and lab scientists connect `v4agent` and `v4stream` to everyday AI workbenches without deep DevOps setup. Every configuration below keeps your raw `.v4z` genomic files on local storage.

---

## 1. Choose Your Connection Mode (2-Minute Guide)

Pick the single mode that matches your workbench:

| Workbench / Use Case | Mode | Command | Network Port |
| :--- | :--- | :--- | :--- |
| Claude Desktop, Claude Code, Codex, OpenCode, Antigravity (Desktop & `agy` CLI), Cursor | Local `stdio` MCP | `v4agent mcp-stdio` | None |
| ACP orchestrators, xAI Grok clients, notebooks, local HTTP MCP | Local HTTP gateway | `v4agent serve --bind 127.0.0.1:8080` | `8080` (localhost) |
| Dedicated binary DNA streaming to scientific scripts | gRPC data plane | `v4agent grpc --bind 127.0.0.1:50051` | `50051` (localhost) |

> **Tip for first-time users:** Run `v4agent setup` to launch the interactive TUI wizard. It detects installed workbenches, previews config merges, creates timestamped backups, and runs `v4agent doctor`. For manual setup, start with `v4agent mcp-stdio`.

Install prebuilt binaries via Homebrew (`brew tap samuraisatoshi/tap && brew trust samuraisatoshi/tap && brew install v4agent`), `scripts/install.sh` (macOS/Linux), or `scripts/install.ps1` (Windows). Alternatively, build from source once and note the absolute path:

```sh
cargo build --release --workspace
realpath target/release/v4agent
```

---

## 2. Step-by-Step Workbench Setup (MCP)

Replace `/ABSOLUTE/PATH/TO/v4agent` with the path printed above.

### Claude Desktop

Open `~/Library/Application Support/Claude/claude_desktop_config.json` (macOS) or `%APPDATA%\Claude\claude_desktop_config.json` (Windows), add this entry, and restart Claude Desktop:

```json
{
  "mcpServers": {
    "v4agent": {
      "command": "/ABSOLUTE/PATH/TO/v4agent",
      "args": ["mcp-stdio"]
    }
  }
}
```

### Claude Code CLI

Run one command in your terminal:

```sh
claude mcp add v4agent -- /ABSOLUTE/PATH/TO/v4agent mcp-stdio
claude mcp list
```

### OpenAI Codex CLI and OpenAI Agents

Register `v4agent` from the CLI:

```sh
codex mcp add v4agent -- /ABSOLUTE/PATH/TO/v4agent mcp-stdio
```

Or add this table to `~/.codex/config.toml` (global) or `<project>/.codex/config.toml` (trusted workspace):

```toml
[mcp_servers.v4agent]
command = "/ABSOLUTE/PATH/TO/v4agent"
args = ["mcp-stdio"]
```

For custom OpenAI Python scripts or notebooks, start `v4agent serve --bind 127.0.0.1:8080` and call `/mcp` or `/acp` over HTTP:

```python
import json
import urllib.request

payload = {
    "requestId": "lab-check-001",
    "action": "inspect",
    "arguments": {"archiveUri": "/data/GRCz11.v4z"},
}
req = urllib.request.Request(
    "http://127.0.0.1:8080/acp",
    data=json.dumps(payload).encode("utf-8"),
    headers={"Content-Type": "application/json"},
    method="POST",
)
with urllib.request.urlopen(req) as resp:
    print(json.dumps(json.loads(resp.read()), indent=2))
```

### OpenCode

Add `v4agent` under `mcp.servers` in `~/.config/opencode/opencode.jsonc` (global) or `opencode.json` (project root):

```jsonc
{
  "$schema": "https://opencode.ai/config.json",
  "mcp": {
    "servers": {
      "v4agent": {
        "type": "local",
        "command": ["/ABSOLUTE/PATH/TO/v4agent", "mcp-stdio"],
        "disabled": false
      }
    }
  }
}
```

### Google Antigravity (Desktop and `agy` CLI)

For **Antigravity CLI (`agy`)**, register `v4agent` directly over local `stdio` MCP:

```sh
agy mcp add v4agent /ABSOLUTE/PATH/TO/v4agent mcp-stdio
agy mcp list
```

To connect `agy` to a running `v4agent serve --bind 127.0.0.1:8080` HTTP gateway instead:

```sh
agy mcp add v4agent-http http://127.0.0.1:8080/mcp
```

For **Antigravity Desktop**, add `v4agent` to `~/.gemini/antigravity/mcp_config.json` and reload the MCP pane:

```json
{
  "mcpServers": {
    "v4agent": {
      "command": "/ABSOLUTE/PATH/TO/v4agent",
      "args": ["mcp-stdio"]
    }
  }
}
```

### Cursor

Add `v4agent` to `~/.cursor/mcp.json` (global) or `.cursor/mcp.json` (project root) and restart Cursor:

```json
{
  "mcpServers": {
    "v4agent": {
      "command": "/ABSOLUTE/PATH/TO/v4agent",
      "args": ["mcp-stdio"]
    }
  }
}
```

---

## 3. ACP Integration (`POST /acp`) for Multi-Agent Orchestrators

The Agent Communication Protocol (ACP) endpoint lets orchestrators, notebooks, or custom scientific agents invoke the exact same four Stage-1 tools using simple JSON envelopes.

Start the local HTTP gateway:

```sh
./target/release/v4agent serve --bind 127.0.0.1:8080
```

Send an ACP request to inspect a compressed `.v4z` archive without expanding it:

```sh
curl -sS -X POST http://127.0.0.1:8080/acp \
  -H "Content-Type: application/json" \
  -d '{
    "requestId": "req-001",
    "action": "inspect",
    "arguments": { "archiveUri": "/data/GRCz11.v4z" }
  }'
```

Supported `action` values match MCP tool names exactly: `inspect`, `search_headers`, `ontological_diff`, and `issue_slice_ticket`. Responses return `requestId`, `status` (`"ok"` or `"error"`), `stage` (`1`), `contentType` (`"application/protojson"`), and `payload`.

---

## 4. xAI Grok (MCP and ACP Integration)

`v4agent` exposes only `MCP`, `ACP`, `ConnectRPC`, and `gRPC` protocol endpoints. It includes no built-in messaging or chat-platform connectors.

Connect any xAI Grok client, agent, or build workflow to Stage-1 metadata while keeping raw `.v4z` archives strictly on local storage:

```mermaid
flowchart LR
    GROK["xAI Grok Client / Agent"]
    V4A["v4agent Stage 1 (MCP / ACP)"]
    IDX["Local .v4z Footer Index"]
    PIPE["Stage 2 Local Pipeline (v4stream / gRPC / C99)"]

    GROK --> V4A
    V4A --> IDX
    V4A -->|"Compact metadata + SliceTicket"| GROK
    GROK -->|"Pass ticket locally"| PIPE
```

### Option A: Local HTTP MCP or ACP (`v4agent serve`)

Start the local gateway when your Grok agent or build script runs on the same machine:

```sh
./target/release/v4agent serve --bind 127.0.0.1:8080
```

- Point MCP-compatible clients to `http://127.0.0.1:8080/mcp`.
- Point ACP-compatible orchestrators to `http://127.0.0.1:8080/acp`.

### Option B: xAI SDK Remote MCP Connector

When calling Grok through the xAI SDK, pass `v4agent` as an MCP tool:

```typescript
const response = await xai.chat.completions.create({
  model: "grok-4.7",
  messages: [
    { role: "user", content: "Inspect /data/GRCz11.v4z and list matching TP53 records." }
  ],
  tools: [
    {
      type: "mcp",
      server_url: "https://YOUR-AUTHENTICATED-TUNNEL.example.org/mcp",
      server_label: "v4agent",
      authorization: "Bearer YOUR_ACCESS_TOKEN"
    }
  ]
});
```

> **Security rule:** Keep `v4agent serve` bound to `127.0.0.1` by default. Expose it remotely only through an authenticated HTTPS tunnel (such as Cloudflare Tunnel) with strict access control.

---

## 5. 30-Second Sanity Check

Run these three commands if an integration does not respond:

```sh
# 1. Confirm the archive footer is readable locally
./target/release/v4stream inspect -i /data/GRCz11.v4z | head -n 20

# 2. Confirm the HTTP gateway is healthy
curl -sS http://127.0.0.1:8080/healthz

# 3. Confirm ACP dispatches Stage-1 metadata cleanly
curl -sS -X POST http://127.0.0.1:8080/acp \
  -H "Content-Type: application/json" \
  -d '{"requestId":"smoke-1","action":"inspect","arguments":{"archiveUri":"/data/GRCz11.v4z"}}'
```

### Common Mistakes

- **Relative binary path:** Always use the full absolute path to `v4agent` in JSON and TOML configs.
- **Wrong argument name:** Use camelCase JSON keys (`archiveUri`, `tagFilters`, `preferredFormat`, `requestId`).
- **Missing executable permission:** Run `chmod +x /ABSOLUTE/PATH/TO/v4agent` if you copied a prebuilt binary.
- **Expecting raw sequences in prompts:** Stage-1 MCP and ACP intentionally return metadata only; extract raw bases in Stage 2 using `v4stream slice` or `StreamSlice`.
