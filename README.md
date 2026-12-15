# dev-bridge

A Rust **Model Context Protocol (MCP)** server over **Streamable HTTP** (`rmcp` + `axum`) for remote AI-assisted development, with an embedded **SolidJS WebUI** (`/ui/`) for real-time permission approvals, hot-reloadable configuration, background shell task inspection, and audit logs — protected by **Cloudflare Zero Trust Access**.

## Capabilities

- **Streamable HTTP MCP endpoint**: `/mcp` (stateless by default for tunnel/cloud resilience) + `/health`
- **Embedded SolidJS WebUI**: `/ui/` + `/api/*` (SSE live approval notifications, config hot-reload, task killer, audit feed)
- **Tiered interactive permission approval**:
  - Policy modes: `auto_approve`, `shell_and_overwrite` (default), `all_mutations`, plus global `read_only` switch
  - Shell allow/deny prefix rules & session-scoped rules
  - WebUI actions: **Approve Once**, **Approve for Session / Command Prefix**, or **Deny** with a custom reason sent back to the AI
- **Workspace-sandboxed file tools**:
  - `read_file` (line ranges, max byte limit, binary rejection)
  - `list_dir` (`.gitignore`-aware via `ignore`)
  - `search_files` (regex search across workspace)
  - `write_file` (overwrite guard, auto-create parents, append mode)
  - `edit_file` (exact search-and-replace with uniqueness check)
- **Timeout-safe shell execution**:
  - `run_command` (bounded synchronous wait, transitions to background task to avoid Cloudflare 100s Error 524)
  - `get_command_status`
  - `kill_command` (process-group cleanup)

## Local Quick Start (Testing Only)

```bash
pnpm --dir webui install
pnpm --dir webui build
# Optional: interactive wizard to generate dev-bridge.toml
cargo run -- init
# Or start directly without auth for local testing:
cargo run -- --no-auth --workspace /path/to/your/project
```

- WebUI: `http://127.0.0.1:8787/ui/`
- MCP endpoint: `http://127.0.0.1:8787/mcp`
- Health check: `http://127.0.0.1:8787/health`

For frontend hot-reload during WebUI development:

```bash
pnpm --dir webui dev
```

## Built-in Cloudflare Tunnel & Setup Guide

- **Built-in Tunnel Supervisor**: Configure `[tunnel]` in `dev-bridge.toml`, pass `--tunnel-token` / `CLOUDFLARE_TUNNEL_TOKEN` + `--tunnel-enable`, or manage the token and start/stop/restart `cloudflared` directly from the WebUI **Tunnel** tab (the token is passed via `TUNNEL_TOKEN` env var and redacted in `/api/config`).
- **Complete Chinese Setup Guide**: See [docs/cloudflare-setup.md](docs/cloudflare-setup.md) for step-by-step instructions on creating the Cloudflare Tunnel, configuring the Public Hostname Service URL (`HTTP` -> `127.0.0.1:8787`), setting up subpath Access applications (`/mcp` Managed OAuth ON + `/ui`,`/api` Managed OAuth OFF), connecting Gemini Web, and troubleshooting common errors.

## Structured Logging & WebUI Log Viewer

- **Formats & Rolling Files**: Configure `[logging]` in `dev-bridge.toml` (`format = "compact" | "pretty" | "json"`, `file_dir`, `rotation = "daily" | "hourly" | "never"`) or via CLI flags `--log-level`, `--log-format`, `--log-dir` (or `RUST_LOG`).
- **HTTP Request Tracing & WebUI Viewer**: `tower-http` `TraceLayer` logs HTTP requests, while recent log entries are buffered in memory and viewable at `/api/logs` and the WebUI **Logs** tab.

## Cloudflare Zero Trust + Gemini Web Setup (Summary)

Expose both MCP and the WebUI over one Cloudflare Tunnel hostname (`mcp.yourdomain.com` -> `http://127.0.0.1:8787` in `deploy/cloudflared.config.example.yml`):

1. **Create two Cloudflare Access Self-Hosted Applications** on `mcp.yourdomain.com`:
   - **Application 1 (MCP for Gemini)**:
     - Path: `mcp` (matches `/mcp*`)
     - Policy: Allow only your email / IdP account.
     - **Advanced settings**: Enable **Managed OAuth** (so Gemini receives `401` + OAuth discovery instead of a `302` HTML login redirect).
     - Copy its **Audience (AUD) Tag** -> `auth.cf_aud`.
   - **Application 2 (WebUI for browser)**:
     - Paths: `ui` and `api` (matches `/ui*` and `/api*`)
     - Policy: Allow only your email / IdP account.
     - **Advanced settings**: Keep **Managed OAuth OFF** (standard browser login flow).
     - Copy its **Audience (AUD) Tag** -> `auth.ui_cf_aud`.
2. **Configure & Run `dev-bridge`**:
   - Copy `dev-bridge.example.toml` to `dev-bridge.toml`, fill in `workspaces`, `allowed_hosts`, `cf_team_domain`, `cf_aud`, and `ui_cf_aud`.
   - Start `dev-bridge --config dev-bridge.toml` and `cloudflared tunnel run`.
   - Config edits made in the WebUI will hot-reload immediately and persist atomically to `dev-bridge.toml`.
3. **Connect in Gemini Web**:
   - Open `https://gemini.google.com` -> **Settings -> Connected Apps -> Custom apps** (or `https://gemini.google.com/devmode`).
   - Add `https://mcp.yourdomain.com/mcp` and complete OAuth sign-in.
   - Open `https://mcp.yourdomain.com/ui/` in another browser tab (or mobile browser) to approve/deny commands in real time.

## Code Quality Gate

```bash
pnpm --dir webui build
cargo warden gate
```
