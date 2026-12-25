# Integration Guide

**Audience:** apps and agents that want to use TuiAi — either its AI backend
(chat with tools) or its sandboxed toolset.
**Last updated:** 2026-12-21.

TuiAi works with any configured backend — **Ollama**, **Magnitude** (local `/inference/v1`), **Gemini**, **OpenAI-compatible**, or **Anthropic** — and supports both inbound and outbound integration surfaces:

| You want… | Surface | Start with |
| :-- | :-- | :-- |
| TuiAi as an **AI backend** (prompt in → streamed reply out, tools included) | Native HTTP API | `tuiai serve` + `/api/v1` |
| Drop-in **OpenAI client** compatibility | OpenAI-compatible facade | `tuiai serve` + `/v1` |
| TuiAi's **tools** inside another AI client (Claude Desktop, Cursor, …) | MCP stdio server | `tuiai mcp` |
| Another app's **MCP tools** inside TuiAi (OpenPencil, GenOffice, KBTI MCP, `pencil.kbti.cloud`, …) | MCP client (`stdio`, `streamable_http`, `sse`) | `tuiai mcp add` / `tuiai mcp import` |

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

### 1.1 Outbound MCP client (`tuiai mcp add` / `import` / `test`)

TuiAi also connects out to external MCP servers using all three MCP transports:

- **`stdio`** — line-delimited JSON-RPC over child stdin/stdout (`kill_on_drop`).
- **`streamable_http`** — `POST` JSON-RPC with `Accept: application/json, text/event-stream`, tracking `Mcp-Session-Id` across requests and handling both JSON and SSE responses plus `404` session-expiry reconnect.
- **`sse`** — legacy HTTP+SSE (`GET` stream waiting for same-origin `event: endpoint`, correlated `POST` JSON-RPC responses over the SSE channel).

```json
{
  "mcp_servers": {
    "open-pencil": {
      "transport": "stdio",
      "command": "open-pencil-mcp",
      "args": [],
      "enabled": true,
      "trusted": false,
      "timeout_secs": 30
    },
    "kbti-mcp": {
      "transport": "streamable_http",
      "url": "https://mcp.kbti.cloud/mcp",
      "headers": { "Authorization": "Bearer ${KBTI_MCP_TOKEN}" },
      "allow_tools": ["plane_*", "openproject_*"],
      "enabled": true,
      "trusted": false,
      "trust_tools": ["*_list_*", "*_get_*"],
      "timeout_secs": 30
    },
    "pencil-cloud": {
      "transport": "sse",
      "url": "https://pencil.kbti.cloud/sse",
      "headers": { "Authorization": "Bearer ${PENCIL_TOKEN}" },
      "enabled": true,
      "trusted": false,
      "timeout_secs": 30
    }
  }
}
```

CLI commands: `tuiai mcp list|show|add|remove|enable|disable|test|tools|search|call|import`
(bare `tuiai mcp` and `tuiai mcp serve` still run the inbound stdio server).
In the TUI: `/mcp [on | off | list | reload | enable <name> | disable <name>]`.

Key behaviors:
- **Smart on-demand routing (no attach-all mode):** discovered tool definitions are cached in `mcp-catalog.json` (stdio servers stay stopped until called). Each turn attaches only `mcp_search`, `mcp_call`, and the top `K` IDF-matched tools for the prompt (`mcp_max_tools`, default `10` local / `24` cloud).
- `${ENV_VAR}` placeholders in `headers` and `env` are expanded at connect time.
- Non-loopback HTTP/SSE URLs must use `https://` (`verify_tls` in `config.json` is respected).
- Remote tool names are exposed as `mcp__<server>__<tool>`, sanitized and capped at 64 chars (deterministic SHA-256 suffix when truncated).
- `mcp_search` is read-only; external MCP calls (direct or via `mcp_call`) require user confirmation by default unless `trusted: true` or matched by `trust_tools` globs.
- Executed MCP tool calls are audited to `mcp-audit.jsonl` (`mcp-plan` / `mcp-build`, SHA-256 args digest).
- If a server is offline during catalog discovery, TuiAi warns and continues with the remaining servers and built-in tools.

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
| `/models` | GET | legacy model list |
| `/sessions` | GET | legacy session list |
| `/mcp/approvals` | GET | legacy approval audit list |
| `/chat` | POST | legacy agent turn (same handler as `/api/v1/chat`) |
| `/confirm/:id` | POST | legacy confirmation |
| `/api/v1/status` | GET | active provider, model, locality, context window |
| `/api/v1/capabilities` | GET | supported/unsupported features |
| `/api/v1/models` | GET | models with provider/locality metadata |
| `/api/v1/chat` | POST | native agent turn; SSE or JSON |
| `/api/v1/cancel/{id}` | POST | request cancellation of a running chat |
| `/api/v1/sessions` | GET | saved sessions (id, title, updated) |
| `/api/v1/sessions/{id}` | DELETE | delete a session and its messages |
| `/api/v1/approvals` | GET | recent audit entries |
| `/api/v1/confirm/{id}` | POST | resolve a `confirm_required` |
| `/openapi.json` | GET | OpenAPI 3.1 contract |
| `/v1/models` | GET | OpenAI-compatible model list |
| `/v1/chat/completions` | POST | OpenAI-compatible chat (JSON or SSE) |

