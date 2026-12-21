# Deployment Guide

**Audience:** operators deploying TuiAi on a workstation, server, WSL, or Termux.
**Last updated:** 2026-11-06.

TuiAi is a single binary with no runtime dependencies. This guide covers install,
backend setup, project defaults, the HTTP daemon, MCP, backups, upgrades, and the
failure modes seen in practice.

## 1. Install

### Release binary (recommended)

```bash
curl -fsSL https://raw.githubusercontent.com/masardon/tuiai/main/manage.sh | bash -s -- install
tuiai --version
```

`manage.sh install` detects the platform, downloads the matching release asset,
verifies it against `sha256sums.txt`, installs to `~/.local/bin` (`$PREFIX/bin`
on Termux), and adds that directory to `PATH` if needed. Maintainers with a
local checkout can `./manage.sh install --local` instead.

### From source

```bash
git clone https://github.com/masardon/tuiai
cd tuiai
cargo build --release
install -m755 target/release/tuiai ~/.local/bin/tuiai
```

Requirements: Rust stable. Release builds use `lto`, `opt-level = "s"`, and
`strip = true`.

### Supported targets

`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`,
`aarch64-linux-android` (Termux), `x86_64-apple-darwin`, `aarch64-apple-darwin`.

## 2. Paths

Everything is under `~/.config/tuiai/` unless `TUIAI_CONFIG_DIR` is set:

| Path | Contents |
| :--- | :--- |
| `config.json` | Backends, keys, settings (mode `0600`) |
| `tuiai.db` (+ `-wal`, `-shm`) | Conversations, messages, usage (mode `0600`) |
| `skills/` | Installed skill markdown |
| `backup-*.db` | `tuiai backup` snapshots |
| `mcp-audit.jsonl` | MCP/HTTP write-tool audit trail |
| `crash.log` | Panic log (`TUIAI_CRASH_LOG` overrides) |
| `ollama.pid`, `ollama.log` | Only when TuiAi started the local Ollama server |
| `magnitude.pid`, `magnitude.log` | Only when TuiAi started the local Magnitude server (`magnitude.log` mode `0600`) |

## 3. Backend setup

### Local Ollama

```bash
tuiai ollama start        # or run `ollama serve` yourself
tuiai ollama pull llama3.2
tuiai ollama status
tuiai backend test ollama
```

The default backend is `ollama` at `http://localhost:11434`. If the server is
managed by systemd/snap, leave it alone; TuiAi only starts its own process when
nothing is listening.

**Linux snap permission failure.** If a pull fails with
`mkdir /var/snap/ollama/common/models/...: permission denied`, the running
`ollama serve` process cannot write the snap model directory (common when the
server was started manually as a different user than the directory owner). Pick
one:

```bash
# Option A: let the snap service own the server (recommended)
sudo snap restart ollama

# Option B: give the user running `ollama serve` ownership
sudo chown -R "$USER":"$USER" /var/snap/ollama/common/models
```

TuiAi surfaces the server's exact error in the TUI; it does not hide it behind a
restart.

### Local Magnitude

```bash
tuiai magnitude start              # launches `magnitude serve` in the background
tuiai magnitude status             # running state, model count, endpoint
tuiai magnitude hardware           # inspect GPU / Vulkan / CUDA / Metal detection
tuiai magnitude recommend          # models suited to this machine
tuiai magnitude pull <MODEL_ID>    # download a model (or HF owner/repo[:QUANT])
tuiai magnitude list               # exact model IDs from /inference/v1/models
tuiai backend use magnitude
tuiai config set backends.magnitude.model <MODEL_ID>
```

TuiAi ships with a built-in `magnitude` profile at `http://127.0.0.1:10100/inference/v1`.
Magnitude's built-in server speaks plain HTTP only, so remote deployments must place an
HTTPS reverse proxy (such as Tailscale Serve) in front of Magnitude and register it with
`https://`:

```bash
tuiai backend add mag-remote --kind magnitude \
  --base-url https://mag.example.ts.net --model <MODEL_ID> --api-key <KEY>
```

### Hosted providers

```bash
tuiai backend add groq --preset groq --api-key gsk_...
tuiai backend use groq
tuiai backend test
```

