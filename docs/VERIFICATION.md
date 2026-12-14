# Verification, agent harness, and CRAP

Verifies committed or uncommitted edits in an offline OS sandbox without modifying your checkout.

![Peekumi verification pipeline](diagrams/verification-pipeline.svg)

## Layers

| Section | Type | Runs in | Blocks / flags |
| --- | --- | --- | --- |
| `CHECKS` (`checks.items`, `newTests`) | Deterministic | Offline OS sandbox | Exit mismatch, timeout, `newTests` passing on base |
| `RULES` (`rules`) | Deterministic AST | Rust, Python, JS/TS parsers | Added breaks; `! DEGRADED` on parser error |
| `SECRETS` | Deterministic scan | `start..head` diff | AWS, GitHub, AI, Stripe, Slack, Google, PEM, hardcoded keys (values redacted) |
| `CRAP RISK` (`coverage`) | Deterministic metric | Sandboxed LCOV + AST | Changed functions with `CRAP > 30` |
| `AGENT REVIEWS` (`reviews`) | Probabilistic | Independent verifier (`graph_lookup` + offline `run_sandbox_probe`) | Blocking `pending` → `! REVIEW`; blocking `fail` → `✗ FAIL` (`probe: "required"` downgrades unproved `fail` to `warn`) |
| `BLIND SPOTS` | Limits | Every run | Parser gaps, diff-scoped unresolved edges, dynamic `import`/`eval`, uncovered files, edited tests/CI/config |

## Badges and exit codes

| Badge | Exit | Condition |
| --- | --- | --- |
| `✓ PASS` | `0` | All checks passed, 0 added breaks, 0 secrets, 0 parser gaps, no pending/failed blocking reviews |
| `✗ FAIL` | `1` | Check failed/timed out, added rule break, secret found, or blocking review failed |
| `! DEGRADED` | `0` | Parser failed or missing for files in rule scope |
| `! REVIEW` | `1` | Checks passed; blocking semantic review is `pending` or errored (fail closed) |
| `! BLOCKED` | `2` | Sandbox error, missing/invalid config, or `prepare` failure (fail closed) |

## Receipts

Receipts print compactly in terminals/agent replies (`peekumi hook`, `peekumi receipt`) and appear automatically in the optional companion PWA's **Receipts** tab (merged read-only from `<repo>/.peekumi/verify/runs`, with inline previews for captured E2E screenshots).

**Pass (with offline browser E2E):**
```text
PEEKUMI  ✓ PASS
[████████████] 7/7 · 0 breaks
9ef12db -> working-tree (1 file)
seatbelt · cfg 9ef12db · loopback

CHECKS
✓ Prettier         4.9s  clean
✓ UI lint          0.3s  0 new debt
✓ JS tests         3.5s  40 passed
✓ Rust fmt         0.6s  clean
✓ Rust clippy     35.3s  0 warnings
✓ Rust tests      43.2s  81 passed
✓ Browser E2E      2m6s  2 suites ok

RULES
✓ 24 rules · 0 added breaks

AGENT REVIEWS (probabilistic)
~ Sandbox & auth  skip  0 matched
~ Test intent     skip  0 matched

BLIND SPOTS
~ CRAP: 1 file uncovered

receipt: v3208ffa4107574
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

AGENT REVIEWS (probabilistic)
✗ API auth         fail  1 issue
  └ api/pay.py:1
    missing tenant auth check
  └ proved: exit 1 · python3 {script}

BLIND SPOTS
~ CRAP: 1 file uncovered

receipt: v96a8ae34ea504a
```

