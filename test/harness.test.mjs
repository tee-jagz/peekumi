/** @module End-to-end tests for Peekumi's standalone agent verification harness (CLI + stdio MCP + hook gate). */
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, writeFile, mkdir, rm, readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { execFile, spawn, spawnSync } from "node:child_process";
import { promisify } from "node:util";
import { RUST_BINARY } from "./rust-support.mjs";

const execFileAsync = promisify(execFile);

const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "Test",
  GIT_AUTHOR_EMAIL: "test@example.com",
  GIT_COMMITTER_NAME: "Test",
  GIT_COMMITTER_EMAIL: "test@example.com",
};

async function git(dir, ...args) {
  const { stdout } = await execFileAsync("git", ["-C", dir, ...args], {
    env: GIT_ENV,
  });
  return stdout.trim();
}

async function makeRepo() {
  const dir = await mkdtemp(path.join(tmpdir(), "peekumi-harness-repo-"));
  const state = await mkdtemp(path.join(tmpdir(), "peekumi-harness-state-"));
  await git(dir, "init", "-q", "-b", "main");
  await mkdir(path.join(dir, "ui"), { recursive: true });
  await mkdir(path.join(dir, "db"), { recursive: true });
  await writeFile(
    path.join(dir, ".peekumi.json"),
    JSON.stringify(
      {
        version: 1,
        groups: {
          ui: ["ui/**"],
          db: ["db/**"],
        },
        rules: [
          {
            id: "ui-no-db",
            from: "ui",
            to: ["db"],
            kinds: ["imports"],
            message: "UI must not import DB directly.",
          },
        ],
        checks: {
          items: [
            {
              id: "guard",
              name: "Guard file check",
              command: [
                "python3",
                "-c",
                "import pathlib, sys; sys.exit(0 if pathlib.Path('ok.txt').read_text().strip() == 'good' else 1)",
              ],
            },
          ],
        },
      },
      null,
      2,
    ),
  );
  await writeFile(
    path.join(dir, "ui/view.py"),
    "def render():\n    return 1\n",
  );
  await writeFile(
    path.join(dir, "db/store.py"),
    "def query():\n    return 2\n",
  );
  await writeFile(path.join(dir, "ok.txt"), "good\n");
  await git(dir, "add", ".");
  await git(dir, "commit", "-qm", "Initial commit");
  const head = await git(dir, "rev-parse", "HEAD");
  return {
    dir,
    state,
    head,
    async close() {
      await rm(dir, { recursive: true, force: true });
      await rm(state, { recursive: true, force: true });
    },
  };
}

function runCli(args) {
  const res = spawnSync(RUST_BINARY, args, {
    encoding: "utf8",
    timeout: 60000,
  });
  let json = null;
  try {
    json = JSON.parse(res.stdout);
  } catch {}
  return { status: res.status, stdout: res.stdout, stderr: res.stderr, json };
}

async function runMcpSession(repoDir, stateDir, requests) {
  return await new Promise((resolve, reject) => {
    const child = spawn(
      RUST_BINARY,
      ["mcp", repoDir, "--state-dir", stateDir],
      { stdio: ["pipe", "pipe", "pipe"] },
    );
    let out = "";
    let err = "";
    child.stdout.on("data", (d) => (out += d.toString()));
    child.stderr.on("data", (d) => (err += d.toString()));
    child.on("error", reject);
    child.on("close", (code) => {
      const responses = out
        .trim()
        .split("\n")
        .filter(Boolean)
        .map((line) => JSON.parse(line));
      resolve({ code, responses, stderr: err });
    });
    child.stdin.end(requests.map((r) => JSON.stringify(r)).join("\n") + "\n");
  });
}

