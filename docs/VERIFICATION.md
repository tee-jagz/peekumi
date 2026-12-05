# Verification, agent harness, and CRAP scores

Peekumi helps you decide whether to accept a change from a coding agent. For each commit pair (`start` to `head`, or `HEAD` to uncommitted working-tree edits), Peekumi keeps evidence separated honestly:

1. **Deterministic proof (`CHECKS`, `RULES`, `SECRETS`, `CRAP RISK`):** sandboxed verification checks, fail-to-pass `newTests`, diff secret scanning, static dependency rules, and CRAP scores measured by Peekumi itself.
2. **Scoped semantic judgment (`AGENT REVIEWS`):** optional path-scoped review layers evaluated by an independent read-only agent, always visually separated from deterministic checks and labeled as probabilistic.
3. **External CI:** checks reported by an outside CI service, with the exact commit SHA and read time.
4. **Blind spots (`BLIND SPOTS`):** everything nobody proved — parser gaps, internal vs external/stdlib unresolved links, dynamic imports/evals, uncovered CRAP files, skipped checks, edited tests, edited CI files, edited `.peekumi.json`, and pending reviews.

Peekumi never combines probabilistic judgment or degraded parser output into a false green `PASS`.

## Configure checks, custom layers, and reviews in `.peekumi.json`

Add `checks` and optional `reviews` to `.peekumi.json` at the root of your repository:

```json
{
  "version": 1,
  "groups": {},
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
        "timeoutSeconds": 120,
        "expect": "pass",
        "coverage": "coverage/lcov.info"
      },
      {
        "id": "sql-guard",
        "name": "SQL guard",
        "layer": "security",
        "command": ["node", "scripts/checks/sql-guard.mjs"],
        "timeoutSeconds": 60
      }
    ]
  },
  "reviews": [
    {
      "id": "api-auth",
      "name": "API auth",
      "paths": ["api/**", "backend/routes/**"],
      "prompt": "Verify every added or edited endpoint enforces auth and tenant isolation. Cite exact file:line for every issue.",
      "mode": "blocking"
    }
  ]
}
```

Peekumi always reads `checks`, `rules`, and `reviews` from the committed `start` commit (or an allowlisted `configRef`), never from `head` or uncommitted edits. An agent cannot weaken its own guardrails in the change under review; edits to `.peekumi.json` are flagged explicitly under **Blind spots**.

### Pluggable deterministic check layers (`layer` and `PEEKUMI_SIGNAL:`)

Any CLI tool (`semgrep`, `knip`, `sqlfluff`, `cargo-audit`, `ruff`, `eslint`) or custom repo script (such as `scripts/lint-ui.mjs`) can plug into `checks.items`:

- Tag each item with an optional `layer` slug (`tests`, `lint`, `typecheck`, `security`, `architecture`, `build`, `custom`, or any lowercase slug up to 32 chars).
- Print a single stdout line starting with `PEEKUMI_SIGNAL:` (for example `PEEKUMI_SIGNAL: 0 raw SQL` or `PEEKUMI_SIGNAL: 3 dead exports`) and Peekumi renders that concise signal directly in the visual receipt.
- Optional `paths` globs scope checks (and `newTests`) to matching changed files; unmatched checks record `skipped`, never `passed`.

### Scoped semantic agent review layers (`reviews`)

Use top-level `reviews` only for invariants that static tools cannot prove (auth/tenant checks, zero-downtime migrations, race conditions, UX/copy rules):

- `paths` globs trigger a review layer only when matching files change (`pending` vs `skipped`).
- `mode` is `"advisory"` (default) or `"blocking"`. A pending blocking review downgrades the receipt badge to `! REVIEW`; a failing blocking review flips it to `✗ FAIL` with `file:line` citations.
- Semantic reviews should run in a **fresh read-only reviewer context** separate from the author and attach verdicts via `record_review`. Every receipt with a recorded review explicitly discloses `~ agent reviews are probabilistic` under `BLIND SPOTS`.

### Built-in diff secret scanner and dynamic-import detection

Every verification run scans added diff lines in `start..head` with zero external dependencies:

- **Secrets:** detects AWS keys, GitHub tokens/PATs, Anthropic/OpenAI/Stripe/Slack/Google keys, contiguous PEM private key headers, and high-confidence hardcoded credentials in non-test files. Findings fail verification (`SECRETS ! N LEAKED`) and never echo raw secret values.
- **Dynamic imports / eval:** flags non-literal `import(expr)`, `require(expr)`, `new Function(`, `eval(`, `importlib.import_module(`, and `__import__(` added in non-test source files under `BLIND SPOTS` because static dependency rules cannot trace runtime loads.

