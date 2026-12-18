# Workbench Integrations (MCP, ACP, and Multi-Channel Bots)

This guide helps researchers and lab scientists connect `v4agent` and `v4stream` to everyday AI workbenches without deep DevOps setup. Every configuration below keeps your raw `.v4z` genomic files on local storage.

---

## 1. Choose Your Connection Mode (2-Minute Guide)

Pick the single mode that matches your workbench:

| Workbench / Use Case | Mode | Command | Network Port |
| :--- | :--- | :--- | :--- |
| Claude Desktop, Claude Code, Codex, OpenCode, Antigravity, Cursor | Local `stdio` MCP | `v4agent mcp-stdio` | None |
| Multi-agent workflows, OpenClaw/Grok bots, ACP scripts, ConnectRPC | Local HTTP gateway | `v4agent serve --bind 127.0.0.1:8080` | `8080` (localhost) |
| Dedicated binary DNA streaming to scientific scripts | gRPC data plane | `v4agent grpc --bind 127.0.0.1:50051` | `50051` (localhost) |

> **Tip for first-time users:** Start with `v4agent mcp-stdio`. It opens zero network ports and launches automatically when your AI app opens.

Before editing any config file, build the release binaries once and note the absolute path (for example `/Users/you/v4agent/target/release/v4agent` on macOS or `/home/you/v4agent/target/release/v4agent` on Linux):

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

### Google Antigravity

Add `v4agent` to `~/.gemini/antigravity/mcp_config.json` and reload the MCP pane:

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

The Agent Communication Protocol (ACP) endpoint lets orchestrators, notebooks, or custom scientific bots invoke the exact same four Stage-1 tools using simple JSON envelopes.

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

## 4. xAI Grok and OpenClaw (Clawdbot) as a Multimedia Research Interface

Scientists can pair **xAI Grok** with **OpenClaw** (formerly Clawdbot) to query local `.v4z` archives from chat, voice, or mobile channels (Telegram, WhatsApp, Slack, or Discord). Your raw DNA stays strictly on local storage while chat channels carry only concise metadata, evaluation tables, and signed slice tickets.

```mermaid
flowchart LR
    CH["Chat / Voice / Mobile (Telegram, WhatsApp, Slack, Discord)"]
    BOT["OpenClaw + xAI Grok"]
    V4A["v4agent Stage 1 (MCP / ACP)"]
    IDX["Local .v4z Footer Index"]
    PIPE["Stage 2 Local Pipeline (v4stream / gRPC / C99)"]

    CH --> BOT
    BOT --> V4A
    V4A --> IDX
    BOT -->|"Compact summary + ticket"| CH
    BOT -->|"Trigger local extraction"| PIPE
```

### Option A: OpenClaw with Local `stdio` or HTTP MCP (Recommended)

Configure `v4agent` inside OpenClaw `mcp.servers`. Use `stdio` when OpenClaw runs on the same workstation as your genomes:

```json
{
  "mcp": {
    "servers": {
      "v4agent-local": {
        "transport": "stdio",
        "command": "/ABSOLUTE/PATH/TO/v4agent",
        "args": ["mcp-stdio"],
        "enabled": true
      }
    }
  }
}
```

If OpenClaw runs in a local container or separate process, start `v4agent serve --bind 127.0.0.1:8080` and connect via `streamable-http`:

```json
{
  "mcp": {
    "servers": {
      "v4agent-http": {
        "transport": "streamable-http",
        "url": "http://127.0.0.1:8080/mcp",
        "enabled": true
      }
    }
  }
}
```

### Option B: xAI Grok SDK Remote MCP Connector

When calling Grok directly through the xAI SDK, pass `v4agent` as a remote MCP tool:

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
- **Expecting raw sequences in chat:** Stage-1 MCP and ACP intentionally return metadata only; extract raw bases in Stage 2 using `v4stream slice` or `StreamSlice`.