test("iterative working-tree verify & hook gate run in sandbox without commits and ignore dirty .peekumi.json tampering", async (t) => {
  const repo = await makeRepo();
  t.after(() => repo.close());

  // 1. Clean working tree passes hook gate (verify + rules)
  const cleanHook = runCli([
    "hook",
    repo.dir,
    "--state-dir",
    repo.state,
    "--json",
  ]);
  assert.equal(cleanHook.status, 0, cleanHook.stderr || cleanHook.stdout);
  assert.equal(cleanHook.json.state, "passed");
  assert.equal(cleanHook.json.verify.headIsWorktree, false);

  // 2. Break ok.txt in uncommitted working tree AND tamper with uncommitted .peekumi.json
  // to try to replace the check with `true`. Peekumi MUST ignore dirty .peekumi.json!
  await writeFile(path.join(repo.dir, "ok.txt"), "broken\n");
  const originalConfig = await readFile(
    path.join(repo.dir, ".peekumi.json"),
    "utf8",
  );
  await writeFile(
    path.join(repo.dir, ".peekumi.json"),
    JSON.stringify({
      version: 1,
      groups: {},
      rules: [],
      checks: {
        items: [
          {
            id: "guard",
            command: ["python3", "-c", "import sys; sys.exit(0)"],
          },
        ],
      },
    }),
  );

  // Calling `peekumi verify` with NO --head automatically snapshots uncommitted edits
  const dirtyVerify = runCli([
    "verify",
    repo.dir,
    "--state-dir",
    repo.state,
    "--json",
  ]);
  assert.equal(
    dirtyVerify.status,
    1,
    "Dirty tampered .peekumi.json must NOT defeat committed checks",
  );
  assert.equal(dirtyVerify.json.state, "failed");
  assert.equal(dirtyVerify.json.headIsWorktree, true);
  assert.equal(dirtyVerify.json.configCommit, repo.head);
  assert.equal(dirtyVerify.json.configChanged, true);

  // Git checkout was never committed or modified by Peekumi
  assert.equal(await git(repo.dir, "rev-parse", "HEAD"), repo.head);

  // 3. Restore ok.txt and .peekumi.json, then break a dependency rule in uncommitted ui/view.py
  await writeFile(path.join(repo.dir, "ok.txt"), "good\n");
  await writeFile(path.join(repo.dir, ".peekumi.json"), originalConfig);
  await writeFile(
    path.join(repo.dir, "ui/view.py"),
    "from db.store import query\ndef render():\n    return query()\n",
  );

  const dirtyRules = runCli([
    "rules",
    "check",
    repo.dir,
    "--state-dir",
    repo.state,
    "--json",
  ]);
  assert.equal(dirtyRules.status, 1);
  assert.equal(dirtyRules.json.headIsWorktree, true);
  assert.equal(dirtyRules.json.added.length, 1);
  assert.equal(dirtyRules.json.added[0].rule, "ui-no-db");

  // Hook gate fails with exit 1 because rules broke even though guard check passes
  const brokenRuleHook = runCli([
    "hook",
    repo.dir,
    "--state-dir",
    repo.state,
    "--json",
  ]);
  assert.equal(brokenRuleHook.status, 1);
  assert.equal(brokenRuleHook.json.state, "failed");
  assert.equal(brokenRuleHook.json.verify.state, "passed");
  assert.equal(brokenRuleHook.json.rules.added.length, 1);
  assert.match(brokenRuleHook.json.receipt, /PEEKUMI\s+✗ FAIL/);
  assert.match(brokenRuleHook.json.receipt, /└─\(imports\)─✗▶ db\/store\.py/);
  assert.match(brokenRuleHook.json.receipt, /BLIND SPOTS/);

  // --claude-stop emits decision: "block" JSON on failure
  const claudeStopFail = runCli([
    "hook",
    repo.dir,
    "--state-dir",
    repo.state,
    "--claude-stop",
  ]);
  assert.equal(claudeStopFail.status, 0);
  assert.equal(claudeStopFail.json.decision, "block");
  assert.match(claudeStopFail.json.reason, /PEEKUMI\s+✗ FAIL/);
  assert.match(claudeStopFail.json.reason, /root cause/i);
  assert.match(claudeStopFail.json.reason, /broader change/i);
  assert.match(brokenRuleHook.json.fixGuidance, /root cause/i);

  // Restore valid ui/view.py -> --claude-stop emits systemMessage with PASS receipt
  await writeFile(
    path.join(repo.dir, "ui/view.py"),
    "def render():\n    return 1\n",
  );
  const claudeStopPass = runCli([
    "hook",
    repo.dir,
    "--state-dir",
    repo.state,
    "--claude-stop",
  ]);
  assert.equal(claudeStopPass.status, 0);
  assert.equal(claudeStopPass.json.decision, undefined);
  assert.match(claudeStopPass.json.systemMessage, /PEEKUMI\s+✓ PASS/);
  assert.match(claudeStopPass.json.systemMessage, /BLIND SPOTS/);

  // peekumi receipt replays the complete persisted receipt including RULES and BLIND SPOTS
  const latestReceipt = runCli([
    "receipt",
    "--dir",
    repo.dir,
    "--state-dir",
    repo.state,
  ]);
  assert.equal(latestReceipt.status, 0, latestReceipt.stderr);
  assert.match(latestReceipt.stdout, /PEEKUMI\s+✓ PASS/);
  assert.match(latestReceipt.stdout, /RULES\n✓ 1 rule · 0 added breaks/);
  assert.match(latestReceipt.stdout, /BLIND SPOTS/);
  assert.match(latestReceipt.stdout, /receipt: v/);

  // Standalone `peekumi verify` also persists and prints RULES alongside CHECKS
  const fullVerify = runCli(["verify", repo.dir, "--state-dir", repo.state]);
  assert.equal(fullVerify.status, 0, fullVerify.stderr);
  assert.match(fullVerify.stdout, /CHECKS/);
  assert.match(fullVerify.stdout, /RULES\n✓ 1 rule · 0 added breaks/);
  assert.match(fullVerify.stdout, /BLIND SPOTS/);
});

