# Verification, agent harness, and CRAP

Peekumi verifies committed or uncommitted edits without trusting agent self-reports and without touching your checkout.

## How verification works

```mermaid
flowchart TD
  Diff["start..head\nor HEAD -> working-tree\n(private snapshot, .peekumi/ excluded)"]
  Cfg["Committed .peekumi.json\n(always read from start / allowlisted ref)"]

  Diff --> Archive["git archive copy\n(no .git dir)"]
  Cfg --> Sandbox["Offline OS Sandbox\nSeatbelt (macOS) · bwrap (Linux)\nno net · clean env · RO cache"]
  Archive --> Sandbox

  Sandbox --> Checks["CHECKS\nitems · newTests · PEEKUMI_SIGNAL"]
  Sandbox --> Lcov["LCOV artifacts"]

  Diff --> Secrets["SECRETS & BYPASSES\ndiff secret scan · dynamic imports"]
  Diff --> AST["RULES\nstatic AST · 3 rule forms"]
  Lcov --> CRAP["CRAP RISK\nPython · JS/TS/Svelte · Rust"]
  Diff --> RevMatch["AGENT REVIEWS\npath-scoped · independent read-only"]

  Checks --> Receipt["Mobile-first Receipt (<= 36 chars)\nPersisted in state/verify/runs/<id>.json"]
  Secrets --> Receipt
  AST --> Receipt
  CRAP --> Receipt
  RevMatch --> Receipt
```

## Evidence layers (never blurred together)

| Section | Proof type | Runs where | Fails / blocks on |
| --- | --- | --- | --- |
| **`CHECKS`** (`checks.items`, `newTests`) | Deterministic | Offline OS sandbox | Non-matching exit, timeout, weak `newTests` |
| **`RULES`** (`rules`) | Deterministic AST | Static parsers (Rust, Python, TS) | Added rule breaks; `! DEGRADED` on parser failure |
| **`SECRETS`** (built-in) | Deterministic scan | `start..head` unified diff | AWS, GitHub, AI, Stripe, Slack, Google, PEM, hardcoded secrets (never echoed) |
| **`CRAP RISK`** (`coverage`) | Deterministic metric | Sandboxed LCOV + AST complexity | Flags changed functions with `CRAP > 30` |
| **`AGENT REVIEWS`** (`reviews`) | Probabilistic judgment | Fresh read-only reviewer (outside sandbox) | Blocking `pending` → `! REVIEW`; blocking `fail` → `✗ FAIL` |
| **`BLIND SPOTS`** | Explicit limits | Always printed | Parser gaps, internal vs external unresolved, dynamic `import`/`eval`, uncovered files, edited tests/CI/config |

## Receipt badges and exit codes

| Badge | Exit (`verify`/`hook`) | Meaning |
| --- | --- | --- |
| `✓ PASS` | `0` | All checks matched, 0 added breaks, 0 leaked secrets, 0 parser gaps, no pending/failed blocking reviews |
| `✗ FAIL` | `1` | Check failed/timed out, rule broken, secret leaked, or blocking agent review failed |
| `! DEGRADED` | `0` *(flagged loudly)* | Language parser failed or unavailable for files in rule scope — refuses false green `PASS` |
| `! REVIEW` | `0` *(flagged loudly)* | Deterministic checks passed, but a `blocking` semantic review layer is still `pending` |
| `! BLOCKED` | `2` | Sandbox unavailable, missing/invalid config, or prepare failure (fail closed) |

## Real receipt anatomy (≤ 36 chars wide)

**Clean pass:**
```text
PEEKUMI  ✓ PASS
[████████████] 6/6 · 0 breaks
6420baa -> working-tree (2 files)
seatbelt · cfg 6420baa

CHECKS
✓ Prettier         4.1s  clean
✓ UI lint          0.2s  0 new debt
✓ JS tests         3.3s  40 passed
✓ Rust fmt         0.6s  clean
✓ Rust clippy     35.3s  0 warnings
✓ Rust tests      59.2s  78 passed

RULES
✓ 24 rules · 0 added breaks

BLIND SPOTS
~ 110 internal unresolved
~ 12.0k external/stdlib calls
~ CRAP: 2 files uncovered

receipt: v67bfd348f8fec0
```

