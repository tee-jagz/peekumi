//! Standalone agent verification harness: headless CLI subcommands and stdio MCP server.
//!
//! Lets external coding agents (Claude Code, Antigravity, Codex, Cursor) run Peekumi's
//! OS-sandboxed verification, static dependency rule checks, CRAP scores, read-only code-graph
//! lookups, and rule/check proposals directly — without starting the Peekumi PWA server and
//! without requiring a commit first.
//!
//! Security boundary:
//! - Verification and rule checks read `.peekumi.json` strictly from a trusted committed base
//!   revision (`start` or an allowlisted `configRef`), never from uncommitted working-tree edits.
//! - Uncommitted changes are snapshotted into Peekumi's private `state/worktree-objects` store;
//!   the inspected checkout, index, and `.git` objects are never modified.
//! - `propose_rule` and `propose_check` validate and trial proposals against the real code graph
//!   and persist them as pending owner proposals under `state/proposals/`; they never modify
//!   `.peekumi.json`.

use crate::{engine::Repository, rules, verify};
use anyhow::{Context, Result, bail, ensure};
use clap::{Parser, Subcommand};
use serde_json::{Value, json};
use std::{
    io::{BufRead, Write},
    path::{Path, PathBuf},
};

/// Default parser root: directory containing the current binary's repository checkout, or `.`.
fn default_parser_root() -> PathBuf {
    if let Ok(root) = std::env::var("PEEKUMI_PARSER_ROOT")
        && !root.is_empty()
    {
        return PathBuf::from(root);
    }
    if let Ok(exe) = std::env::current_exe() {
        // Installed bundle: <prefix>/libexec/peekumi -> <prefix>
        if let Some(prefix) = exe.parent().and_then(Path::parent)
            && prefix.join("backend/adapters/typescript_ast.mjs").is_file()
        {
            return prefix.to_path_buf();
        }
        // Cargo target/release/peekumi -> repo root
        if let Some(root) = exe.parent().and_then(Path::parent).and_then(Path::parent)
            && root.join("backend/adapters/typescript_ast.mjs").is_file()
        {
            return root.to_path_buf();
        }
    }
    PathBuf::from(".")
}

fn default_node() -> String {
    if let Ok(n) = std::env::var("PEEKUMI_NODE")
        && !n.is_empty()
    {
        return n;
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let bundled = dir.join("node");
        if bundled.is_file() {
            return bundled.to_string_lossy().into_owned();
        }
    }
    "node".to_string()
}

fn default_python() -> String {
    std::env::var("PEEKUMI_PYTHON")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "python3".to_string())
}

fn resolve_state_dir(repo: &Path, state_dir: &Path) -> PathBuf {
    if state_dir.is_relative() {
        repo.join(state_dir)
    } else {
        state_dir.to_path_buf()
    }
}

/// Shared headless harness context bound to one repository and state directory.
#[derive(Clone, Debug)]
pub struct Harness {
    pub repo: PathBuf,
    pub state: PathBuf,
    pub parser_root: PathBuf,
    pub python: String,
    pub node: String,
}

impl Harness {
    /// Opens a harness for `directory`, canonicalizing the repository path and resolving state.
    pub fn open(directory: &Path, state_dir: &Path) -> Result<Self> {
        let repo = directory
            .canonicalize()
            .context("Cannot open repository directory")?;
        let state = resolve_state_dir(&repo, state_dir);
        std::fs::create_dir_all(&state)?;
        Ok(Self {
            repo,
            state,
            parser_root: default_parser_root(),
            python: default_python(),
            node: default_node(),
        })
    }

    fn open_repository(&self) -> Result<Repository> {
        Repository::new(
            self.repo.clone(),
            &self.state,
            self.parser_root.clone(),
            self.python.clone(),
            self.node.clone(),
        )
    }

    fn resolve_revs(
        &self,
        start: Option<&str>,
        head: Option<&str>,
        working_tree: bool,
    ) -> Result<verify::ResolvedTarget> {
        verify::resolve_target(&self.repo, &self.state, start, head, working_tree)
    }

    /// Runs OS-sandboxed verification checks against committed or uncommitted working-tree changes.
    pub fn verify_changes(&self, args: &Value) -> Result<Value> {
        let start = args["start"].as_str().filter(|s| !s.is_empty());
        let head = args["head"].as_str().filter(|s| !s.is_empty());
        let working_tree = args["working_tree"]
            .as_bool()
            .or_else(|| args["workingTree"].as_bool())
            .unwrap_or_else(|| head.is_none() || head == Some("working-tree"));
        let prepare = args["prepare"].as_bool().unwrap_or(false);
        let config_ref = args["config_ref"]
            .as_str()
            .or_else(|| args["configRef"].as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);

        let req = verify::Request {
            repo: self.repo.clone(),
            state: self.state.clone(),
            start: start.unwrap_or("").to_string(),
            head: head.unwrap_or("").to_string(),
            working_tree,
            prepare,
            trigger: "harness".into(),
            run_id: None,
            config_ref,
            trial_head_checks: false,
            acceptance: None,
        };
        let mut record = verify::run_sync(&req)?;
        record["report"] = json!(format_verify_report(&record));
        Ok(record)
    }