test("peekumi mcp exposes verify, rules, proposals, crap, graph lookup, and history over stdio without running the PWA", async (t) => {
  const repo = await makeRepo();
  t.after(() => repo.close());
  const originalConfig = await readFile(
    path.join(repo.dir, ".peekumi.json"),
    "utf8",
  );

  // Uncommitted working-tree edit (valid code, no commit)
  await writeFile(
    path.join(repo.dir, "ui/view.py"),
    "def render():\n    return 42\n",
  );

  const { code, responses, stderr } = await runMcpSession(
    repo.dir,
    repo.state,
    [
      { jsonrpc: "2.0", id: 1, method: "initialize", params: {} },
      { jsonrpc: "2.0", method: "notifications/initialized" },
      { jsonrpc: "2.0", id: 2, method: "tools/list" },
      {
        jsonrpc: "2.0",
        id: 3,
        method: "tools/call",
        params: { name: "verify_changes", arguments: {} },
      },
      {
        jsonrpc: "2.0",
        id: 4,
        method: "tools/call",
        params: { name: "check_rules", arguments: {} },
      },
      {
        jsonrpc: "2.0",
        id: 5,
        method: "tools/call",
        params: {
          name: "propose_rule",
          arguments: {
            groups: { db: ["db/**"], ui: ["ui/**"] },
            rule: {
              id: "db-no-ui",
              from: "db",
              to: ["ui"],
              kinds: ["imports"],
              message: "DB must not depend on UI.",
            },
            reason: "Keep data layer independent of UI",
          },
        },
      },
      {
        jsonrpc: "2.0",
        id: 6,
        method: "tools/call",
        params: {
          name: "propose_check",
          arguments: {
            id: "syntax-check",
            name: "Python compile check",
            command: ["python3", "-m", "py_compile", "ui/view.py"],
            paths: ["ui/**"],
          },
        },
      },
      {
        jsonrpc: "2.0",
        id: 7,
        method: "tools/call",
        params: {
          name: "propose_check",
          arguments: {
            id: "bad-env",
            command: ["python3", "-c", "print(1)"],
            env: { AWS_SECRET_ACCESS_KEY: "nope" },
          },
        },
      },
      {
        jsonrpc: "2.0",
        id: 8,
        method: "tools/call",
        params: { name: "list_proposals", arguments: {} },
      },
      {
        jsonrpc: "2.0",
        id: 9,
        method: "tools/call",
        params: {
          name: "graph_lookup",
          arguments: { action: "search", query: "render" },
        },
      },
      {
        jsonrpc: "2.0",
        id: 10,
        method: "tools/call",
        params: { name: "crap_scores", arguments: {} },
      },
      {
        jsonrpc: "2.0",
        id: 11,
        method: "tools/call",
        params: { name: "verification_history", arguments: { limit: 5 } },
      },
    ],
  );

  assert.equal(code, 0, stderr);
  assert.equal(responses.length, 11);

  const byId = new Map(responses.map((r) => [r.id, r]));
  assert.equal(byId.get(1).result.serverInfo.name, "peekumi-harness");
  const toolNames = byId.get(2).result.tools.map((tool) => tool.name);
  for (const expected of [
    "verify_all",
    "verify_changes",
    "check_rules",
    "propose_rule",
    "propose_check",
    "list_proposals",
    "crap_scores",
    "graph_lookup",
    "scan_repo",
    "verification_history",
  ]) {
    assert.ok(toolNames.includes(expected), `missing tool ${expected}`);
  }

  const parseTool = (id) => {
    const res = byId.get(id).result;
    assert.notEqual(res.isError, true, res.content?.[0]?.text);
    return JSON.parse(res.content.at(-1).text);
  };

  // verify_changes returns the visual receipt as content[0] and JSON as content[1]
  assert.equal(byId.get(3).result.content.length, 2);
  assert.match(byId.get(3).result.content[0].text, /PEEKUMI\s+✓ PASS/);
  const verified = parseTool(3);
  assert.equal(verified.state, "passed");
  assert.equal(verified.headIsWorktree, true);
  assert.match(verified.report, /PEEKUMI\s+✓ PASS/);

  // check_rules succeeded with 0 added breaks
  const rulesRes = parseTool(4);
  assert.equal(rulesRes.added.length, 0);
  assert.equal(rulesRes.headIsWorktree, true);

  // propose_rule validated & persisted pending proposal without modifying .peekumi.json
  const propRule = parseTool(5);
  assert.equal(propRule.status, "proposed");
  assert.equal(propRule.applied, false);
  assert.equal(propRule.ownerConfirmationRequired, true);
  assert.equal(propRule.ruleId, "db-no-ui");

  // propose_check validated & persisted pending proposal
  const propCheck = parseTool(6);
  assert.equal(propCheck.status, "proposed");
  assert.equal(propCheck.applied, false);
  assert.equal(propCheck.checkId, "syntax-check");

  // unsafe env check proposal rejected
  assert.equal(byId.get(7).result.isError, true);

  // list_proposals returns both pending proposals
  const proposals = parseTool(8);
  assert.equal(proposals.proposals.length, 2);

  // graph_lookup finds render in ui/view.py
  const lookup = parseTool(9);
  assert.ok(JSON.stringify(lookup).includes("render"));

  // crap_scores responds cleanly without crashing
  const crap = parseTool(10);
  assert.equal(crap.headIsWorktree, true);

  // verification_history includes the receipt from verify_changes
  const history = parseTool(11);
  assert.ok(history.runs.some((r) => r.id === verified.id));

  // CRITICAL INVARIANT: .peekumi.json was NEVER modified by any MCP tool
  assert.equal(
    await readFile(path.join(repo.dir, ".peekumi.json"), "utf8"),
    originalConfig,
  );
});

