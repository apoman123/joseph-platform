# Rust MCP server: run it and check parity

`crates/market-mcp` builds `joseph-market-mcp`, the Rust port of the Python MCP
server in `joseph-market-engine/src/joseph/mcp`. It uses the official Rust MCP
SDK (`rmcp` 3.12). It lists the same tools, resources and prompts as the Python
server and forwards every tool call to the Market or Execution HTTP API with the
calling tenant's bearer token. It never connects to a market data provider or
broker. The market engine also serves the MCP endpoint in-process:
`crates/market-engine/src/mcp/endpoint.rs` mounts this crate's catalog and gate
on the engine's own origin, together with the browser-control WebSocket and the
OAuth protected-resource metadata (see
[RUST_WORKSPACE.md](RUST_WORKSPACE.md#full-rust-stack-in-compose)). This is
stage 4 of the [migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md)
("MCP 與交易").

- [Run over stdio](#run-over-stdio)
- [Run over Streamable HTTP](#run-over-streamable-http)
- [Permissions and confirmation](#permissions-and-confirmation)
- [Errors](#errors)
- [Parity status](#parity-status)
- [Update the tool catalog](#update-the-tool-catalog)
- [Tests](#tests)

## Run over stdio

Start both engines, then configure the MCP client to launch:

```sh
export JOSEPH_MCP_USER_TOKEN='<existing ordinary user API token>'
cargo run --locked -p joseph-market-mcp -- stdio
```

The defaults match the Python adapter: Market at `http://localhost:8000`,
Execution at `http://localhost:8100`, read-only. Options apply to both
transports unless noted:

| Option | Default | Effect |
| --- | --- | --- |
| `--market-url`, `--execution-url` | `http://localhost:8000`, `http://localhost:8100` | Fixed API origins. A model can never choose an origin. |
| `--allow-write` | off | Allows tools that change user state (stdio only; on HTTP the write and trade capabilities come from the connection grant's scopes). |
| `--allow-trading` | off | Allows trading tools. Requires `--allow-write` (stdio only, as above). |
| `--confirm per-call\|grant` | `per-call` | How side-effecting calls are confirmed; see below. |
| `--max-concurrent-calls` | 8 | Most upstream requests in flight across all sessions. Further calls wait and stay cancellable. |
| `--timeout-secs` | 45 | Upstream request timeout. Requests are never retried. |

Stdout carries only protocol messages. Diagnostics go to stderr and never
include the token. The process exits when the client closes stdin.

## Run over Streamable HTTP

```sh
cargo run --locked -p joseph-market-mcp -- http
```

The endpoint is `http://127.0.0.1:8765/mcp`. Each request must send an
audience-bound, revocable connection grant as `Authorization: Bearer <grant>`
— the HS256 JWTs the Market APIs issue and revoke (Python's `/mcp` accepts
only these and refuses ordinary API tokens, and so does this transport,
with the Python SDK's error shape). The server verifies signature,
audience, issuer, the required claims, expiry, store revocation and scope
match against the Market database — `JOSEPH_RUST_DATABASE_URL` is required
— resolves the call to the stored user token the `JOSEPH_RUST_DEV_TOKENS`
identity maps the grant owner to, and never stores the token. Write and
trade capabilities come from the grant's scopes, not the launch flags.
Missing or unverified tokens get 401 with `WWW-Authenticate`.

- **Loopback by default.** `--bind` takes a socket address. A non-loopback
  address also needs `--allow-remote`; put TLS in front of it.
- **DNS rebinding protection.** `Host` must be a loopback name or a value given
  with `--allowed-host`. Requests with an `Origin` header are refused unless the
  origin was given with `--allowed-origin`.
- **Sessions.** Clients on protocol 2025-11-25 and earlier get an
  `Mcp-Session-Id`. The session is bound to a fingerprint of the token that
  opened it. A reconnect with the same token resumes the session, including SSE
  replay with `Last-Event-ID`. Another token gets 403 and an unknown session
  gets 404, so the client initializes again. Clients on 2026-07-28 send a
  stateless request with per-request `_meta`; each request uses its own token.
- **Limits.** POST bodies are capped at 4 MiB, tool input at 2 MB and upstream
  responses at 16 MB.

Stop the server with Ctrl+C. Open sessions are closed.

## Permissions and confirmation

Checks run in the Python gateway's order before any upstream request: input
size, input schema (JSON Schema 2020-12), write grant, trade grant, terminal
command class, path parameters (no `/`, `\`, `%`, CR/LF, `.` or `..`), and
reserved headers (`Authorization`, `Cookie`, `Host`, `X-Service-Token`).
Terminal browser commands outside the UI families, and all trading,
order, position, risk, deployment and account commands, need the trade grant.

The Python server treats the user's explicit choice of write or trading
permission as the confirmation for later mutations. That choice is a connection
grant over HTTP, or `--allow-write`/`--allow-trading` on stdio.
`--confirm grant` keeps exactly that behaviour. The default, `--confirm
per-call`, also asks the user before every side-effecting call through MCP
elicitation. The tool input schemas do not change:

| Client | Handshake |
| --- | --- |
| Protocol 2026-07-28 that declares `elicitation` | The call returns `resultType: "input_required"` with an `elicitation/create` form under `inputRequests.confirm` and an opaque `requestState`. The client retries the same call with `inputResponses.confirm` and the `requestState`. |
| Earlier protocol that declares `elicitation` | The server sends `elicitation/create` and waits up to two minutes for the answer. |
| Client without elicitation | The call fails with `confirmation_required`. Nothing is sent upstream. |

The form shows the tool, method, path, service and arguments, never the token.
Only `accept` with `confirm: true` sends the request. A confirmation is bound
to the token, tool and exact arguments. It expires after five minutes and can
be used once. Read-only tools and dry runs (`/validate`, `/preview`,
`/close-preview`, `/run`) never ask. The backend's own preview, account,
consent and live-mode gates still apply.

## Errors

Unknown tools are JSON-RPC errors (`-32602`). Every other failure is a tool
result with `isError: true` whose text is a JSON object:

```json
{"error": {"kind": "rate_limited", "message": "RATE_LIMITED: slow down", "retryable": true, "status": 429, "code": "RATE_LIMITED", "retry_after_s": 7}}
```

| `kind` | Cause |
| --- | --- |
| `invalid_params` | Schema, path or header check failed, or upstream 400/422. |
| `permission_denied` | Missing write or trade grant, missing bearer token, or upstream 401/403. |
| `confirmation_required` | Client cannot elicit, or the confirmation expired, was reused or belongs to other arguments. |
| `confirmation_declined` | The user declined or dismissed the form. |
| `rate_limited` | Upstream 429; `retry_after_s` comes from `Retry-After`. |
| `upstream_unavailable` | Timeout, refused connection, or upstream 502/503/504. Retryable only for read-only tools. |
| `upstream_rejected` | Any other upstream status, a redirect, a non-JSON or oversized body, or a failed browser action. |
| `cancelled` | The client sent `notifications/cancelled`. The in-flight HTTP request is dropped. |

A mutation that timed out or was cancelled may already have reached the
backend. Its message says to reconcile state before trying again. Upstream
messages are cut to 400 characters, with any echo of the token replaced by
`***`.

## Parity status

| Area | Status |
| --- | --- |
| Tool names, input schemas, output schemas, annotations, descriptions | Equal for all 117 tools (91 market + 26 execution; `tool_parity` test). |
| Result shape | Equal: `structuredContent` `{status, data}` and the same JSON as text. Browser screenshots return a caption and PNG image content. |
| Resources and prompts | Same URIs, names and text: `joseph://capabilities`, `joseph://scripts/sdk`, `analyze_market`, `review_script`. |
| Server name and instructions | Same (`joseph-platform`). |
| Validation order and messages | Same checks and messages. Errors are wrapped in the structured object above instead of plain text. |
| Read/write/trade scopes | Same rules. Stdio grants come from the launch flags; the HTTP transport takes them from the connection grant's scopes (`cd9e9650`). |
| Protocol negotiation | Both target 2026-07-28 and negotiate legacy revisions. `rmcp` accepts 2024-11-05 through 2026-07-28; the tests cover 2025-11-25 and 2026-07-28. |
| Explicit confirmation | Superset: `--confirm grant` matches Python, and the default adds per-call elicitation. |
| HTTP credentials | **Same.** The HTTP transport verifies audience-bound, revocable connection grants exactly like the engine and Python — HS256, aud/iss, the required claims, expiry, store revocation and scope match — resolves the call to the stored user token and refuses ordinary API tokens with the Python SDK's error shape (`cd9e9650`). It reads the Market database (`JOSEPH_RUST_DATABASE_URL`) and the dev-token identities (`JOSEPH_RUST_DEV_TOKENS`); stdio is unchanged and still runs on `JOSEPH_MCP_USER_TOKEN`. |
| `/v1/mcp/connections` | Not served by the standalone server. Issuance and revocation live with the Market services — Python's API and the engine's `mcp/connections.rs` — and share one connection store and signing key, so a grant issued through either Market API verifies here. |
| OAuth protected-resource metadata | Served by the standalone HTTP transport at the RFC 9728 path, in the same manual-bearer shape as Python: the resource, `scopes_supported` read/write/trade, header bearer only. |
| `joseph-candles-client` | Not used. Tools return the single upstream response unchanged, while the client pages, validates and reshapes history. |

## Update the tool catalog

The server derives its tools at startup from two OpenAPI documents compiled into
the binary: `crates/market-mcp/contracts/market-openapi.json` and
`execution-openapi.json`. It uses a Rust port of the Python catalog rules. After
changing a user API route, regenerate the contracts and the Python fixture
together:

```sh
cd joseph-market-engine
uv run python ../tools/mcp_tool_catalog.py
```

The script starts the market application in-process with an in-memory
database, lists the tools of its real MCP server with the official Python SDK
client, and writes `fixtures/python-tools.json` and both contracts. It needs no
network, credentials or running services. Commit all three files.

## Tests

```sh
cargo test --locked -p joseph-market-mcp
```

| Test file | Covers |
| --- | --- |
| `tests/tool_parity.rs` | Tool list over MCP equals the Python fixture: names, input/output schemas, annotations, descriptions and routes. |
| `tests/gates.rs` | Scope denial, invalid params, confirmation required, elicitation accept/decline, the 2026-07-28 `input_required` round trip with replay and argument-swap refusal, the grant policy, upstream 401/429/timeout/refused mapping, cancellation of a long call, bounded concurrency, resources and prompts. |
| `tests/stdio_e2e.rs` | The real binary over stdio with JSON-RPC against a mock Market HTTP API: negotiation, discovery, a read, a confirmed write, clean exit, and startup validation. |
| `tests/http_transport.rs` | Connection-grant verification (signature, audience, expiry, revocation, scope match), resolution to the stored user token, refusal of ordinary API tokens, grant-scope write/trade gating, bearer enforcement, session binding and reuse over new connections, 403/404 on foreign or unknown sessions, stateless 2026-07-28 calls, and Host/Origin refusal. |
| Unit tests in `src/` | Name hashing, `$defs` reachability, argument encoding, path injection, terminal command classes, status mapping, PNG checks. |