**Custom check + rule break + blocking review:**
```text
PEEKUMI  ✗ FAIL
[████████████] 1/1 · 1 break
df93712 -> working-tree (1 file)
seatbelt · cfg df93712

CHECKS
✓ SQL guard        51ms  0 raw SQL

RULES  (1 break / 1)
api/pay.py
  └─(imports)─✗▶ adapters/stripe.py
     rule: no-direct-adapter

AGENT REVIEWS
✗ API auth         fail  1 issue
  └ api/pay.py:1 missing auth check

BLIND SPOTS
~ CRAP: 1 file uncovered
~ agent reviews are probabilistic

receipt: v96a8ae34ea504a
```

## `.peekumi.json` schema at a glance

```json
{
  "version": 1,
  "groups": { "api": ["api/**"] },
  "rules": [],
  "checks": {
    "prepare": {
      "command": ["npm", "ci"],
      "timeoutSeconds": 300,
      "cacheKey": ["package-lock.json"],
      "cacheDirs": ["node_modules"]
    },
    "newTests": {
      "command": ["node", "--test", "{files}"],
      "timeoutSeconds": 120,
      "paths": ["test/*.test.mjs"]
    },
    "items": [
      {
        "id": "unit",
        "name": "Unit tests",
        "layer": "tests",
        "command": ["pytest", "--cov=pkg", "--cov-report=lcov:coverage/lcov.info"],
        "coverage": "coverage/lcov.info",
        "timeoutSeconds": 120
      },
      {
        "id": "sql-guard",
        "name": "SQL guard",
        "layer": "security",
        "command": ["node", "scripts/checks/sql-guard.mjs"]
      }
    ]
  },
  "reviews": [
    {
      "id": "api-auth",
      "name": "API auth",
      "paths": ["api/**"],
      "prompt": "Verify auth and tenant isolation on changed routes. Cite file:line.",
      "mode": "blocking"
    }
  ]
}
```

| Feature | How it works |
| --- | --- |
| **Custom check `layer` & `PEEKUMI_SIGNAL:`** | Tag any CLI tool (`semgrep`, `knip`, `sqlfluff`, `ruff`) or script with `layer`. Print `PEEKUMI_SIGNAL: 0 raw SQL` to render a crisp outcome directly in the receipt. |
| **Fail-to-pass `newTests`** | Runs added/edited test files overlaid onto `start` (must fail) and `head` (must pass). Optional `paths` scopes it to sandbox-safe unit tests. Receipt shows the real test filename. |
| **Scoped `reviews`** | Triggers only when `paths` match changed files. Evaluated by an independent read-only reviewer and attached via `record_review`. |
| **Anti-tamper config** | Always loaded from committed `start` (or allowlisted `configRef`), never dirty `.peekumi.json`. |

## Sandbox guarantees

| Boundary | Prepare (`--prepare`, opt-in) | Check phase (default) |
| --- | --- | --- |
| **Network** | Allowed | **Denied** |
| **Filesystem write** | Private archive + `$PEEKUMI_VERIFY_CACHE` | Private archive + private `TMPDIR`/`HOME` only (`cache` is read-only; Linux `/tmp` is `0555`) |
| **Secrets & checkout** | `~/.ssh`, `~/.aws`, `~/.config/gh`, Keychains, checkout, `.git`, and Peekumi state denied | Same |
| **On sandbox error** | Fail closed (`blocked`) — never runs unsandboxed | Fail closed (`blocked`) — never runs unsandboxed |

## CLI reference (no PWA required)

| Command | Purpose |
| --- | --- |
| `peekumi init [--hook] [--cursor] [--dry-run]` | Bootstrap `.gitignore`, starter `.peekumi.json` (with `newTests`), `.mcp.json`, Claude Stop hook, or Cursor rule |
| `peekumi verify [--start R] [--head R] [--prepare] [--json]` | Run sandboxed checks + secrets + rules + CRAP + review matching on uncommitted edits (default) or `start..head` |
| `peekumi hook [--claude-stop] [--json]` | Combined verification gate (`--claude-stop` emits Claude Code Stop hook JSON with root-cause fix guidance on block) |
| `peekumi rules check \| propose \| proposals` | Check static rules or trial/list pending rule proposals |
| `peekumi crap [--start R] [--head R] [--json]` | Before/after Python, JS/TS/Svelte, and Rust CRAP scores from sandboxed LCOV |
| `peekumi receipt [id] [--full] [--json]` | Replay latest or specific persisted receipt (`--full` appends failed check logs) |
| `peekumi mcp [dir]` | Start stdio MCP server for Claude Code, Antigravity, Cursor, or Codex |