test("scan_repo (MCP) is read-only and peekumi init bootstraps .peekumi.json, .gitignore, .mcp.json, and Stop hook idempotently", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "peekumi-init-repo-"));
  const state = await mkdtemp(path.join(tmpdir(), "peekumi-init-state-"));
  t.after(async () => {
    await rm(dir, { recursive: true, force: true });
    await rm(state, { recursive: true, force: true });
  });

  await git(dir, "init", "-q", "-b", "main");
  await mkdir(path.join(dir, "src"), { recursive: true });
  await writeFile(
    path.join(dir, "package.json"),
    JSON.stringify(
      {
        name: "pocket-ally-fixture",
        scripts: {
          lint: "echo lint",
          test: "node --test",
        },
      },
      null,
      2,
    ),
  );
  await writeFile(path.join(dir, "src/index.ts"), "export const ok = 1;\n");
  await mkdir(path.join(dir, "api"), { recursive: true });
  await writeFile(path.join(dir, "api/users.ts"), "export const users = [];\n");
  await mkdir(path.join(dir, "test"), { recursive: true });
  await writeFile(path.join(dir, "test/ok.test.mjs"), "import 'node:test';\n");
  await writeFile(
    path.join(dir, "playwright.config.ts"),
    "export default {};\n",
  );
  // Pre-existing MCP server in .mcp.json must be preserved when init merges peekumi
  await writeFile(
    path.join(dir, ".mcp.json"),
    JSON.stringify(
      { mcpServers: { other: { command: "other-mcp" } } },
      null,
      2,
    ),
  );
  await git(dir, "add", ".");
  await git(dir, "commit", "-qm", "Initial");

  // 1. MCP scan_repo returns starterConfig without creating .peekumi.json
  const mcp = await runMcpSession(dir, state, [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: {} },
    {
      jsonrpc: "2.0",
      id: 2,
      method: "tools/call",
      params: { name: "scan_repo", arguments: {} },
    },
  ]);
  assert.equal(mcp.code, 0, mcp.stderr);
  const scanRes = JSON.parse(mcp.responses[1].result.content[0].text);
  assert.equal(scanRes.setup.hasConfig, false);
  assert.equal(scanRes.setup.hasMcpConfig, false);
  const checkIds = scanRes.starterConfig.checks.items.map((c) => c.id);
  assert.ok(checkIds.includes("lint"));
  assert.ok(checkIds.includes("unit-tests"));
  assert.ok(checkIds.includes("e2e-browser"));
  const e2eItem = scanRes.starterConfig.checks.items.find(
    (c) => c.id === "e2e-browser",
  );
  assert.equal(e2eItem.loopback, true);
  assert.equal(e2eItem.layer, "e2e");
  const reviewIds = scanRes.starterConfig.reviews.map((r) => r.id);
  assert.ok(reviewIds.includes("security-auth"));
  assert.ok(reviewIds.includes("test-intent"));

  // 2. peekumi init --dry-run writes nothing
  const dry = runCli([
    "init",
    dir,
    "--state-dir",
    state,
    "--dry-run",
    "--hook",
    "--json",
  ]);
  assert.equal(dry.status, 0, dry.stderr);
  assert.equal(dry.json.dryRun, true);
  assert.ok(dry.json.actions.length >= 4);
  await assert.rejects(() => readFile(path.join(dir, ".peekumi.json")));

  // 3. peekumi init --hook --cursor writes starter config (with newTests), .gitignore, merges .mcp.json, .claude/settings.json & .cursor/rules/peekumi.mdc
  const init = runCli([
    "init",
    dir,
    "--state-dir",
    state,
    "--hook",
    "--cursor",
    "--json",
  ]);
  assert.equal(init.status, 0, init.stderr);
  assert.equal(init.json.dryRun, false);

  const gitignore = await readFile(path.join(dir, ".gitignore"), "utf8");
  assert.match(gitignore, /\.peekumi\//);

  const cfg = JSON.parse(
    await readFile(path.join(dir, ".peekumi.json"), "utf8"),
  );
  assert.equal(cfg.version, 1);
  assert.ok(cfg.groups.src);
  assert.ok(cfg.checks.items.some((c) => c.id === "unit-tests"));
  assert.ok(cfg.checks.newTests?.command?.includes("{files}"));

  const cursorRule = await readFile(
    path.join(dir, ".cursor/rules/peekumi.mdc"),
    "utf8",
  );
  assert.match(cursorRule, /verify_all/);

  const mcpJson = JSON.parse(
    await readFile(path.join(dir, ".mcp.json"), "utf8"),
  );
  assert.equal(mcpJson.mcpServers.other.command, "other-mcp");
  assert.deepEqual(mcpJson.mcpServers.peekumi.args, ["mcp", "."]);

  const claudeSettings = JSON.parse(
    await readFile(path.join(dir, ".claude/settings.json"), "utf8"),
  );
  assert.ok(JSON.stringify(claudeSettings.hooks.Stop).includes("peekumi hook"));

  // 4. Re-running peekumi init is idempotent and does not overwrite existing config
  const again = runCli([
    "init",
    dir,
    "--state-dir",
    state,
    "--hook",
    "--cursor",
    "--json",
  ]);
  assert.equal(again.status, 0, again.stderr);
  assert.equal(again.json.actions.length, 0);
  assert.ok(again.json.skipped.length >= 5);
});