Native streaming responses include the header `x-tuiai-chat-id`; pass that id
to `/api/v1/cancel/{id}` to stop the turn.

### 2.1 `POST /api/v1/chat` body

| Field | Type | Default | Meaning |
| :-- | :-- | :-- | :-- |
| `prompt` | string | required | user turn |
| `session` | string? | — | session tag; reusing it resumes that conversation |
| `build` | bool? | config | enable write tools / real shell for this turn |
| `model` | string? | config | per-request model override |
| `auto_approve` | bool? | `false` | approve every confirmation automatically (audited as `auto-approved`) |
| `resume` | bool? | `true` | `false` starts a fresh session under the same tag |
| `system` | string? | — | extra request-specific system instructions |
| `tools` | bool? | `true` | `false` disables all tool definitions and tool execution |
| `temperature` | number? | config | per-request sampling temperature |
| `max_tokens` | integer? | config | per-request output limit |
| `max_completion_tokens` | integer? | — | alias for `max_tokens` |
| `stateless` | bool? | `false` | do not load or persist a session |
| `stream` | bool? | `true` | `false` returns one collected JSON response |

Non-streaming requests with tools enabled require `auto_approve=true`, because
there is no open stream on which to answer `confirm_required`. Use
`tools=false` for plain generation or keep streaming enabled.

### 2.2 Native JSON response (`stream=false`)

```json
{
  "ok": true,
  "reply": "…",
  "usage": {"prompt_tokens": 12, "completion_tokens": 34, "total_tokens": 46},
  "changed_files": [],
  "notices": []
}
```

### 2.3 Event stream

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

### 2.4 curl smoke test

```bash
TOKEN=$(tuiai config get token | tr -d '"')
curl -s http://127.0.0.1:8787/health
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8787/api/v1/status
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8787/api/v1/models
curl -N -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"prompt":"hello","session":"demo"}' http://127.0.0.1:8787/api/v1/chat
```

## 3. OpenAI-compatible facade (`/v1`)

Point any OpenAI SDK at the daemon with the TuiAi bearer token as the API key:

```python
from openai import OpenAI

client = OpenAI(base_url="http://127.0.0.1:8787/v1", api_key=TOKEN)
response = client.chat.completions.create(
    model="active",
    messages=[{"role": "user", "content": "hello"}],
    stream=True,
)
for chunk in response:
    print(chunk.choices[0].delta.content or "", end="")
```

Supported: `model` (`active` or an explicit model id), `messages`, `stream`,
`stream_options.include_usage`, `temperature`, `max_tokens` /
`max_completion_tokens`, function `tools`, `tool_choice` (`auto`/`none`), and
`response_format` (`json_object` / `json_schema`, implemented as a system
instruction). `n` must be `1`.

Not supported on `/v1`: OpenAI Responses API, embeddings, images/audio,
webhooks, and provider-specific fields. Use `/api/v1` for native agent events,
sessions, approvals, and cancellation.

### 3.1 Rust client

`crates/client` provides `tuiai-client`:

```rust
let client = tuiai_client::TuiAiClient::from_env()?;
let status = client.status().await?;
let result = client
    .chat_collect(tuiai_client::ChatRequest::new("hello").stateless())
    .await?;
```

`ChatRequest` supports the native body fields; `client.chat()` returns a
stream of `tuiai_core::protocol::AgentEvent`, and the stream exposes
`chat_id` for `client.cancel(chat_id)`.

## 4. Python client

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

### 4.1 Patterns

- **Multi-turn memory**: keep one `session` tag per user/thread; `resume`
  defaults to true. `resume=False` + tag starts over under the same tag.
- **Gated writes**: `build=True` plus a `confirm` callback that checks tool
  names/args against a policy. Deny by returning `False`.
- **Unattended**: `auto_approve=True` only for low-risk flows; every call is
  logged `auto-approved` — review `GET /mcp/approvals` afterwards.
- **Model picker**: expose `models()` in your app, pass `model=` per request.

## 5. Limits and gotchas

- One shared bearer token for all clients; rotate via `tuiai config set token`.
- `/v1` is a compatibility facade over the active provider, not a full OpenAI
  platform replacement. Use `/api/v1` for sessions, approvals, cancellation,
  and native agent events.
- Native non-streaming requests with tools require `auto_approve=true`; prefer
  streaming for interactive or write-capable flows.
- Agent turns can run minutes; use no read-timeout (the daemon sends SSE
  keep-alives).
- `confirm_required` waits indefinitely for `/confirm/:id` — always answer it
  or close the stream.
- Write tools are sandboxed to the daemon's working directory and run with the
  daemon user's privileges; see `docs/THREAT_MODEL.md` before enabling `build`
  for remote clients.