    /// Evaluates static dependency rules on `start..head` (supporting private working-tree snapshots).
    pub fn check_rules(&self, args: &Value) -> Result<Value> {
        let start = args["start"].as_str().filter(|s| !s.is_empty());
        let head = args["head"].as_str().filter(|s| !s.is_empty());
        let working_tree = args["working_tree"]
            .as_bool()
            .or_else(|| args["workingTree"].as_bool())
            .unwrap_or_else(|| head.is_none() || head == Some("working-tree"));
        let target = self.resolve_revs(start, head, working_tree)?;
        let mut repo = self.open_repository()?;
        let mut result = repo.rule_check(&target.start, &target.head)?;
        result["start"] = json!(target.start);
        result["head"] = json!(target.head);
        result["headIsWorktree"] = json!(target.head_is_worktree);
        if target.head_is_worktree {
            result["workingTreePaths"] = json!(target.working_tree_paths);
        }
        result["report"] = json!(format_rules_report(&result));
        Ok(result)
    }

    /// Validates and trials a proposed dependency rule against the static graph without modifying
    /// `.peekumi.json`. Persists the validated proposal under `state/proposals/` for owner review.
    pub fn propose_rule(&self, args: &Value) -> Result<Value> {
        let head = args["head"].as_str().filter(|s| !s.is_empty());
        let working_tree = args["working_tree"]
            .as_bool()
            .or_else(|| args["workingTree"].as_bool())
            .unwrap_or_else(|| head.is_none() || head == Some("working-tree"));
        let target = self.resolve_revs(None, head, working_tree)?;
        let proposal = json!({
            "groups": args["groups"],
            "rule": args["rule"],
        });
        let mut repo = self.open_repository()?;
        let trial = repo.rule_trial(&target.head, &proposal)?;
        let reason = args["reason"]
            .as_str()
            .or_else(|| args["rule"]["message"].as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let saved = self.save_proposal(
            "rule",
            json!({
                "id": trial["id"],
                "head": target.head,
                "headIsWorktree": target.head_is_worktree,
                "reason": reason,
                "groups": trial["groups"],
                "rule": trial["rule"],
                "scope": trial["scope"],
                "checked": trial["checked"],
                "broke": trial["broke"],
                "unresolved": trial["unresolved"],
                "warnings": trial["warnings"],
                "examples": trial["examples"],
            }),
        )?;
        Ok(json!({
            "status": "proposed",
            "applied": false,
            "ownerConfirmationRequired": true,
            "proposalId": saved["proposalId"],
            "ruleId": trial["id"],
            "checked": trial["checked"],
            "broke": trial["broke"],
            "unresolved": trial["unresolved"],
            "warnings": trial["warnings"],
            "examples": trial["examples"],
            "snippet": {
                "groups": trial["groups"],
                "rule": trial["rule"],
            },
            "report": format!(
                "Proposed dependency rule \"{}\" (not applied — owner must confirm): checked {} relationships, {} breaks, {} unresolved.",
                trial["id"].as_str().unwrap_or(""),
                trial["checked"].as_u64().unwrap_or(0),
                trial["broke"].as_u64().unwrap_or(0),
                trial["unresolved"].as_u64().unwrap_or(0),
            ),
        }))
    }

    /// Validates a proposed verification check against Peekumi's strict check schema and persists
    /// it as a pending owner proposal under `state/proposals/` without modifying `.peekumi.json`.
    pub fn propose_check(&self, args: &Value) -> Result<Value> {
        let id = args["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("Check proposal needs a non-empty id")?;
        let name = args["name"].as_str().unwrap_or(id).trim();
        let mut item = json!({
            "id": id,
            "name": if name.is_empty() { id } else { name },
            "command": args["command"],
        });
        if !args["paths"].is_null() {
            item["paths"] = args["paths"].clone();
        }
        let timeout = args["timeout_seconds"]
            .as_u64()
            .or_else(|| args["timeoutSeconds"].as_u64());
        if let Some(secs) = timeout {
            item["timeoutSeconds"] = json!(secs);
        }
        if let Some(expect) = args["expect"].as_str() {
            item["expect"] = json!(expect);
        }
        if let Some(cwd) = args["cwd"].as_str() {
            item["cwd"] = json!(cwd);
        }
        if let Some(coverage) = args["coverage"].as_str() {
            item["coverage"] = json!(coverage);
        }
        if !args["artifacts"].is_null() {
            item["artifacts"] = args["artifacts"].clone();
        }
        if !args["env"].is_null() {
            item["env"] = args["env"].clone();
        }
        // Validate strictly through the same parser the sandboxed verifier uses.
        let parsed = rules::parse_checks(&json!({ "items": [item.clone()] }))?;
        let spec = &parsed.items[0];

        // Reject duplicate check IDs already present in committed HEAD `.peekumi.json`.
        let committed_head = self.resolve_revs(None, Some("HEAD"), false)?.head;
        if let Ok(raw) = crate::process::run(
            "git",
            &[
                "--no-optional-locks",
                "-C",
                self.repo.to_str().context("Non-UTF-8 repository path")?,
                "show",
                &format!("{committed_head}:.peekumi.json"),
            ],
            None,
            vec![],
        ) && let Ok(cfg) = serde_json::from_slice::<Value>(&raw)
            && let Some(existing) = cfg["checks"]["items"].as_array()
            && existing.iter().any(|c| c["id"].as_str() == Some(&spec.id))
        {
            bail!(
                "A check with the ID \"{}\" already exists in .peekumi.json",
                spec.id
            );
        }

        let reason = args["reason"].as_str().unwrap_or("").trim().to_string();
        let saved = self.save_proposal(
            "check",
            json!({
                "id": spec.id,
                "name": spec.name,
                "reason": reason,
                "check": item,
            }),
        )?;
        Ok(json!({
            "status": "proposed",
            "applied": false,
            "ownerConfirmationRequired": true,
            "proposalId": saved["proposalId"],
            "checkId": spec.id,
            "snippet": item,
            "report": format!(
                "Proposed verification check \"{}\" ({}) — not applied; owner must add it to .peekumi.json.",
                spec.id,
                spec.command.join(" "),
            ),
        }))
    }

    /// Lists pending rule and check proposals saved under `state/proposals/`.
    pub fn list_proposals(&self) -> Result<Value> {
        let dir = self.state.join("proposals");
        if !dir.is_dir() {
            return Ok(json!({ "proposals": [] }));
        }
        let mut list = Vec::new();
        for entry in std::fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().and_then(|s| s.to_str()) != Some("json") {
                continue;
            }
            if let Ok(bytes) = std::fs::read(&path)
                && let Ok(val) = serde_json::from_slice::<Value>(&bytes)
            {
                list.push(val);
            }
        }
        list.sort_by(|a, b| {
            b["createdAt"]
                .as_u64()
                .unwrap_or(0)
                .cmp(&a["createdAt"].as_u64().unwrap_or(0))
        });
        Ok(json!({ "proposals": list }))
    }

    fn save_proposal(&self, kind: &str, mut payload: Value) -> Result<Value> {
        let dir = self.state.join("proposals");
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let now = crate::workflow::now();
        let seed = format!("{kind}:{now}:{}", payload);
        let id = format!("p{}", &crate::hash::hash(seed.as_bytes())[..12]);
        payload["proposalId"] = json!(id);
        payload["kind"] = json!(kind);
        payload["status"] = json!("pending");
        payload["createdAt"] = json!(now);
        let path = dir.join(format!("{id}.json"));
        let bytes = serde_json::to_vec_pretty(&payload)?;
        std::fs::write(&path, bytes)?;
        Ok(payload)
    }

    /// Computes before/after CRAP scores from recorded sandboxed coverage.
    pub fn crap_scores(&self, args: &Value) -> Result<Value> {
        let start = args["start"].as_str().filter(|s| !s.is_empty());
        let head = args["head"].as_str().filter(|s| !s.is_empty());
        let working_tree = args["working_tree"]
            .as_bool()
            .or_else(|| args["workingTree"].as_bool())
            .unwrap_or_else(|| head.is_none() || head == Some("working-tree"));
        let target = self.resolve_revs(start, head, working_tree)?;
        let mut repo = self.open_repository()?;
        let mut result = repo.crap(&target.start, &target.head)?;
        result["headIsWorktree"] = json!(target.head_is_worktree);
        Ok(result)
    }

    /// Performs a read-only static code-graph query (`overview`, `relationships`, `search`,
    /// `cycles`, `compare`). Never executes repository code or writes files.
    pub fn graph_lookup(&self, args: &Value) -> Result<Value> {
        let action = args["action"].as_str().unwrap_or("overview");
        let start = args["start"].as_str().filter(|s| !s.is_empty());
        let head = args["head"].as_str().filter(|s| !s.is_empty());
        let working_tree = args["working_tree"]
            .as_bool()
            .or_else(|| args["workingTree"].as_bool())
            .unwrap_or_else(|| head.is_none() || head == Some("working-tree"));
        let target = self.resolve_revs(start, head, working_tree)?;
        let mut repo = self.open_repository()?;
        match action {
            "overview" | "compare" => {
                repo.compare(&target.start, &target.head, action == "overview")
            }
            "relationships" => {
                let path = args["path"].as_str().unwrap_or("");
                repo.relationships(&target.start, &target.head, path, true)
            }
            "search" => {
                let query = args["query"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("search requires a non-empty query")?;
                let prefix = args["path"].as_str().unwrap_or("");
                repo.search(&target.head, query, prefix)
            }
            "cycles" => repo.cycles(&target.head),
            other => bail!(
                "Unknown graph_lookup action \"{other}\"; expected overview, compare, relationships, search, or cycles"
            ),
        }
    }

    /// Lists recent verification receipts persisted in Peekumi's state directory.
    pub fn verification_history(&self, args: &Value) -> Result<Value> {
        let limit = args["limit"].as_u64().unwrap_or(10).clamp(1, 50) as usize;
        let head = args["head"].as_str().filter(|s| !s.is_empty());
        let start = args["start"].as_str().filter(|s| !s.is_empty());
        let mut runs = verify::list_runs_filtered(&self.state, start, head, None)?;
        runs.truncate(limit);
        Ok(json!({ "runs": runs }))
    }

    /// Combined verification + static dependency rules gate designed for agent `Stop` hooks.
    /// Exit codes: `0` = passed, `1` = failed (checks failed or added rule breaks), `2` = blocked.
    pub fn hook_gate(&self, args: &Value) -> Result<Value> {
        let verify_rec = self.verify_changes(args)?;
        let rules_rec = self.check_rules(args)?;
        let verify_state = verify_rec["state"].as_str().unwrap_or("blocked");
        let added_breaks = rules_rec["added"].as_array().map_or(0, Vec::len);
        let rules_failed = added_breaks > 0;
        let (state, exit_code) = if verify_state == "failed" || rules_failed {
            ("failed", 1)
        } else if verify_state == "blocked" {
            ("blocked", 2)
        } else {
            ("passed", 0)
        };
        let summary = format!(
            "verify: {} | rules: {}",
            verify_rec["summary"].as_str().unwrap_or(verify_state),
            if added_breaks > 0 {
                format!("{added_breaks} added rule break(s)")
            } else {
                rules_rec["summary"]
                    .as_str()
                    .unwrap_or(rules_rec["state"].as_str().unwrap_or("checked"))
                    .to_string()
            }
        );
        let report = format!(
            "{}\n{}",
            verify_rec["report"].as_str().unwrap_or(""),
            rules_rec["report"].as_str().unwrap_or(""),
        );
        Ok(json!({
            "state": state,
            "exitCode": exit_code,
            "summary": summary,
            "report": report,
            "verify": verify_rec,
            "rules": rules_rec,
        }))
    }
}

/// Concise, plain-English verification receipt suitable for agent replies and terminal output.
pub fn format_verify_report(record: &Value) -> String {
    let state = record["state"].as_str().unwrap_or("blocked");
    let summary = record["summary"].as_str().unwrap_or("");
    let start = record["start"].as_str().unwrap_or("");
    let start_short = &start[..7.min(start.len())];
    let head_label = if record["headIsWorktree"] == true {
        "working-tree".to_string()
    } else {
        let h = record["head"].as_str().unwrap_or("");
        h[..7.min(h.len())].to_string()
    };
    let cfg = record["configCommit"].as_str().unwrap_or("");
    let cfg_short = &cfg[..7.min(cfg.len())];
    let mut lines = vec![format!(
        "Peekumi verify: {state} — {summary} ({start_short} → {head_label}, checks from {cfg_short})"
    )];
    if let Some(reason) = record["reason"].as_str() {
        lines.push(format!("Reason: {reason}"));
    }
    if record["configChanged"] == true {
        lines.push(
            "Note: .peekumi.json changed in these edits; checks ran from the trusted base commit."
                .to_string(),
        );
    }
    if let Some(checks) = record["checks"].as_array() {
        for c in checks {
            let obs = c["observed"].as_str().unwrap_or("unknown");
            let name = c["name"]
                .as_str()
                .unwrap_or(c["id"].as_str().unwrap_or("check"));
            let ms = c["durationMs"].as_u64().unwrap_or(0);
            lines.push(format!("  - {name}: {obs} ({ms}ms)"));
        }
    }
    if let Some(inline) = record["inlineTestFiles"].as_array()
        && !inline.is_empty()
    {
        lines.push(format!(
            "Blind spot: inline Rust tests edited in {} file(s) (not isolated by standalone fail-to-pass).",
            inline.len()
        ));
    }
    lines.join("\n")
}

/// Concise, plain-English static dependency rule summary.
pub fn format_rules_report(result: &Value) -> String {
    let state = result["state"].as_str().unwrap_or("not_checked");
    let added = result["added"].as_array().map_or(0, Vec::len);
    let unresolved = result["limits"]["unresolved"]
        .as_u64()
        .or_else(|| result["unresolved"].as_u64())
        .unwrap_or(0);
    let mut lines = vec![format!(
        "Peekumi rules: {state} — {added} added break(s), {unresolved} unresolved link(s)"
    )];
    if let Some(breaks) = result["added"].as_array() {
        for b in breaks.iter().take(10) {
            lines.push(format!(
                "  - [{}] {} → {} ({})",
                b["rule"].as_str().unwrap_or("rule"),
                b["source"]["path"].as_str().unwrap_or(""),
                b["target"]["path"].as_str().unwrap_or(""),
                b["kind"].as_str().unwrap_or(""),
            ));
        }
    }
    lines.join("\n")
}

/// MCP tool definitions exposed by `peekumi mcp`.
pub fn mcp_tools() -> Value {
    json!([
        {
            "name": "verify_changes",
            "description": "Run Peekumi's OS-sandboxed verification checks against uncommitted working-tree edits (default) or an explicit commit pair. Checks always come from the trusted committed start commit (or an allowlisted config_ref), never from uncommitted edits. Returns a persisted receipt with check statuses, blind spots, and plain-English report.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start": {"type": "string", "description": "Trusted base commit whose .peekumi.json defines checks (defaults to HEAD when verifying uncommitted edits, else HEAD~1)."},
                    "head": {"type": "string", "description": "Target commit to check, or omit / 'working-tree' to snapshot uncommitted edits privately."},
                    "working_tree": {"type": "boolean", "description": "When true (default if head is omitted), snapshots uncommitted changes into Peekumi's private object store without modifying git or the checkout."},
                    "prepare": {"type": "boolean", "description": "Run optional sandboxed prepare step (with network) before checks. Defaults to false."},
                    "config_ref": {"type": "string", "description": "Optional allowlisted trusted ref (e.g. main) to read checks from when start has none."}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "check_rules",
            "description": "Check Peekumi static dependency rules on uncommitted edits (default) or start..head. Rules are always loaded from committed start. Reports added rule breaks, unresolved relationships in scope, and whether .peekumi.json changed.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start": {"type": "string"},
                    "head": {"type": "string"},
                    "working_tree": {"type": "boolean"}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "propose_rule",
            "description": "Validate and trial a proposed dependency rule against the real static code graph without editing .peekumi.json. Rejects duplicates, covered rules, or invalid globs; saves a pending proposal for explicit owner confirmation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "groups": {"type": "object", "description": "Map of group name to array of glob patterns."},
                    "rule": {"type": "object", "description": "Dependency rule object ({id, from, to|only|layers, kinds?, message?})."},
                    "reason": {"type": "string", "description": "Why this rule should be added."},
                    "head": {"type": "string"},
                    "working_tree": {"type": "boolean"}
                },
                "required": ["groups", "rule"],
                "additionalProperties": false
            }
        },
        {
            "name": "propose_check",
            "description": "Validate a proposed sandboxed verification check against Peekumi's strict check schema (rejects unsafe env vars, path traversal, or duplicate IDs) without editing .peekumi.json. Saves a pending proposal for explicit owner confirmation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "name": {"type": "string"},
                    "command": {"type": "array", "items": {"type": "string"}, "minItems": 1},
                    "paths": {"type": "array", "items": {"type": "string"}},
                    "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 1800},
                    "expect": {"type": "string", "enum": ["pass", "fail"]},
                    "cwd": {"type": "string"},
                    "coverage": {"type": "string"},
                    "artifacts": {"type": "array", "items": {"type": "string"}},
                    "env": {"type": "object"},
                    "reason": {"type": "string"}
                },
                "required": ["id", "command"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_proposals",
            "description": "List pending rule and check proposals awaiting owner confirmation.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "crap_scores",
            "description": "Compute before/after CRAP scores from sandboxed LCOV coverage recorded for the compared commits (Python only; explicitly lists excluded non-Python files).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start": {"type": "string"},
                    "head": {"type": "string"},
                    "working_tree": {"type": "boolean"}
                },
                "additionalProperties": false
            }
        },
        {
            "name": "graph_lookup",
            "description": "Read-only static code graph inspection (overview, compare, relationships, search, cycles). Never executes repository code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["overview", "compare", "relationships", "search", "cycles"]},
                    "path": {"type": "string"},
                    "query": {"type": "string"},
                    "start": {"type": "string"},
                    "head": {"type": "string"},
                    "working_tree": {"type": "boolean"}
                },
                "required": ["action"],
                "additionalProperties": false
            }
        },
        {
            "name": "verification_history",
            "description": "List recent persisted Peekumi verification receipts from the state directory.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "limit": {"type": "integer", "minimum": 1, "maximum": 50},
                    "head": {"type": "string"},
                    "start": {"type": "string"}
                },
                "additionalProperties": false
            }
        }
    ])
}