test("verification blocks leaked secrets without echoing values and flags dynamic imports in BLIND SPOTS", async (t) => {
  const repo = await makeRepo();
  t.after(() => repo.close());

  const synthToken = ["ghp_", "9876543210AbCdEfGhIjKlMnOp"].join("");
  await writeFile(
    path.join(repo.dir, "ui/view.py"),
    `import importlib\nTOKEN = "${synthToken}"\nmod = importlib.import_module("os")\ndef render():\n    return 1\n`,
  );

  const res = runCli(["verify", repo.dir, "--state-dir", repo.state]);
  assert.equal(res.status, 1, res.stdout + res.stderr);
  assert.match(res.stdout, /PEEKUMI\s+✗ FAIL/);
  assert.match(res.stdout, /SECRETS\s+! 1 LEAKED/);
  assert.match(res.stdout, /GitHub token/);
  assert.ok(
    !res.stdout.includes(synthToken),
    "Raw secret value must never be echoed in the receipt",
  );
  assert.match(res.stdout, /! dynamic import: ui\/view\.py/);
});

test("custom check layer PEEKUMI_SIGNAL, scoped AGENT REVIEWS, and MCP prompts work end-to-end", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "peekumi-layers-repo-"));
  const state = await mkdtemp(path.join(tmpdir(), "peekumi-layers-state-"));
  t.after(async () => {
    await rm(dir, { recursive: true, force: true });
    await rm(state, { recursive: true, force: true });
  });
  await git(dir, "init", "-q", "-b", "main");
  await mkdir(path.join(dir, "api"), { recursive: true });
  await writeFile(
    path.join(dir, ".peekumi.json"),
    JSON.stringify(
      {
        version: 1,
        groups: { api: ["api/**"] },
        rules: [],
        checks: {
          items: [
            {
              id: "sql-guard",
              name: "SQL guard",
              layer: "security",
              command: [
                "python3",
                "-c",
                "print('PEEKUMI_SIGNAL: 0 raw queries')",
              ],
            },
          ],
        },
        reviews: [
          {
            id: "api-auth",
            name: "API auth",
            paths: ["api/**"],
            prompt: "Verify every changed API handler checks auth.",
            mode: "blocking",
          },
        ],
      },
      null,
      2,
    ),
  );
  await writeFile(
    path.join(dir, "api/users.py"),
    "def list_users():\n    return []\n",
  );
  await git(dir, "add", ".");
  await git(dir, "commit", "-qm", "Initial commit");

  // Dirty edit to api/users.py triggers both custom check layer and scoped blocking review
  await writeFile(
    path.join(dir, "api/users.py"),
    "def list_users():\n    return ['alice']\n",
  );

  const { code, responses, stderr } = await runMcpSession(dir, state, [
    { jsonrpc: "2.0", id: 1, method: "initialize", params: {} },
    { jsonrpc: "2.0", id: 2, method: "prompts/list", params: {} },
    {
      jsonrpc: "2.0",
      id: 3,
      method: "prompts/get",
      params: { name: "audit-architecture", arguments: { focus: "adapters" } },
    },
    {
      jsonrpc: "2.0",
      id: 4,
      method: "tools/call",
      params: { name: "verify_all", arguments: { run_reviews: false } },
    },
    {
      jsonrpc: "2.0",
      id: 5,
      method: "tools/call",
      params: {
        name: "record_review",
        arguments: {
          review_id: "api-auth",
          verdict: "fail",
          summary: "Missing auth check",
          reviewer: "fresh-reviewer",
          findings: [
            { path: "api/users.py", line: 1, message: "missing auth guard" },
          ],
        },
      },
    },
    {
      jsonrpc: "2.0",
      id: 6,
      method: "tools/call",
      params: {
        name: "record_review",
        arguments: {
          review_id: "api-auth",
          verdict: "pass",
          summary: "Auth verified",
          reviewer: "fresh-reviewer",
          findings: [],
        },
      },
    },
    {
      jsonrpc: "2.0",
      id: 7,
      method: "tools/call",
      params: {
        name: "propose_review",
        arguments: {
          id: "migration-safety",
          name: "Migration safety",
          paths: ["migrations/**"],
          prompt: "Check for destructive alters without backfill.",
          mode: "advisory",
        },
      },
    },
  ]);

  assert.equal(code, 0, stderr);
  assert.ok(responses[0].result.capabilities.prompts);

  const promptNames = responses[1].result.prompts.map((p) => p.name);
  assert.ok(promptNames.includes("audit-architecture"));
  assert.ok(promptNames.includes("setup-verification"));
  assert.ok(promptNames.includes("add-check-layer"));

  const auditText = responses[2].result.messages[0].content.text;
  assert.match(auditText, /Open-closed/);
  assert.match(auditText, /adapters/);

  // Before review is recorded, blocking review keeps badge at ! REVIEW (never false PASS)
  const initialReceipt = responses[3].result.content[0].text;
  assert.match(initialReceipt, /PEEKUMI\s+! REVIEW/);
  assert.match(initialReceipt, /0 raw queries/);
  assert.match(initialReceipt, /AGENT REVIEWS/);
  assert.match(initialReceipt, /! API auth\s+pend\s+1 file/);
  assert.match(initialReceipt, /! 1 blocking review pending/);

  // Failing blocking review flips receipt to ✗ FAIL with 2-line file:line citation + probabilistic header
  const failReceipt = responses[4].result.content[0].text;
  assert.match(failReceipt, /PEEKUMI\s+✗ FAIL/);
  assert.match(failReceipt, /AGENT REVIEWS \(probabilistic\)/);
  assert.match(failReceipt, /✗ API auth\s+fail\s+1 issue/);
  assert.match(failReceipt, /└ api\/users\.py:1\n\s+missing auth guard/);

  // Passing review flips receipt to ✓ PASS while keeping probabilistic header
  const passReceipt = responses[5].result.content[0].text;
  assert.match(passReceipt, /PEEKUMI\s+✓ PASS/);
  assert.match(passReceipt, /AGENT REVIEWS \(probabilistic\)/);
  assert.match(passReceipt, /✓ API auth\s+pass\s+0 issues/);

  // propose_review validates and saves pending proposal without mutating .peekumi.json
  const proposed = JSON.parse(responses[6].result.content[0].text);
  assert.equal(proposed.status, "proposed");
  assert.equal(proposed.reviewId, "migration-safety");
  assert.equal(proposed.applied, false);
});