## MCP tools and prompts (`peekumi mcp`)

Every tool and prompt accepts an optional `repo` path argument so one global MCP server (e.g. `~/.gemini/config/mcp_config.json`) works across all repositories.

### Tools

| Tool | Purpose |
| --- | --- |
| `verify_all` | Full verification gate (checks + secrets + rules + CRAP + reviews); returns visual receipt + JSON + `fixGuidance` on fail |
| `verify_changes` | Sandboxed checks + static rules + CRAP on uncommitted edits or `start..head` |
| `check_rules` | Static dependency rules and internal/external blind spots |
| `propose_rule` / `propose_check` / `propose_review` | Validate & trial a candidate rule, check layer, or semantic review without editing `.peekumi.json` |
| `record_review` | Attach an independent read-only review verdict (`pass`/`warn`/`fail` + `file:line`) to a receipt |
| `list_proposals` | List pending owner proposals |
| `crap_scores` | Before/after multi-language CRAP scores from recorded LCOV |
| `graph_lookup` | Read-only static graph queries (`overview`, `compare`, `relationships`, `search`, `cycles`) |
| `scan_repo` | Read-only stack, manifest, CI, and setup status scan |
| `verification_history` | Recent persisted receipts |

### Prompts (`prompts/list`, `prompts/get`)

| Prompt | What it guides the agent to do |
| --- | --- |
| `audit-architecture` | Collaborative 8-principle rule audit hydrated with live cycles + `.peekumi.json` (trials candidates via `propose_rule`) |
| `setup-verification` | Proactive init reading manifests & CI to wire linters, typecheckers, tests, LCOV coverage, `newTests`, and rules |
| `add-check-layer` | Plug in a deterministic tool/script (`layer` + `PEEKUMI_SIGNAL:`) or a scoped semantic `reviews` layer |

## Multi-language CRAP risk

$$\text{CRAP}(f) = \text{CC}(f)^2 \cdot (1 - \text{cov}(f))^3 + \text{CC}(f) \qquad (\text{risky if } > 30)$$

| Language | Complexity engine | Coverage input |
| --- | --- | --- |
| **Python** | Pinned `crapper 0.1.0` (`PEEKUMI_CRAPPER_PATH`) or isolated Python AST | Sandboxed LCOV (`coverage`) |
| **JS / TS / Svelte** | Bundled TypeScript AST (`typescript_ast.mjs --crap`) | Sandboxed LCOV (e.g. `node --test --experimental-test-coverage`) |
| **Rust** | In-process `syn` AST visitor | Sandboxed LCOV (e.g. `cargo llvm-cov --lcov`) |
| **Other** (Go, Java, etc.) | Explicit `CRAP not available` in `excludedFiles` | — |

## Root-cause-first fix loop

Across `SKILL.md`, `--claude-stop`, `verify_all`, Cursor rules, sessions, and fix proposals, Peekumi directs agents to:
1. Diagnose and fix the **root cause** (never patch symptoms, silence warnings, or weaken tests/`.peekumi.json`).
2. Re-verify until the receipt is clean, and quote the verbatim receipt.
3. Explicitly inform the user in the final output whenever fixing the root cause required a **broader change**.

## HTTP API (PWA mode)

| Endpoint | Purpose |
| --- | --- |
| `POST /api/verify/runs` | Start sandboxed verification run (`{start, head, prepare?, runId?}`, owner only) |
| `GET /api/verify/runs?head=&runId=` | List saved verification runs, newest first |
| `GET /api/verify/runs/<id>` | Read one persisted verification receipt |
| `GET /api/crap?base=&head=` | Before/after CRAP scores for changed Python, JS/TS/Svelte, and Rust functions |