## Sandbox isolation

Each verification run checks a private `git archive` copy of `head` with no `.git` folder. Your checkout, branches, and Git hooks never change.

- **Prepare phase (`--prepare`):** Opt-in only. Runs inside the sandbox with network access and writes only to the private copy and the prepare cache (`$PEEKUMI_VERIFY_CACHE`). Peekumi never runs `--prepare` automatically when an agent reports.
- **Check phase:** Runs inside the sandbox with no network access, a private empty `HOME`, a private `TMPDIR`, and a clean environment with no tokens. Any prepared cache is read-only. Access to `~/.ssh`, `~/.aws`, `~/.config/gh`, Keychains, the inspected checkout, and Peekumi state is denied.
- **Process limits:** Each check has a timeout. When time expires, Peekumi kills the entire process group and keeps the last 64 KiB of combined output.
- **Fail closed:** On macOS Peekumi uses Seatbelt (`/usr/bin/sandbox-exec`). On Linux Peekumi uses bubblewrap (`bwrap`) with a read-only `/tmp`. If the sandbox fails or is unavailable, the run stops with state `blocked`. Peekumi never runs repository code without a sandbox.

## Command line and standalone agent harness (no PWA required)

Run verification, dependency rules, CRAP scores, receipt replay, or a combined hook gate directly from a terminal or an external coding agent (Claude Code, Antigravity, Codex, Cursor) without running the Peekumi PWA:

```sh
# Bootstrap .gitignore, starter .peekumi.json (with newTests), .mcp.json, and optional hooks
peekumi init
peekumi init --hook          # also adds Claude Code Stop hook in .claude/settings.json
peekumi init --cursor        # also adds Cursor verification rule in .cursor/rules/peekumi.mdc
peekumi init --dry-run       # preview without writing files

# Iterative development: snapshots uncommitted edits privately against committed HEAD config
peekumi verify
peekumi rules check
peekumi crap
peekumi hook
peekumi hook --claude-stop   # Claude Code Stop hook JSON (blocks on fail with root-cause guidance)
peekumi receipt [id]         # replay latest or specific persisted receipt (--full for failure logs)

# Explicit commit pair
peekumi verify --start main --head HEAD --prepare --json
peekumi rules check --start main --head HEAD --json
```

`peekumi install`, `peekumi upgrade`, and `peekumi setup-agent` automatically:

- symlink `~/.local/bin/peekumi`,
- install the global `peekumi` agent skill into `~/.agents/skills/peekumi/SKILL.md` and `~/.claude/skills/peekumi/SKILL.md`, and
- when Antigravity is installed (`~/.gemini/config` exists), merge `"peekumi"` into `~/.gemini/config/mcp_config.json` without touching other MCP servers.

When `--head` is omitted (or `--working-tree` is passed), Peekumi snapshots uncommitted edits into its private `state/worktree-objects` store without modifying `.git`, the index, or working files — always excluding `.peekumi/`, `.strata/`, and any custom `--state-dir` inside the repository. `.peekumi.json` is still loaded strictly from the committed base commit (`HEAD` or `--start`).

### Mobile-first visual receipt

Every verification run persists checks, rules, secrets, CRAP risk, and scoped reviews together so `peekumi verify`, `peekumi hook`, MCP `verify_all`, and `peekumi receipt` all render the same compact (≤ 36 chars wide) receipt:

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

Receipt status badges are fail-honest:

- `✓ PASS`: all checks matched, zero added rule breaks, zero leaked secrets, zero parser gaps, and no pending/failed blocking reviews.
- `✗ FAIL`: a check failed, a rule broke, a secret leaked, or a blocking review failed.
- `! DEGRADED`: a language parser failed or was unavailable for files in rule scope (`limits.gaps.head` is non-empty); Peekumi never prints a false green `PASS`.
- `! REVIEW`: deterministic checks passed, but a blocking semantic review layer is still `pending`.
- `! BLOCKED`: sandbox unavailable, missing config, or prepare failure.

Exit codes for `peekumi verify` and `peekumi hook`:

- `0`: every configured check matched, zero added rule breaks, and zero leaked secrets.
- `1`: a check failed/timed out, a rule broke, or a secret was leaked.
- `2`: verification was blocked (missing config, invalid commits, prepare failure, or sandbox error).

### Stdio MCP server (`peekumi mcp`)

Register `peekumi mcp` in Claude Code, Antigravity (`~/.gemini/config/mcp_config.json`), Cursor (`.mcp.json`), or Codex so agents can invoke Peekumi directly. Every tool and prompt accepts an optional `repo` path argument so one global MCP server works across any workspace.