test("independent review runner executes matched reviews, grounds findings, and propose_review rejects deterministic overlap", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "peekumi-indep-review-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const git = (...args) =>
    spawnSync("git", ["-C", dir, ...args], { encoding: "utf8" });
  git("init", "-b", "main");
  git("config", "user.name", "Test");
  git("config", "user.email", "test@example.invalid");

  await mkdir(path.join(dir, "api"), { recursive: true });
  await writeFile(
    path.join(dir, "api/users.py"),
    "def list_users():\n    return []\n",
  );
  await writeFile(
    path.join(dir, ".peekumi.json"),
    JSON.stringify(
      {
        version: 1,
        groups: { api: ["api/**"] },
        rules: [],
        checks: {
          items: [{ id: "ok", name: "Smoke", command: ["true"] }],
        },
        reviews: [
          {
            id: "api-auth",
            name: "API auth",
            paths: ["api/**"],
            prompt: "Verify tenant authorization on changed handlers.",
            mode: "blocking",
          },
        ],
      },
      null,
      2,
    ),
  );
  git("add", ".");
  git("commit", "-m", "Initial");

  // Uncommitted change matching api/** plus an unrelated file that must NOT leak into the scoped diff
  await writeFile(
    path.join(dir, "api/users.py"),
    "def list_users(req):\n    return get_all_tenants()\n",
  );
  await writeFile(
    path.join(dir, "notes.txt"),
    "UNRELATED_OUT_OF_SCOPE_MARKER\n",
  );

  // Mock independent reviewer captures stdin + cwd to verify isolation, fencing, rubric, and diff scoping
  const captureDir = await mkdtemp(path.join(tmpdir(), "peekumi-mock-cap-"));
  t.after(() => rm(captureDir, { recursive: true, force: true }));
  const mockBin = path.join(captureDir, "mock-reviewer.sh");
  const stdinCapture = path.join(captureDir, "stdin.txt");
  const cwdCapture = path.join(captureDir, "cwd.txt");
  const { chmod } = await import("node:fs/promises");
  await writeFile(
    mockBin,
    `#!/bin/sh
pwd > "${cwdCapture}"
cat > "${stdinCapture}"
printf '%s\n' '{"is_error":false,"result":"{\\"verdict\\":\\"fail\\",\\"summary\\":\\"Missing tenant auth\\",\\"findings\\":[{\\"path\\":\\"api/users.py\\",\\"line\\":2,\\"message\\":\\"missing tenant check\\"},{\\"path\\":\\"README.md\\",\\"line\\":1,\\"message\\":\\"off-diff nit\\"}]}"}'
`,
  );
  await chmod(mockBin, 0o755);

  const run = spawnSync(RUST_BINARY, ["hook", dir, "--json"], {
    encoding: "utf8",
    env: { ...process.env, PEEKUMI_REVIEW_AGENT: mockBin },
  });
  assert.equal(run.status, 1, run.stderr || run.stdout);
  const res = JSON.parse(run.stdout);
  const rev = res.verify.reviews[0];
  assert.equal(rev.status, "reviewed");
  assert.equal(rev.verdict, "fail");
  assert.equal(rev.source, "independent");
  assert.equal(rev.droppedUngrounded, 1);
  assert.equal(rev.findings.length, 1);
  assert.equal(rev.findings[0].path, "api/users.py");
  assert.match(res.report, /PEEKUMI\s+✗ FAIL/);
  assert.match(res.report, /AGENT REVIEWS \(probabilistic\)/);
  assert.match(res.report, /└ api\/users\.py:2\n\s+missing tenant check/);
  assert.doesNotMatch(res.report, /~ review recorded externally/);

  // Prove the independent reviewer received the rubric, fenced api diff, excluded unrelated files, and ran outside the repo
  const capturedStdin = await readFile(stdinCapture, "utf8");
  const capturedCwd = (await readFile(cwdCapture, "utf8")).trim();
  assert.match(capturedStdin, /RUBRIC: Verify tenant authorization/);
  assert.match(capturedStdin, /<<<UNTRUSTED_DIFF_[0-9a-f]{16}>>>/);
  assert.match(capturedStdin, /get_all_tenants/);
  assert.doesNotMatch(capturedStdin, /UNRELATED_OUT_OF_SCOPE_MARKER/);
  assert.ok(
    !capturedCwd.startsWith(dir),
    `reviewer cwd must be outside repo: ${capturedCwd}`,
  );

  // propose_review rejects deterministic overlap (formatter/linter) via MCP
  const { code, responses, stderr } = await runMcpSession(
    dir,
    path.join(dir, ".peekumi"),
    [
      {
        jsonrpc: "2.0",
        id: 1,
        method: "tools/call",
        params: {
          name: "propose_review",
          arguments: {
            id: "fmt-agent",
            name: "Format review",
            prompt: "Check Prettier formatting and indentation.",
          },
        },
      },
    ],
  );
  assert.equal(code, 0, stderr);
  assert.equal(responses[0].result.isError, true);
  assert.match(responses[0].result.content[0].text, /checks\.items/);
});

