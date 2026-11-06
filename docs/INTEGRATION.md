# Integration Guide

**Audience:** apps and agents that want to use TuiAi — either its AI backend
(chat with tools) or its sandboxed toolset.
**Last updated:** 2026-11-06.

TuiAi exposes two surfaces. Pick by what you need:

| You want… | Surface | Start with |
| :-- | :-- | :-- |
| TuiAi as an **AI backend** (prompt in → streamed reply out, tools included) | HTTP daemon | `tuiai serve` |
| TuiAi's **tools** inside another AI client (Claude Desktop, Cursor, …) | MCP stdio server | `tuiai mcp` |

The MCP server has **no chat**: its `chat` tool is rejected by design because a
model round-trip does not fit stdio tool calls. Everything model-related lives
in the HTTP daemon.

## 1. MCP stdio server (`tuiai mcp`)

Line-delimited JSON-RPC 2.0 over stdin/stdout (protocol `2024-11-05`; no
Content-Length framing, no server-initiated messages). Methods: `initialize`,
`ping`, `tools/list`, `tools/call`.

Register in any MCP host:

```json
{
  "mcpServers": {
    "tuiai": { "command": "tuiai", "args": ["mcp"] }
  }
}
```

Tools in **plan mode (default, read-only)**: `read_file`, `list_files`,
`search_files`, `run_command` (allowlisted, no shell), `fetch_url`,
`web_search`, `graphify`, `project_info`, `git` (read-only), `todo_write`.
`spawn_agent` is agent-loop only (TUI and `POST /chat`); it is filtered out
of the MCP tool list.

Write tools (`write_file`, `edit_file`, `clone_repo`, real shell commands)
require build mode:

```json
{
  "mcpServers": {
    "tuiai": {
      "command": "tuiai",
      "args": ["mcp"],
      "env": { "TUIAI_MCP_BUILD": "1" }
    }
  }
}
```

Tool calls execute with the cwd of the `tuiai mcp` process; writes are
sandboxed to that directory. Every write-capable call is appended to
`mcp-audit.jsonl` (arguments stored as SHA-256 digests). The MCP host owns the
approval UX — enable build mode only for clients that supervise tool calls.

## 2. HTTP daemon (`tuiai serve`)

```bash
tuiai serve --port 8787
```

- Binds **127.0.0.1 only**. Remote access: SSH tunnel or TLS reverse proxy
  (see `docs/DEPLOYMENT_GUIDE.md`); never expose the port directly.
- Auth: `Authorization: Bearer <token>` on every route except `/health`. The
  token is auto-generated into `config.json` (or set per run with `--token`).
- Responses to `POST /chat` are SSE (`text/event-stream`) with keep-alive; one
  named event `agent` per line, `data:` carries the JSON event.

| Route | Method | Purpose |
| :-- | :-- | :-- |
| `/health` | GET | liveness (no auth) |
| `/models` | GET | models available under the active backend |
| `/sessions` | GET | saved sessions (id, title, updated) |
| `/mcp/approvals` | GET | recent audit entries |
| `/chat` | POST | run an agent turn, stream events |
| `/confirm/:id` | POST | resolve a `confirm_required` |

### 2.1 `POST /chat` body

| Field | Type | Default | Meaning |
| :-- | :-- | :-- | :-- |
| `prompt` | string | required | user turn |
| `session` | string? | — | session tag; reusing it resumes that conversation |
| `build` | bool? | config | enable write tools / real shell for this turn |
| `model` | string? | config | per-request model override |
| `auto_approve` | bool? | `false` | approve every confirmation automatically (audited as `auto-approved`) |
| `resume` | bool? | `true` | `false` starts a fresh session under the same tag |

### 2.2 Event stream

Each `data:` payload is `{"type": …}` with `snake_case` tagging:

| `type` | Fields | Notes |
| :-- | :-- | :-- |
| `turn_start` | — | turn began |
| `text_delta` | `text` | assistant reply fragment — concatenate until `turn_end` |
| `thinking_delta` | `text` | model thinking (if provider sends it) |
| `tool_start` | `id, name, preview` | tool about to run |
| `tool_result` | `id, ok, name, result` | tool finished |
| `notice` | `level, message` | warnings/errors during the turn |
| `confirm_required` | `id, calls[]` | awaiting `POST /confirm/:id`; each call is `{name, args, summary}` |
| `usage` | `input_tokens, output_tokens, model` | token accounting |
| `changed` | `files[]` | files written this turn |
| `todos` | `items[]` | agent todo list update |
| `turn_end` | `ok, reply` | final; `reply` is the full assembled answer |
| `fatal` | `message` | stream aborted |

**Confirmation semantics:** one decision covers the whole `calls` batch for
that `id` — inspect every call before approving. Body is
`{"approved": true|false}`. Without `auto_approve`, an unanswered confirmation
waits; decide, or the turn stalls.

### 2.3 curl smoke test

```bash
TOKEN=$(tuiai config get token | tr -d '"')
curl -s http://127.0.0.1:8787/health
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8787/models
curl -N -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"prompt":"hello","session":"demo"}' http://127.0.0.1:8787/chat
```

## 3. Python client

A runnable reference client lives at
[`examples/tuiai_client.py`](../examples/tuiai_client.py) (`pip install
requests`):

```bash
python3 examples/tuiai_client.py models
python3 examples/tuiai_client.py chat "hello" --session demo
python3 examples/tuiai_client.py chat "touch a.txt" --build --session demo
```

As a library:

```python
from tuiai_client import Tuiai

ai = Tuiai(token="…")
reply = ai.chat("Ringkas berita hari ini", session="kabarbaik")

reply = ai.chat(
    "buat file draft.md",
    session="kabarbaik",
    build=True,
    confirm=lambda calls: all(c["name"] == "write_file" for c in calls),
)
```

### 3.1 Patterns

- **Multi-turn memory**: keep one `session` tag per user/thread; `resume`
  defaults to true. `resume=False` + tag starts over under the same tag.
- **Gated writes**: `build=True` plus a `confirm` callback that checks tool
  names/args against a policy. Deny by returning `False`.
- **Unattended**: `auto_approve=True` only for low-risk flows; every call is
  logged `auto-approved` — review `GET /mcp/approvals` afterwards.
- **Model picker**: expose `models()` in your app, pass `model=` per request.

## 4. Limits and gotchas

- No OpenAI-compatible `/v1/chat/completions`; clients must speak this SSE
  format (the Python example is the reference).
- One shared bearer token for all clients; rotate via `tuiai config set token`.
- Agent turns can run minutes; use no read-timeout (the daemon sends SSE
  keep-alives).
- `confirm_required` waits indefinitely for `/confirm/:id` — always answer it
  or close the stream.
- Write tools are sandboxed to the daemon's working directory and run with the
  daemon user's privileges; see `docs/THREAT_MODEL.md` before enabling `build`
  for remote clients.