/// Handles one MCP JSON-RPC 2.0 request object against `harness`.
/// Returns `None` for JSON-RPC notifications (messages without an `id`).
pub fn handle_mcp_request(harness: &Harness, request: &Value) -> Option<Value> {
    let id = request.get("id")?.clone();
    let method = request["method"].as_str().unwrap_or("");
    let result: Result<Value> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {} },
            "serverInfo": {
                "name": "peekumi-harness",
                "version": env!("CARGO_PKG_VERSION"),
            },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => Ok(json!({ "tools": mcp_tools() })),
        "tools/call" => {
            let name = request["params"]["name"].as_str().unwrap_or("");
            let args = &request["params"]["arguments"];
            let empty = json!({});
            let args = if args.is_object() { args } else { &empty };
            let outcome = match name {
                "verify_changes" => harness.verify_changes(args),
                "check_rules" => harness.check_rules(args),
                "propose_rule" => harness.propose_rule(args),
                "propose_check" => harness.propose_check(args),
                "list_proposals" => harness.list_proposals(),
                "crap_scores" => harness.crap_scores(args),
                "graph_lookup" => harness.graph_lookup(args),
                "verification_history" => harness.verification_history(args),
                _ => Err(anyhow::anyhow!("Unknown tool \"{name}\"")),
            };
            Ok(match outcome {
                Ok(value) => json!({
                    "content": [{
                        "type": "text",
                        "text": serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string()),
                    }],
                }),
                Err(e) => json!({
                    "isError": true,
                    "content": [{ "type": "text", "text": e.to_string() }],
                }),
            })
        }
        _ => Err(anyhow::anyhow!("Unknown MCP method \"{method}\"")),
    };
    Some(match result {
        Ok(value) => json!({ "jsonrpc": "2.0", "id": id, "result": value }),
        Err(e) => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": e.to_string() },
        }),
    })
}