Exposed tools:

- `verify_all`: run OS-sandboxed checks, diff secret scanning, static dependency rules, CRAP risk, and scoped review matching together; returns the visual receipt first plus structured JSON (and `fixGuidance` on failure/degradation).
- `verify_changes`: run OS-sandboxed checks + static rules + CRAP against uncommitted edits or `start..head`.
- `check_rules`: evaluate static dependency rules and blind spots on uncommitted edits or `start..head`.
- `propose_rule` / `propose_check` / `propose_review`: validate and trial a candidate rule, check, or scoped review layer and save it as a pending proposal (never mutates `.peekumi.json`).
- `record_review`: attach an independent read-only agent review verdict (`pass`, `warn`, `fail`) with `file:line` citations onto a persisted receipt and return the refreshed visual receipt.
- `list_proposals`: list pending rule, check, and review proposals awaiting owner confirmation.
- `crap_scores`: compute before/after Python, JS/TS/Svelte, and Rust CRAP scores from sandboxed LCOV coverage.
- `graph_lookup`: read-only static code graph queries (`overview`, `compare`, `relationships`, `search`, `cycles`).
- `scan_repo`: read-only stack & manifest scan returning a validated starter `.peekumi.json` candidate and setup status.
- `verification_history`: list recent persisted verification receipts.

Exposed MCP prompts (`prompts/list` and `prompts/get`):

- `audit-architecture`: agent-driven architectural rule discovery grounded in Peekumi's 8 engineering principles (`Layering`, `Acyclic dependencies`, `Dependency inversion`, `Open-closed`, `Separation of concerns`, `Encapsulation`, `Stable dependencies`, `Test isolation`) + live cycles and config.
- `setup-verification`: proactive agent-driven onboarding that inspects manifests and CI workflows to configure linters, formatters, typecheckers, tests, LCOV coverage, `newTests`, and architecture rules without manual JSON editing.
- `add-check-layer`: guides plugging in a deterministic CLI tool/script (`layer` + `PEEKUMI_SIGNAL:`) or a scoped semantic `reviews` layer.

### Root-cause-first fix loop and `Stop` hook

`peekumi hook --claude-stop` emits native Claude Code Stop hook JSON (`systemMessage` on pass, `decision: "block"` on fail/blocked). Across `SKILL.md`, `--claude-stop`, `verify_all`, Cursor rules, built-in sessions, and AI fix proposals, Peekumi directs agents to diagnose and fix the **underlying root cause** (never applying symptom patches or weakening tests/`.peekumi.json`) and to clearly inform the user in the final output whenever fixing the root cause required a broader change.

## HTTP API

- `POST /api/verify/runs`: starts a sandboxed run in the background with `{start, head, prepare?, runId?}` (owner only).
- `GET /api/verify/runs?head=&runId=`: lists saved verification runs, newest first.
- `GET /api/verify/runs/<id>`: reads one verification run record.
- `GET /api/crap?base=&head=`: computes before and after CRAP scores for changed Python, JS/TS/Svelte, and Rust functions.

When a task agent finishes on a repository with `checks` configured at `start`, Peekumi starts an offline verification run automatically. On a failed check, tap **Send failure to agent** to start the next round with the check output.

## Approval binding

An approval record on the server names the exact `start` commit, `head` commit, addressed instructions, optional owner acceptance check hash, and evidence snapshot. Merging requires an approval record that matches the current commits. Both **Update with main** and **Keep these files** (salvage) move the commits and clear the previous approval.

## Coverage and CRAP scores

Peekumi computes before/after CRAP scores for changed **Python, JavaScript/TypeScript/Svelte, and Rust** functions from LCOV coverage reports captured by sandboxed verification runs (`coverage` field on a check item). Coverage never comes from an agent claim.

For each changed function:

```text
CRAP = complexity^2 * (1 - coverage)^3 + complexity
```

A CRAP score above `30` counts as risky. Each score records its coverage commit, verification run ID, artifact path, and calculator:

- **Python:** uses pinned `crapper 0.1.0` when `PEEKUMI_CRAPPER_PATH` is configured (with parser SHA-256 verification), otherwise the embedded isolated Python AST complexity + LCOV calculator.
- **JavaScript / TypeScript / Svelte:** uses Peekumi's bundled TypeScript AST helper (`--crap`) + LCOV.
- **Rust:** uses Peekumi's in-process `syn` syntax complexity visitor + LCOV.

Unsupported languages (such as Go or Java) always show **CRAP not available** with an explicit reason and appear in `excludedFiles`. Supported files changed without LCOV coverage appear explicitly as uncovered in `BLIND SPOTS`.
