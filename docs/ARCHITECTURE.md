# Architecture

Production backend is **Rust**; browser UI is plain **JavaScript, HTML/CSS, and SVG**.

## System overview

```mermaid
flowchart LR
  subgraph Clients
    Phone["Mobile / Desktop PWA\n(frontend/)"]
    Agent["Coding Agents\n(Claude · Antigravity · Cursor · Codex)"]
  end

  subgraph Core["Peekumi Rust Binary (backend/)"]
    HTTP["Axum HTTP Server\nmain.rs · sessions.rs"]
    Harness["Standalone Harness\nharness.rs (CLI · stdio MCP)"]
    Worker["Repo Worker\nworker.rs · engine.rs"]
    Rules["Static Graph & Rules\nrelationships.rs · rules.rs"]
    Verify["Sandboxed Verifier\nverify.rs · review.rs · crap.rs"]
    Workflow["Tasks & Sessions\nworkflow.rs · runner.rs · agent_session.rs"]
  end

  subgraph Storage["Private State (never inside .git)"]
    Index["SQLite Syntax Cache\nindex.rs"]
    WT["Private Worktree Objects\nworktree.rs (.peekumi/ excluded)"]
    Runs["Receipts & Coverage\nverify/runs · verify/coverage"]
  end

  subgraph Adapters["Read-Only Parsers"]
    RS["Rust (syn)"]
    PY["Python AST"]
    TS["TypeScript AST"]
  end

  Phone -->|Bearer / Session Cookie| HTTP
  Agent -->|stdio MCP / CLI| Harness
  HTTP --> Worker
  HTTP --> Workflow
  Harness --> Verify
  Harness --> Worker
  Worker --> Adapters
  Worker --> Index
  Worker --> WT
  Worker --> Rules
  Verify --> WT
  Verify --> Runs
```

## Runtime components

| Module | Responsibility | Key invariant |
| --- | --- | --- |
| `main.rs` · `sessions.rs` | Axum server, embedded frontend, constant-time token auth, 30-day HttpOnly cookies | Never exposes source without session/token |
| `engine.rs` · `worker.rs` | Git tree/blob reads, 6-snapshot LRU cache, directory summaries, `rule_check`, `crap` | Read-only; never executes inspected code |
| `adapters/` | `LanguageAdapter` contract: Rust (`syn`), Python (stdlib AST), JS/TS/Svelte (bundled TypeScript compiler) | Explicit file-level fallback on parse/helper failure |
| `relationships.rs` · `rules.rs` | Static edge resolution, 3 rule forms, internal vs external unresolved split, `.peekumi.json` strict schema | Always evaluates committed `start` config |
| `process.rs` | Bounded subprocess runner (30s default) + shared `resolve_executable` (bundled sibling → `PATH` → standard dirs) | Explicit paths preserved verbatim |
| `worktree.rs` | Snapshots uncommitted edits into private `state/worktree-objects` | Always excludes `.peekumi/`, `.strata/`, and custom in-repo state dirs; never modifies `.git` |
| `verify.rs` · `review.rs` · `crap.rs` | Offline Seatbelt/bwrap check runner, `newTests` fail-to-pass, diff secret & dynamic-import scanner, multi-lang CRAP, scoped `reviews` | Fail-closed sandbox; no network in check phase |
| `harness.rs` | Standalone CLI (`init`, `verify`, `hook`, `rules`, `crap`, `receipt`, `mcp`), mobile receipts, MCP tools & prompts | Zero PWA required |
| `workflow.rs` · `runner.rs` · `agent_session.rs` | SQLite task/comment store, isolated `peekumi/*` worktrees, live sessions, push notifications | Explicit owner confirmation before merge |
| `frontend/` | Single SVG graph canvas (`canvas.js`), pure map model (`model.js`), component library (`ui.js`/`ui.css`) | Renders repo strings via `textContent` only |

*Legacy Node backend in `test/reference/` is kept only as an equivalence oracle and benchmark baseline.*

## Trust boundaries

| Boundary | Guarantee |
| --- | --- |
| **Inspection** | Strictly read-only on committed Git objects (plus private `worktree-objects` snapshots). Never follows symlinks or runs Git textconv/drivers. |
| **Verification** | Runs in OS sandbox (`sandbox-exec` / `bwrap`) on a `.git`-free `git archive` copy; loads `.peekumi.json` only from committed `start` or allowlisted `configRef`. |
| **Agent writes** | Tasks & sessions run in isolated worktrees on `peekumi/*` branches. Checkout changes only on explicit owner **Merge** (fast-forward with undo, never pushes). |
| **Honest accounting** | Every tracked file stays visible; restricted, binary, large, unanalysed, and degraded files keep explicit labels. No invented health scores. |

## HTTP API quick reference

All endpoints except pairing require an owner/read-only session cookie or bearer token.

| Group | Endpoints |
| --- | --- |
| **Auth & repo** | `POST /api/session` · `GET /api/repo` · `GET /api/commits?before=` |
| **Map & source** | `GET /api/compare?base=&head=&view=overview` · `GET /api/directories` · `GET /api/relationships` · `GET /api/source` |
| **Rules & audits** | `GET /api/rule-check` · `POST /api/rules/propose` · `GET /api/rules/audit` · `PATCH /api/rules/audit/<id>` · `POST /api/rules/check` |
| **Fixes** | `GET /api/fixes?head=` · `POST /api/fixes/propose` · `GET /api/fixes/proposal?head=` |
| **Verification & CRAP** | `POST /api/verify/runs` · `GET /api/verify/runs` · `GET /api/verify/runs/<id>` · `GET /api/crap?base=&head=` |
| **Push** | `GET /api/push/key` · `POST /api/push/subscribe` · `DELETE /api/push/subscribe` |

See [VERIFICATION.md](VERIFICATION.md) for the standalone CLI/MCP contract and [WORKFLOW.md](WORKFLOW.md) for task/session endpoints.