/// Runs the standalone stdio MCP server loop on `reader` and `writer`.
pub fn serve_mcp<R: BufRead, W: Write>(
    harness: &Harness,
    mut reader: R,
    mut writer: W,
) -> Result<()> {
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        ensure!(trimmed.len() <= 262_144, "MCP request exceeds 256 KiB");
        let request: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") },
                });
                writeln!(writer, "{err}")?;
                writer.flush()?;
                continue;
            }
        };
        if let Some(response) = handle_mcp_request(harness, &request) {
            writeln!(writer, "{response}")?;
            writer.flush()?;
        }
    }
    Ok(())
}

// ---------- CLI subcommands ----------

#[derive(Parser, Debug)]
#[command(
    name = "peekumi mcp",
    about = "Run Peekumi's standalone verification & rules MCP server over stdio (no PWA required)"
)]
struct McpCli {
    /// Repository directory (defaults to the current working directory).
    #[arg(default_value = ".")]
    directory: PathBuf,
    /// Private state directory for verification receipts, caches, and proposals.
    #[arg(long, default_value = ".peekumi")]
    state_dir: PathBuf,
}

#[derive(Parser, Debug)]
#[command(
    name = "peekumi rules",
    about = "Check or propose static dependency rules without running the PWA"
)]
struct RulesCli {
    #[command(subcommand)]
    command: RulesCommand,
}