`--kind` is `openai`, `anthropic`, `gemini`, `ollama`, or `magnitude`. Non-local base URLs
must use HTTPS. Keys are stored in `config.json` (`0600`) and printed masked.

### WSL

Point the base URL at the host if Ollama runs on Windows:

```bash
tuiai backend add win-ollama --kind ollama \
  --base-url http://<windows-host-ip>:11434 --model llama3.2 --set-default
```

Make sure the Windows Ollama service listens on an interface reachable from WSL
(`OLLAMA_HOST=0.0.0.0`) and that the firewall allows only your WSL subnet.

### Termux (Android)

Use the `aarch64-linux-android` asset. `tuiai skills seed` installs the bundled
skills; keep models small (`llama3.2:1b`, `qwen2.5:1.5b`) and set
`ollama_keep_alive` as needed. `run_command` in Build mode executes with the
Termux user's privileges.

## 4. Project defaults (`.tuiai.toml`)

Place `.tuiai.toml` at the repository root. TuiAi searches upward from the
current directory and deep-merges the file over the user config:

```toml
# .tuiai.toml
backend = "ollama"
max_iterations = 30

[backends.ollama]
model = "llama3.2:1b"
```

Precedence: defaults < user `config.json` < nearest `.tuiai.toml`. Only the
nearest file is applied. For security, `.tuiai.toml` is filtered through an
allowlist — it can set safe tuning keys and `backends.<name>.{model,
reasoning_effort, max_tokens}`, but cannot override `base_url`, `api_key`,
`kind`, `tools_enabled`, `token`, `system_prompt`, or `system_instruction`
(blocked keys warn on stderr and are ignored). Disable it with
`--no-project-config` or `TUIAI_NO_PROJECT_CONFIG=1`. Invalid files emit a
warning and are ignored (the user config still applies).

## 5. HTTP daemon

```bash
tuiai serve --port 8787
# first run prints: [tuiai-serve] generated local API token: tuiai-...
```

- Binds **127.0.0.1 only**.
- All routes except `/health` require `Authorization: Bearer <token>`.
- Token is stored in `config.json`; override per run with `--token`.
- Endpoints: `GET /health`, `GET /models`, `GET /sessions`,
  `GET /mcp/approvals`, `POST /chat` (SSE), `POST /confirm/<id>`.

```bash
TOKEN=$(python3 -c 'import json,os;print(json.load(open(os.path.expanduser("~/.config/tuiai/config.json")))["token"])')
curl -s http://127.0.0.1:8787/health
curl -s -H "Authorization: Bearer $TOKEN" http://127.0.0.1:8787/models
```

### systemd unit

```ini
[Unit]
Description=TuiAi HTTP daemon
After=network-online.target

[Service]
User=YOUR_USER
WorkingDirectory=/srv/project        # applies that project's .tuiai.toml
ExecStart=/home/YOUR_USER/.local/bin/tuiai serve --port 8787
Restart=on-failure
RestartSec=2
NoNewPrivileges=true
PrivateTmp=true

[Install]
WantedBy=multi-user.target
```

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now tuiai
journalctl -u tuiai -f
```

Do **not** bind the daemon to `0.0.0.0`. For remote access, tunnel over SSH or
put a TLS-terminating reverse proxy in front and keep the backend on loopback.

## 6. MCP server

```json
{
  "mcpServers": {
    "tuiai": { "command": "tuiai", "args": ["mcp"] }
  }
}
```

Read-only by default. For write tools:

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

Write-capable calls are appended to `mcp-audit.jsonl`. The MCP client owns the
approval UX; enable Build mode only for clients you trust.

### 6.1 Outbound MCP client connections

Configure external MCP servers under `mcp_servers` in `config.json` (or via
`tuiai mcp add` / `tuiai mcp import <file>`). Transports: `stdio`,
`streamable_http`, and `sse`.

- Keep API tokens in environment variables and reference them as `${ENV_VAR}`
  in `headers` / `env` (`--bearer-env VAR`).
- Non-loopback HTTP/SSE servers require `https://` (`http://` is permitted only
  for `localhost`, `127.0.0.1`, and `[::1]`).
- Keep `trusted: false` unless you explicitly trust the remote toolset; prefer
  narrow `trust_tools` globs (e.g. `list_*`, `get_*`) and `allow_tools` on large
  gateways like `kbti-mcp`.