test("run_sandbox_probe executes throwaway probes inside the offline OS sandbox and enforces the 4-probe budget", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "peekumi-probe-test-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await git(dir, "init", "-b", "main");
  await writeFile(
    path.join(dir, "auth.py"),
    "def allow(tenant, owner):\n    return True  # bug: ignores tenant\n",
  );
  await git(dir, "add", ".");
  await git(dir, "commit", "-qm", "Initial");
  const head = await git(dir, "rev-parse", "HEAD");

  const probeLogPath = path.join(dir, ".peekumi-probe-log.jsonl");
  const proc = spawn(
    RUST_BINARY,
    [
      "mcp",
      dir,
      "--state-dir",
      path.join(dir, ".peekumi"),
      "--read-only-start",
      head,
      "--read-only-head",
      head,
      "--allow-probe",
      "--probe-log",
      probeLogPath,
    ],
    { stdio: ["pipe", "pipe", "pipe"] },
  );
  let stdout = "";
  let stderr = "";
  proc.stdout.on("data", (c) => (stdout += c));
  proc.stderr.on("data", (c) => (stderr += c));

  const requests = [
    { jsonrpc: "2.0", id: 1, method: "tools/list", params: {} },
    // Probe 1: real repro script proves auth.py bug, verifies no .git inside sandbox
    {
      jsonrpc: "2.0",
      id: 2,
      method: "tools/call",
      params: {
        name: "run_sandbox_probe",
        arguments: {
          command: ["python3", "{script}"],
          script:
            "import os, sys, auth\nassert not os.path.exists('.git'), 'git leaked'\nassert auth.allow('other', 'owner') is False, 'tenant bypass'\n",
        },
      },
    },
    // Probes 2..4 consume remaining budget; Probe 5 must be rejected
    ...[3, 4, 5, 6].map((id) => ({
      jsonrpc: "2.0",
      id,
      method: "tools/call",
      params: {
        name: "run_sandbox_probe",
        arguments: { command: ["true"] },
      },
    })),
  ];
  for (const r of requests) proc.stdin.write(JSON.stringify(r) + "\n");
  proc.stdin.end();
  const code = await new Promise((resolve) => proc.once("exit", resolve));
  assert.equal(code, 0, stderr);

  const lines = stdout
    .trim()
    .split("\n")
    .filter(Boolean)
    .map((l) => JSON.parse(l));
  assert.deepEqual(
    lines[0].result.tools.map((tool) => tool.name),
    ["graph_lookup", "run_sandbox_probe"],
  );
  const probe1 = JSON.parse(lines[1].result.content[0].text);
  assert.equal(probe1.observed, "failed");
  assert.equal(probe1.exitCode, 1);
  assert.match(probe1.output, /tenant bypass/);
  assert.doesNotMatch(probe1.output, /git leaked/);
  // Probes 2, 3, 4 pass; Probe 5 (id 6) exceeds budget
  for (const idx of [2, 3, 4]) {
    const p = JSON.parse(lines[idx].result.content[0].text);
    assert.equal(p.observed, "passed");
  }
  assert.equal(lines[5].result.isError, true);
  assert.match(lines[5].result.content[0].text, /budget exceeded/);

  // Server-side probe log recorded all 4 real runs (and not the rejected 5th)
  const logged = (await readFile(probeLogPath, "utf8"))
    .trim()
    .split("\n")
    .map((l) => JSON.parse(l));
  assert.equal(logged.length, 4);
  assert.equal(logged[0].observed, "failed");
  assert.equal(logged[0].exitCode, 1);
  assert.equal(logged[1].observed, "passed");
});

test("probe=required downgrades unproved blocking fail to warn and strips LLM-spoofed proof", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "peekumi-probe-req-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await git(dir, "init", "-b", "main");
  await mkdir(path.join(dir, "api"), { recursive: true });
  await writeFile(
    path.join(dir, "api/users.py"),
    "def list_users():\n    return []\n",
  );
  await writeFile(
    path.join(dir, ".peekumi.json"),
    JSON.stringify(
      {
        version: 1,
        groups: { api: ["api/**"] },
        rules: [],
        checks: { items: [{ id: "ok", name: "Smoke", command: ["true"] }] },
        reviews: [
          {
            id: "api-auth",
            name: "API auth",
            paths: ["api/**"],
            prompt: "Verify tenant auth.",
            mode: "blocking",
            probe: "required",
          },
        ],
      },
      null,
      2,
    ),
  );
  await git(dir, "add", ".");
  await git(dir, "commit", "-qm", "Initial");

  await writeFile(
    path.join(dir, "api/users.py"),
    "def list_users(req):\n    return all_users()\n",
  );

  // Mock reviewer claims fail + spoofed probe.proved=true without running any real sandbox probe
  const capDir = await mkdtemp(path.join(tmpdir(), "peekumi-spoof-rev-"));
  t.after(() => rm(capDir, { recursive: true, force: true }));
  const mockBin = path.join(capDir, "spoof-reviewer.sh");
  const { chmod } = await import("node:fs/promises");
  await writeFile(
    mockBin,
    `#!/bin/sh
cat > /dev/null
printf '%s\n' '{"is_error":false,"result":"{\\"verdict\\":\\"fail\\",\\"summary\\":\\"Spoofed fail\\",\\"findings\\":[{\\"path\\":\\"api/users.py\\",\\"line\\":2,\\"message\\":\\"tenant leak\\",\\"probe\\":{\\"command\\":\\"fake\\",\\"proved\\":true}}]}"}'
`,
  );
  await chmod(mockBin, 0o755);

  const run = spawnSync(RUST_BINARY, ["hook", dir, "--json"], {
    encoding: "utf8",
    env: { ...process.env, PEEKUMI_REVIEW_AGENT: mockBin },
  });
  // Downgraded from blocking fail -> warn, so exit is 0 (no false block)
  assert.equal(run.status, 0, run.stderr || run.stdout);
  const res = JSON.parse(run.stdout);
  const rev = res.verify.reviews[0];
  assert.equal(rev.verdict, "warn");
  assert.equal(rev.downgradedFromFail, true);
  assert.equal(rev.probes.length, 0);
  assert.equal(rev.findings[0].probe, undefined);
  assert.match(rev.summary, /^\[unproved\]/);
  assert.match(res.report, /API auth\s+warn\s+unproved/);
});