#[derive(Subcommand, Debug)]
enum RulesCommand {
    /// Check static dependency rules on uncommitted edits (default) or start..head.
    Check {
        #[arg(default_value = ".")]
        directory: PathBuf,
        #[arg(long)]
        start: Option<String>,
        #[arg(long)]
        head: Option<String>,
        #[arg(long)]
        working_tree: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = ".peekumi")]
        state_dir: PathBuf,
    },
    /// Trial and save a pending dependency rule proposal without editing .peekumi.json.
    Propose {
        #[arg(default_value = ".")]
        directory: PathBuf,
        /// JSON proposal containing `{ "groups": {...}, "rule": {...}, "reason"?: "..." }`.
        #[arg(long)]
        proposal: String,
        #[arg(long)]
        head: Option<String>,
        #[arg(long)]
        working_tree: bool,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = ".peekumi")]
        state_dir: PathBuf,
    },
    /// List pending rule and check proposals awaiting owner confirmation.
    Proposals {
        #[arg(default_value = ".")]
        directory: PathBuf,
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = ".peekumi")]
        state_dir: PathBuf,
    },
}

#[derive(Parser, Debug)]
#[command(
    name = "peekumi crap",
    about = "Compute before/after CRAP scores from recorded sandboxed coverage"
)]
struct CrapCli {
    #[arg(default_value = ".")]
    directory: PathBuf,
    #[arg(long)]
    start: Option<String>,
    #[arg(long)]
    head: Option<String>,
    #[arg(long)]
    working_tree: bool,
    #[arg(long)]
    json: bool,
    #[arg(long, default_value = ".peekumi")]
    state_dir: PathBuf,
}