- `.tuiai.toml` project overlays cannot configure `mcp_servers`.
- Verify connectivity with `tuiai mcp test` and `tuiai mcp tools`.

## 7. Backups and restore

```bash
tuiai backup      # VACUUM INTO backup-YYYYMMDD-HHMMSS.db, keeps `backup_retention` (default 5)
tuiai sessions export <id> --out session.md
```

`backup_retention` lives in `config.json` and is clamped to at least one.

To restore:

```bash
# stop TuiAi / the daemon first
mv ~/.config/tuiai/tuiai.db ~/.config/tuiai/tuiai.db.bad
cp ~/.config/tuiai/backup-20260101-120000.db ~/.config/tuiai/tuiai.db
rm -f ~/.config/tuiai/tuiai.db-wal ~/.config/tuiai/tuiai.db-shm
tuiai sessions list
```

Schema upgrades run automatically on open (`PRAGMA user_version`), forward-only.

## 8. Upgrade and rollback

```bash
tuiai update
```

The TUI notifies at startup when a newer release exists (checked once per 24h;
disable with `TUIAI_NO_UPDATE_CHECK=1`); `tuiai update` performs the actual
upgrade: it downloads the latest release, verifies SHA-256 against
`sha256sums.txt`, and swaps the binary atomically. The previous binary is kept next to it as
`tuiai.bak` (`./manage.sh update` wraps the same updater).

Maintainers cut releases with `./manage.sh release` (clean → bump → fmt/clippy/
tests → release build → smoke test → `chore: release vX.Y.Z` commit → tag →
push main + tag; CI builds and publishes the release).

Manual rollback:

```bash
mv ~/.local/bin/tuiai.bak ~/.local/bin/tuiai
```

## 9. Offline / air-gapped use

TuiAi has no telemetry. Local models work entirely offline. Network is only
needed for: the configured remote LLM, `web_search`/`fetch_url`, the Ollama
catalog picker (`ollama.com/library`), self-update, and install. If the catalog
is unreachable, type a model name in the pull picker and press Enter.

## 10. Uninstall

```bash
./manage.sh uninstall            # removes the binary and PATH marker
./manage.sh uninstall --purge    # also removes config, history, backups, skills
```

## 11. Troubleshooting

| Symptom | Check |
| :--- | :--- |
| `failed to spawn ollama serve` | Is `ollama` on `PATH`? Start it yourself or install Ollama. |
| `magnitude CLI not found` | Install Magnitude CLI-only (`~/.magnitude/bin/magnitude`) or Desktop (`/usr/bin/magnitude`). |
| Pull fails with `permission denied` | See the snap fix in section 3. |
| Daemon returns 401 | Use the token from `config.json` (`tuiai config get token`). |
| Daemon unreachable remotely | It binds loopback by design; use SSH tunneling / a proxy. |
| TUI garbled after a crash | Run `reset`; inspect `~/.config/tuiai/crash.log`. |
| Model list empty | `tuiai backend test`; for Ollama run `tuiai ollama status`; for Magnitude run `tuiai magnitude status`. |
| Project settings ignored | File must be named `.tuiai.toml` at/above the cwd; check `--no-project-config` and `TUIAI_NO_PROJECT_CONFIG`. |
| Local model reply missing | Thinking models (e.g. nemotron) can answer entirely in the `thinking` channel; TuiAi surfaces it as the reply instead of erroring. |
| Too heavy on a phone | `TUIAI_WORKER_THREADS=2 tuiai` caps background threads; release build is ~10 MB. |

## 12. Review checklist

- [ ] `LICENSE` (MIT) retained with the deployment.
- [ ] Provider keys limited to the minimum required; rotate on offboarding.
- [ ] `config.json`, `tuiai.db`, and `mcp-audit.jsonl` are `0600`; the config dir
      is `0700`; disk encryption enabled where required.
- [ ] HTTP daemon bound to loopback, token set, TLS at the proxy if remote.
- [ ] MCP Build mode enabled only for supervised clients; audit log reviewed.
- [ ] Backups scheduled and restored at least once in a test workspace.
- [ ] `cargo audit` (in CI) green at the deployed commit.
- [ ] Reviewed against `docs/THREAT_MODEL.md`.
