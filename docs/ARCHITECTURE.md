# Architecture

Backend: **Rust** (`backend/`). UI: plain **JavaScript, HTML/CSS, and SVG** (`frontend/`).

![Peekumi system architecture](diagrams/architecture.svg)

## Modules

| Module | Role | Boundary |
| --- | --- | --- |
| `main.rs` · `sessions.rs` | Axum server, embedded frontend, constant-time token auth, 30-day HttpOnly cookies | Rejects unauthenticated source reads |
| `engine.rs` · `worker.rs` | Git tree/blob reads, 6-snapshot LRU cache, directory summaries, `rule_check`, `crap` | Read-only; never runs repo code |
| `adapters/` | `LanguageAdapter` parsers: Rust (`syn`), Python (`ast`), JS/TS/Svelte (`typescript`) | File-level fallback on parse/helper failure |
| `relationships.rs` · `rules.rs` | Edge resolution, 3 rule forms, internal vs external unresolved split, `.peekumi.json` schema | Loads config from committed `start` |
| `process.rs` | Bounded subprocess runner (30s default) and `resolve_executable` | Explicit paths preserved verbatim |
| `worktree.rs` | Snapshots uncommitted edits into `state/worktree-objects` | Excludes `.peekumi/` and in-repo state dirs; never touches `.git` |
| `verify.rs` · `review.rs` · `crap.rs` | Seatbelt/bwrap runner (`loopback` E2E opt-in), `newTests` fail→pass, diff secret/dynamic-import scan, CRAP, independent `reviews` with server-logged probes | Fail-closed sandbox; no internet in check phase |
| `harness.rs` | CLI (`init`, `verify`, `hook`, `rules`, `crap`, `receipt`, `mcp`), receipts, MCP tools/prompts | No server required |
| `workflow.rs` · `runner.rs` · `agent_session.rs` | SQLite task/comment store, `peekumi/*` worktrees, live sessions, Web Push | Owner confirmation required before merge |
| `frontend/` | SVG graph canvas (`canvas.js`), map model (`model.js`), UI components (`ui.js`/`ui.css`) | Renders repo text via `textContent` only |

*`test/reference/` holds the legacy Node backend used only as an equivalence and benchmark baseline.*

## Trust boundaries

| Boundary | Rule |
| --- | --- |
| **Inspection** | Read-only on Git objects and private `worktree-objects`. Ignores symlinks and Git textconv/drivers. |
| **Verification** | Runs in `sandbox-exec` / `bwrap` on a `.git`-free `git archive` copy; loads `.peekumi.json` from committed `start` or allowlisted `configRef`. Optional `"loopback": true` keeps internet denied (isolated netns on Linux; shared host `localhost` on macOS). |
| **Agent writes** | Runs in isolated `peekumi/*` worktrees. Checkout updates only on explicit owner **Merge** (fast-forward with undo; never pushes). |
| **File visibility** | All tracked files stay on the map; restricted, binary, oversized, unanalysed, and degraded files keep explicit labels. |

## HTTP API

All endpoints except pairing require a session cookie or bearer token.

| Group | Endpoints |
| --- | --- |
| **Auth & repo** | `POST /api/session` · `GET /api/repo` · `GET /api/commits?before=` |
| **Map & source** | `GET /api/compare?base=&head=&view=overview` · `GET /api/directories` · `GET /api/relationships` · `GET /api/source` |
| **Rules & audits** | `GET /api/rule-check` · `POST /api/rules/propose` · `GET /api/rules/audit` · `PATCH /api/rules/audit/<id>` · `POST /api/rules/check` |
| **Fixes** | `GET /api/fixes?head=` · `POST /api/fixes/propose` · `GET /api/fixes/proposal?head=` |
| **Verification & CRAP** | `POST /api/verify/runs` · `GET /api/verify/runs` · `GET /api/verify/runs/<id>` · `GET /api/crap?base=&head=` |
| **Push** | `GET /api/push/key` · `POST /api/push/subscribe` · `DELETE /api/push/subscribe` |

See [VERIFICATION.md](VERIFICATION.md) for CLI/MCP and [WORKFLOW.md](WORKFLOW.md) for task/session endpoints.