#[derive(Parser, Debug)]
#[command(
    name = "peekumi hook",
    about = "Run sandboxed verification + static dependency rules as a single agent hook gate"
)]
struct HookCli {
    #[arg(default_value = ".")]
    directory: PathBuf,
    #[arg(long)]
    start: Option<String>,
    #[arg(long)]
    head: Option<String>,
    #[arg(long)]
    working_tree: bool,
    #[arg(long)]
    prepare: bool,
    #[arg(long)]
    config_ref: Option<String>,
    #[arg(long)]
    json: bool,
    #[arg(long, default_value = ".peekumi")]
    state_dir: PathBuf,
}

/// Entry point for `peekumi mcp [directory] [--state-dir <dir>]`.
pub fn mcp_cli(args: Vec<String>) -> ! {
    let opts = McpCli::parse_from(args);
    let code = match Harness::open(&opts.directory, &opts.state_dir).and_then(|h| {
        let stdin = std::io::stdin();
        let stdout = std::io::stdout();
        serve_mcp(&h, stdin.lock(), stdout.lock())
    }) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("peekumi mcp: {e}");
            1
        }
    };
    std::process::exit(code);
}

/// Entry point for `peekumi rules check|propose|proposals`.
pub fn rules_cli(args: Vec<String>) -> ! {
    let opts = RulesCli::parse_from(args);
    match opts.command {
        RulesCommand::Check {
            directory,
            start,
            head,
            working_tree,
            json: as_json,
            state_dir,
        } => {
            let use_wt = working_tree || head.is_none() || head.as_deref() == Some("working-tree");
            let outcome = Harness::open(&directory, &state_dir).and_then(|h| {
                h.check_rules(&json!({
                    "start": start,
                    "head": head,
                    "working_tree": use_wt,
                }))
            });
            match outcome {
                Ok(res) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        println!("{}", res["report"].as_str().unwrap_or(""));
                    }
                    let added = res["added"].as_array().map_or(0, Vec::len);
                    std::process::exit(if added > 0 { 1 } else { 0 });
                }
                Err(e) => {
                    if as_json {
                        println!("{}", json!({ "state": "error", "error": e.to_string() }));
                    } else {
                        eprintln!("peekumi rules check: {e}");
                    }
                    std::process::exit(2);
                }
            }
        }
        RulesCommand::Propose {
            directory,
            proposal,
            head,
            working_tree,
            json: as_json,
            state_dir,
        } => {
            let use_wt = working_tree || head.is_none() || head.as_deref() == Some("working-tree");
            let outcome = serde_json::from_str::<Value>(&proposal)
                .context("Invalid JSON for --proposal")
                .and_then(|mut body| {
                    if let Some(obj) = body.as_object_mut() {
                        if let Some(h) = head {
                            obj.insert("head".into(), json!(h));
                        }
                        obj.insert("working_tree".into(), json!(use_wt));
                    }
                    Harness::open(&directory, &state_dir)?.propose_rule(&body)
                });
            match outcome {
                Ok(res) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        println!("{}", res["report"].as_str().unwrap_or(""));
                    }
                    std::process::exit(0);
                }
                Err(e) => {
                    if as_json {
                        println!(
                            "{}",
                            json!({ "status": "rejected", "error": e.to_string() })
                        );
                    } else {
                        eprintln!("peekumi rules propose: {e}");
                    }
                    std::process::exit(1);
                }
            }
        }
        RulesCommand::Proposals {
            directory,
            json: as_json,
            state_dir,
        } => {
            let outcome = Harness::open(&directory, &state_dir).and_then(|h| h.list_proposals());
            match outcome {
                Ok(res) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    } else {
                        let list = res["proposals"].as_array().cloned().unwrap_or_default();
                        if list.is_empty() {
                            println!("No pending proposals.");
                        } else {
                            for p in list {
                                println!(
                                    "- [{}] {} ({})",
                                    p["kind"].as_str().unwrap_or(""),
                                    p["id"].as_str().unwrap_or(""),
                                    p["proposalId"].as_str().unwrap_or(""),
                                );
                            }
                        }
                    }
                    std::process::exit(0);
                }
                Err(e) => {
                    eprintln!("peekumi rules proposals: {e}");
                    std::process::exit(2);
                }
            }
        }
    }
}