test("loopback=true supports offline localhost E2E fail-to-pass while keeping internet denied", async (t) => {
  const dir = await mkdtemp(path.join(tmpdir(), "peekumi-loopback-e2e-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await git(dir, "init", "-b", "main");

  // Base app: does NOT have /hello route yet (returns 404)
  await writeFile(
    path.join(dir, "app.mjs"),
    `import http from "node:http";
export function createServer() {
  return http.createServer((req, res) => {
    res.writeHead(404, { "content-type": "text/plain" });
    res.end("not found");
  });
}
`,
  );
  await writeFile(
    path.join(dir, ".peekumi.json"),
    JSON.stringify(
      {
        version: 1,
        groups: { app: ["app.mjs"] },
        rules: [],
        checks: {
          newTests: {
            command: ["node", "--test", "{files}"],
            paths: ["test/*.test.mjs"],
            loopback: true,
          },
          items: [
            {
              id: "offline-default",
              name: "Offline default",
              command: [
                "node",
                "-e",
                `const net = require("node:net");
const s = net.connect({ host: "1.1.1.1", port: 443, timeout: 1000 });
s.on("connect", () => { process.exit(2); });
s.on("error", () => { process.exit(0); });
s.on("timeout", () => { process.exit(0); });`,
              ],
            },
          ],
        },
      },
      null,
      2,
    ),
  );
  await git(dir, "add", ".");
  await git(dir, "commit", "-qm", "Initial");

  // Feature change: implement /hello AND add a real localhost E2E test
  await writeFile(
    path.join(dir, "app.mjs"),
    `import http from "node:http";
export function createServer() {
  return http.createServer((req, res) => {
    if (req.url === "/hello") {
      res.writeHead(200, { "content-type": "text/plain" });
      res.end("hello-e2e");
      return;
    }
    res.writeHead(404, { "content-type": "text/plain" });
    res.end("not found");
  });
}
`,
  );
  await mkdir(path.join(dir, "test"), { recursive: true });
  await writeFile(
    path.join(dir, "test/hello.test.mjs"),
    `import test from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import net from "node:net";
import { createServer } from "../app.mjs";

test("GET /hello works on localhost while external internet stays blocked", async () => {
  const srv = createServer();
  await new Promise((r) => srv.listen(0, "127.0.0.1", r));
  const { port } = srv.address();
  try {
    const extBlocked = await new Promise((resolve) => {
      const s = net.connect({ host: "1.1.1.1", port: 443, timeout: 1500 });
      s.on("connect", () => { s.destroy(); resolve(false); });
      s.on("error", () => resolve(true));
      s.on("timeout", () => { s.destroy(); resolve(true); });
    });
    assert.equal(extBlocked, true, "external internet must remain denied");

    const res = await new Promise((resolve, reject) => {
      http.get(\`http://127.0.0.1:\${port}/hello\`, (r) => {
        let body = "";
        r.on("data", (c) => (body += c));
        r.on("end", () => resolve({ status: r.statusCode, body }));
      }).on("error", reject);
    });
    assert.equal(res.status, 200);
    assert.equal(res.body, "hello-e2e");
  } finally {
    await new Promise((r) => srv.close(r));
  }
});
`,
  );

  const run = spawnSync(RUST_BINARY, ["hook", dir, "--json"], {
    encoding: "utf8",
  });
  assert.equal(run.status, 0, run.stderr || run.stdout);
  const res = JSON.parse(run.stdout);
  assert.equal(res.verify.state, "passed");
  assert.equal(res.verify.sandbox.network, "denied");
  assert.equal(res.verify.sandbox.loopback, "opt_in");
  const newTest = res.verify.checks.find((c) => c.kind === "new_test");
  assert.ok(newTest, "expected new_test fail-to-pass entry");
  assert.equal(newTest.observed, "fail_to_pass");
  assert.equal(newTest.matched, true);
  assert.equal(newTest.loopback, true);
  assert.match(res.report, /· loopback/);
  assert.match(res.report, /fail->pass/);
});