## `.peekumi.json`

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
      },
      {
        "id": "e2e-browser",
        "name": "Browser E2E",
        "layer": "e2e",
        "paths": ["frontend/**", "api/**"],
        "loopback": true,
        "command": ["npx", "--no-install", "playwright", "test"],
        "artifacts": ["test-results/home.png"],
        "timeoutSeconds": 300
      }
    ]
  },
  "reviews": [
    {
      "id": "api-auth",
      "name": "API auth",
      "paths": ["api/**"],
      "prompt": "Verify auth and tenant isolation on changed routes. Cite file:line.",
      "mode": "blocking",
      "probe": "required"
    }
  ]
}
```

- **Custom check layers:** Set `layer` on any `checks.items` entry. Print `PEEKUMI_SIGNAL: <text>` to stdout to set its receipt summary.
- **`newTests`:** Overlays added/edited test files onto `start` (must fail) and `head` (must pass). Optional `paths` filters tests; optional `"loopback": true` enables offline localhost/browser E2E fail-to-pass.
- **Offline browser / localhost E2E (`"loopback": true`):** Optional per-check flag on `checks.items`, `checks.newTests`, or `acceptance` (default `false`, loaded only from committed `start`). Allows `localhost` sockets and read-only Playwright browser cache while keeping outbound internet, `.git`, checkout, and credentials denied (Linux isolates `localhost` in its own network namespace; macOS Seatbelt shares host `localhost` because macOS has no network namespaces).
- **`reviews`:** Runs automatically when `paths` match changed files via Peekumi's zero-tool independent verifier (`source: "independent"`) with server-locked `graph_lookup` (pinned to `start..head`) and `run_sandbox_probe` (max 4 offline Seatbelt/bwrap probes, 60s timeout, no network, no `.git`). `probe` accepts `true` (default, optional sandbox probes), `"required"` (a server-logged failing probe is required to `fail`; unproved `fail` verdicts downgrade server-side to `warn` / `unproved` and LLM self-reported probe fields are stripped), or `false` (read-only opt-out). Pass `--no-reviews` (`run_reviews: false` in MCP) to skip automatic execution, or attach externally via `record_review` (`source: "recorded"`). Findings are grounded strictly to `matchedPaths` and capped at 3. `propose_review` rejects checks that deterministic tools (`checks.items`, `rules[]`, `SECRETS`) already cover.
- **Config ref:** Always loaded from committed `start` (or allowlisted `configRef`), never uncommitted `.peekumi.json`.

## Sandbox

| Boundary | Prepare (`--prepare`) | Check phase (default) |
| --- | --- | --- |
| **Network** | Allowed | Denied (or localhost-only when check sets `"loopback": true`) |
| **Writes** | Archive + `$PEEKUMI_VERIFY_CACHE` | Archive + private `TMPDIR`/`HOME` (`cache` read-only; Linux `/tmp` `0555`) |
| **Denied paths** | `~/.ssh`, `~/.aws`, `~/.config/gh`, Keychains, checkout, `.git`, Peekumi state | Same |
| **Sandbox error** | Fail closed (`! BLOCKED`) | Fail closed (`! BLOCKED`) |

## CLI

| Command | Action |
| --- | --- |
| `peekumi init [--hook] [--cursor] [--dry-run]` | Create batteries-included `.peekumi.json` (linters, tests, LCOV CRAP, Playwright E2E, scoped `reviews[]`), `.gitignore`, `.mcp.json`, Stop hook, or Cursor rule |
| `peekumi verify [--start R] [--head R] [--prepare] [--no-reviews] [--json]` | Verify uncommitted edits (default) or `start..head` |
| `peekumi hook [--no-reviews] [--claude-stop] [--json]` | Run verification gate (`--claude-stop` outputs Claude Stop hook JSON) |
| `peekumi rules check \| propose \| proposals` | Check rules or trial/list pending proposals |
| `peekumi crap [--start R] [--head R] [--json]` | Before/after CRAP scores from sandboxed LCOV |
| `peekumi receipt [id] [--full] [--json]` | Print latest or specific receipt (`--full` includes failure logs) |
| `peekumi mcp [dir]` | Start stdio MCP server |

## MCP (`peekumi mcp`)

All tools and prompts accept an optional `repo` path argument so one global MCP entry works across repos.

### Tools

| Tool | Action |
| --- | --- |
| `verify_all` | Full gate (checks, secrets, rules, CRAP, reviews); returns receipt, JSON, and `fixGuidance` on failure |
| `verify_changes` | Sandboxed checks, rules, and CRAP on working tree or `start..head` |
| `check_rules` | Static rules and unresolved counts |
| `propose_rule` / `propose_check` / `propose_review` | Validate and trial a candidate without editing `.peekumi.json` |
| `record_review` | Attach a review verdict (`pass`/`warn`/`fail` + `file:line`) to a receipt |
| `list_proposals` | List pending proposals |
| `crap_scores` | Before/after CRAP scores from recorded LCOV |
| `graph_lookup` | Read-only static queries (`overview`, `compare`, `relationships`, `search`, `cycles`, `read_file`) |
| `scan_repo` | Read-only stack, manifest, CI, and config scan |
| `verification_history` | Recent persisted receipts |

### Prompts

| Prompt | Scope |
| --- | --- |
| `audit-architecture` | 8-principle rule audit hydrated with live cycles and `.peekumi.json` |
| `setup-verification` | Batteries-included setup: linters, typecheckers, tests, LCOV CRAP, `newTests`, offline `loopback` E2E, rules, and scoped `reviews[]` |
| `add-check-layer` | Add a deterministic tool/script (`layer` + `PEEKUMI_SIGNAL:`) or scoped `reviews` entry |

## CRAP

$$\text{CRAP}(f) = \text{CC}(f)^2 \cdot (1 - \text{cov}(f))^3 + \text{CC}(f) \qquad (\text{risky if } > 30)$$

| Language | Complexity | Coverage input |
| --- | --- | --- |
| **Python** | `crapper 0.1.0` (`PEEKUMI_CRAPPER_PATH`) or Python AST | Sandboxed LCOV |
| **JS / TS / Svelte** | Bundled TypeScript AST (`typescript_ast.mjs --crap`) | Sandboxed LCOV |
| **Rust** | `syn` AST visitor | Sandboxed LCOV |
| **Other** | Reported in `excludedFiles` (`CRAP not available`) | — |

## HTTP API

| Endpoint | Action |
| --- | --- |
| `POST /api/verify/runs` | Start verification run (`{start, head, prepare?, runId?}`, owner only) |
| `GET /api/verify/runs?head=&runId=` | List saved runs, newest first |
| `GET /api/verify/runs/<id>` | Read persisted receipt |
| `GET /api/crap?base=&head=` | Before/after CRAP scores |