/// Entry point for `peekumi crap [directory] [--start <rev>] [--head <rev>] [--working-tree] [--json]`.
pub fn crap_cli(args: Vec<String>) -> ! {
    let opts = CrapCli::parse_from(args);
    let use_wt =
        opts.working_tree || opts.head.is_none() || opts.head.as_deref() == Some("working-tree");
    let outcome = Harness::open(&opts.directory, &opts.state_dir).and_then(|h| {
        h.crap_scores(&json!({
            "start": opts.start,
            "head": opts.head,
            "working_tree": use_wt,
        }))
    });
    match outcome {
        Ok(res) => {
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                println!(
                    "peekumi crap: {} ({} risky)",
                    res["summary"]
                        .as_str()
                        .unwrap_or(res["state"].as_str().unwrap_or("")),
                    res["riskyCount"].as_u64().unwrap_or(0),
                );
            }
            std::process::exit(0);
        }
        Err(e) => {
            if opts.json {
                println!("{}", json!({ "state": "error", "error": e.to_string() }));
            } else {
                eprintln!("peekumi crap: {e}");
            }
            std::process::exit(2);
        }
    }
}

/// Entry point for `peekumi hook [directory] [--start <rev>] [--head <rev>] [--working-tree] [--json]`.
/// Exits 0 when verification and static rules pass, 1 on failure/rule breaks, and 2 when blocked.
pub fn hook_cli(args: Vec<String>) -> ! {
    let opts = HookCli::parse_from(args);
    let use_wt =
        opts.working_tree || opts.head.is_none() || opts.head.as_deref() == Some("working-tree");
    let outcome = Harness::open(&opts.directory, &opts.state_dir).and_then(|h| {
        h.hook_gate(&json!({
            "start": opts.start,
            "head": opts.head,
            "working_tree": use_wt,
            "prepare": opts.prepare,
            "config_ref": opts.config_ref,
        }))
    });
    match outcome {
        Ok(res) => {
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                println!("{}", res["report"].as_str().unwrap_or(""));
            }
            let code = res["exitCode"].as_i64().unwrap_or(2) as i32;
            std::process::exit(code);
        }
        Err(e) => {
            if opts.json {
                println!(
                    "{}",
                    json!({ "state": "blocked", "exitCode": 2, "error": e.to_string() })
                );
            } else {
                eprintln!("peekumi hook: blocked: {e}");
            }
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn git(dir: &Path, args: &[&str]) {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .expect("git");
        assert!(status.success(), "git {args:?} failed");
    }

    fn temp_repo(name: &str) -> (PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!(
            "peekumi-harness-{name}-{}-{}",
            std::process::id(),
            crate::workflow::now()
        ));
        let repo = base.join("repo");
        let state = base.join("state");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(
            repo.join(".peekumi.json"),
            serde_json::to_string_pretty(&json!({
                "version": 1,
                "groups": {
                    "ui": ["ui/**"],
                    "db": ["db/**"]
                },
                "rules": [{
                    "id": "ui-no-db",
                    "from": "ui",
                    "to": ["db"],
                    "kinds": ["imports"]
                }],
                "checks": {
                    "items": [{
                        "id": "ok-check",
                        "name": "OK check",
                        "command": ["python3", "-c", "import pathlib, sys; sys.exit(0 if pathlib.Path('ok.txt').exists() else 1)"]
                    }]
                }
            }))
            .unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(repo.join("ui")).unwrap();
        std::fs::create_dir_all(repo.join("db")).unwrap();
        std::fs::write(repo.join("ui/view.py"), "def render():\n    return 1\n").unwrap();
        std::fs::write(repo.join("db/store.py"), "def query():\n    return 2\n").unwrap();
        std::fs::write(repo.join("ok.txt"), "yes\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "Initial commit"]);
        (repo, state)
    }

    #[test]
    fn mcp_stdio_handles_initialize_tools_and_proposals_without_mutating_config() {
        let (repo, state) = temp_repo("mcp");
        let harness = Harness::open(&repo, &state).unwrap();
        let orig_cfg = std::fs::read_to_string(repo.join(".peekumi.json")).unwrap();

        let input = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}).to_string(),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}).to_string(),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"propose_check","arguments":{"id":"lint","command":["python3","-c","print(1)"]}}}).to_string(),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"propose_check","arguments":{"id":"ok-check","command":["true"]}}}).to_string(),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"list_proposals","arguments":{}}}).to_string(),
        ]
        .join("\n")
            + "\n";

        let mut output = Vec::new();
        serve_mcp(&harness, Cursor::new(input.as_bytes()), &mut output).unwrap();
        let responses: Vec<Value> = String::from_utf8(output)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(responses.len(), 5);
        assert_eq!(
            responses[0]["result"]["serverInfo"]["name"],
            "peekumi-harness"
        );
        assert!(
            responses[1]["result"]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["name"] == "verify_changes")
        );
        // Valid check proposal succeeds and records pending proposal without touching .peekumi.json
        assert_ne!(responses[2]["result"]["isError"], true);
        let proposed: Value = serde_json::from_str(
            responses[2]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(proposed["status"], "proposed");
        assert_eq!(proposed["applied"], false);
        assert_eq!(proposed["ownerConfirmationRequired"], true);

        // Duplicate check ID is rejected
        assert_eq!(responses[3]["result"]["isError"], true);

        // list_proposals returns the 1 pending proposal
        let listed: Value = serde_json::from_str(
            responses[4]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(listed["proposals"].as_array().unwrap().len(), 1);

        // .peekumi.json remained completely untouched
        assert_eq!(
            std::fs::read_to_string(repo.join(".peekumi.json")).unwrap(),
            orig_cfg
        );
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }

    #[test]
    fn check_rules_detects_uncommitted_dependency_break_without_commit() {
        let (repo, state) = temp_repo("rules-wt");
        let harness = Harness::open(&repo, &state).unwrap();

        // Introduce an uncommitted import from ui/view.py -> db/store.py
        std::fs::write(
            repo.join("ui/view.py"),
            "from db.store import query\ndef render():\n    return query()\n",
        )
        .unwrap();

        let res = harness
            .check_rules(&json!({ "working_tree": true }))
            .unwrap();
        assert_eq!(res["headIsWorktree"], true);
        assert_eq!(res["added"].as_array().unwrap().len(), 1);
        assert_eq!(res["added"][0]["rule"], "ui-no-db");

        // Working tree remains unmodified by Peekumi
        assert!(
            std::fs::read_to_string(repo.join("ui/view.py"))
                .unwrap()
                .contains("from db.store import query")
        );
        let _ = std::fs::remove_dir_all(repo.parent().unwrap());
    }
}
