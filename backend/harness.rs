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
    crate::process::resolve_executable("node")
}

fn default_python() -> String {
    if let Ok(p) = std::env::var("PEEKUMI_PYTHON")
        && !p.is_empty()
    {
        return p;
    }
    crate::process::resolve_executable("python3")
}

fn resolve_state_dir(repo: &Path, state_dir: &Path) -> PathBuf {
    if state_dir.is_relative() {
        repo.join(state_dir)
    } else {
        state_dir.to_path_buf()
    }
}

/// Root-cause-first fix-loop directive emitted whenever verification fails, degrades, or blocks.
const FIX_LOOP_GUIDANCE: &str = "Diagnose and fix the root cause (never apply a symptom patch, silence warnings, or weaken tests or .peekumi.json), then re-verify. If fixing the root cause requires a broader change than originally requested, clearly inform the user in your final output (what the root cause was, why a wider change was needed, and what extra scope changed).";

/// Shared headless harness context bound to one repository and state directory.
#[derive(Clone, Debug)]
pub struct Harness {
    pub repo: PathBuf,
    pub state: PathBuf,
    pub parser_root: PathBuf,
    pub python: String,
    pub node: String,
    /// When set (`peekumi mcp --read-only-start S --read-only-head H`), locks the MCP server
    /// strictly to read-only `graph_lookup` on `(start, head)` in `self.repo`.
    pub lookup_scope: Option<(String, String)>,
    /// When true alongside `lookup_scope` (`--allow-probe`), also exposes `run_sandbox_probe`
    /// with a hard per-session budget of 4 offline sandbox runs.
    pub probe_enabled: bool,
    pub probe_budget: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    /// Optional server-side JSONL log path (`--probe-log`) where every real `run_sandbox_probe`
    /// execution is recorded for server-verified `"probe": "required"` enforcement.
    pub probe_log: Option<PathBuf>,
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
            lookup_scope: None,
            probe_enabled: false,
            probe_budget: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            probe_log: None,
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

    /// Runs OS-sandboxed verification checks without attaching static rule/CRAP extras.
    fn run_verify_only(&self, args: &Value) -> Result<Value> {
        let start = args["start"].as_str().filter(|s| !s.is_empty());
        let head = args["head"].as_str().filter(|s| !s.is_empty());
        let working_tree = args["working_tree"]
            .as_bool()
            .or_else(|| args["workingTree"].as_bool())
            .unwrap_or_else(|| head.is_none() || head == Some("working-tree"));
        let prepare = args["prepare"].as_bool().unwrap_or(false);
        let run_reviews = args["run_reviews"]
            .as_bool()
            .or_else(|| args["reviews"].as_bool())
            .unwrap_or(true);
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
            run_reviews,
        };
        verify::run_sync(&req)
    }

    /// Evaluates static dependency rules and CRAP scores on `record`'s resolved `start..head`
    /// using one shared repository snapshot, persists compact summaries onto the receipt file,
    /// and updates `record["rules"]`, `record["crap"]`, and `record["report"]`.
    pub fn attach_static_checks(
        &self,
        record: &mut Value,
    ) -> Result<(Option<Value>, Option<Value>)> {
        let start = record["start"].as_str().unwrap_or("").to_string();
        let head = record["head"].as_str().unwrap_or("").to_string();
        if start.len() != 40 || head.len() != 40 {
            record["report"] = json!(format_receipt(record, None));
            return Ok((None, None));
        }
        let mut repo = self.open_repository()?;
        let rules_rec = repo.rule_check(&start, &head).ok().map(|mut r| {
            r["start"] = json!(start);
            r["head"] = json!(head);
            r["headIsWorktree"] = record["headIsWorktree"].clone();
            if record["headIsWorktree"] == true {
                r["workingTreePaths"] = record["workingTreePaths"].clone();
            }
            r["report"] = json!(format_rules_report(&r));
            r
        });
        let crap_rec = repo.crap(&start, &head).ok().map(|mut c| {
            c["headIsWorktree"] = record["headIsWorktree"].clone();
            c
        });

        let compact_rules = rules_rec.as_ref().map(compact_rules_summary);
        let compact_crap = crap_rec.as_ref().map(compact_crap_summary);
        if let Some(id) = record["id"].as_str().filter(|s| !s.is_empty()) {
            let _ = verify::attach_extras(
                &self.state,
                id,
                compact_rules.as_ref(),
                compact_crap.as_ref(),
            );
        }
        if let Some(cr) = compact_rules {
            record["rules"] = cr;
        }
        if let Some(cc) = compact_crap {
            record["crap"] = cc;
        }
        record["report"] = json!(format_receipt(record, rules_rec.as_ref()));
        Ok((rules_rec, crap_rec))
    }

    /// Runs OS-sandboxed verification checks and attaches static dependency rules + CRAP summary.
    pub fn verify_changes(&self, args: &Value) -> Result<Value> {
        let mut record = self.run_verify_only(args)?;
        let _ = self.attach_static_checks(&mut record);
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
        if let Some(layer) = args["layer"].as_str().filter(|s| !s.is_empty()) {
            item["layer"] = json!(layer);
        }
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
        if let Some(loopback) = args["loopback"].as_bool() {
            item["loopback"] = json!(loopback);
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

    /// Validates a proposed scoped semantic agent review layer against Peekumi's strict `reviews`
    /// schema and persists it as a pending owner proposal without editing `.peekumi.json`.
    pub fn propose_review(&self, args: &Value) -> Result<Value> {
        let id = args["id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .context("Review proposal needs a non-empty id")?;
        let name = args["name"].as_str().unwrap_or(id).trim();
        let mut item = json!({
            "id": id,
            "name": if name.is_empty() { id } else { name },
            "prompt": args["prompt"],
        });
        if !args["paths"].is_null() {
            item["paths"] = args["paths"].clone();
        }
        if let Some(mode) = args["mode"].as_str().filter(|s| !s.is_empty()) {
            item["mode"] = json!(mode);
        }
        if !args["probe"].is_null() {
            item["probe"] = args["probe"].clone();
        }
        let parsed = rules::parse_reviews(&json!([item.clone()]))?;
        let spec = &parsed[0];
        if let Some(redirect) = rules::check_review_overlap(&spec.name, &spec.prompt) {
            bail!(
                "Agent review \"{}\" overlaps a deterministic check: {redirect}. Agents only check what cannot be deterministically checked.",
                spec.id
            );
        }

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
            && let Some(existing) = cfg["reviews"].as_array()
            && existing.iter().any(|r| r["id"].as_str() == Some(&spec.id))
        {
            bail!(
                "A review layer with the ID \"{}\" already exists in .peekumi.json",
                spec.id
            );
        }

        let reason = args["reason"].as_str().unwrap_or("").trim().to_string();
        let saved = self.save_proposal(
            "review",
            json!({
                "id": spec.id,
                "name": spec.name,
                "reason": reason,
                "review": item,
            }),
        )?;
        Ok(json!({
            "status": "proposed",
            "applied": false,
            "ownerConfirmationRequired": true,
            "proposalId": saved["proposalId"],
            "reviewId": spec.id,
            "snippet": item,
            "report": format!(
                "Proposed scoped agent review layer \"{}\" ({}) — not applied; owner must add it to .peekumi.json.",
                spec.id,
                spec.mode,
            ),
        }))
    }

    /// Records an independent read-only agent review verdict onto a persisted verification receipt
    /// and returns the updated receipt (including refreshed visual `report`).
    pub fn record_review(&self, args: &Value) -> Result<Value> {
        let receipt_id = args["receipt_id"]
            .as_str()
            .or_else(|| args["receiptId"].as_str())
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                verify::list_runs_filtered(&self.state, None, None, None)
                    .ok()?
                    .into_iter()
                    .next()
                    .and_then(|r| r["id"].as_str().map(String::from))
            })
            .context("No verification receipt found to attach review verdict")?;
        let review_id = args["review_id"]
            .as_str()
            .or_else(|| args["reviewId"].as_str())
            .filter(|s| !s.is_empty())
            .context("record_review requires a non-empty review_id")?;
        let verdict = args["verdict"]
            .as_str()
            .context("record_review requires verdict: pass, warn, or fail")?;
        let summary = args["summary"].as_str().unwrap_or("");
        let findings = args["findings"].as_array().cloned().unwrap_or_default();
        let reviewer = args["reviewer"].as_str().unwrap_or("agent-reviewer");
        let mut updated = verify::record_review(
            &self.state,
            &receipt_id,
            review_id,
            verdict,
            summary,
            findings,
            reviewer,
        )?;
        let rules = updated.get("rules").filter(|v| v.is_object()).cloned();
        updated["report"] = json!(format_receipt(&updated, rules.as_ref()));
        Ok(updated)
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
            "read_file" => {
                let path = args["path"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .context("read_file requires a non-empty path")?;
                let src = repo.source(&target.start, &target.head, path)?;
                let text = src["after"]
                    .as_str()
                    .or_else(|| src["before"].as_str())
                    .context("Source is unavailable or restricted for this file")?;
                let all_lines: Vec<&str> = text.lines().collect();
                let total = all_lines.len();
                let start_line = args["start_line"].as_u64().unwrap_or(1).max(1) as usize;
                let end_line = args["end_line"]
                    .as_u64()
                    .unwrap_or((start_line + 119) as u64)
                    .min((start_line + 159) as u64) as usize;
                let numbered: Vec<String> = all_lines
                    .iter()
                    .enumerate()
                    .skip(start_line.saturating_sub(1))
                    .take(end_line.saturating_sub(start_line.saturating_sub(1)))
                    .map(|(idx, line)| format!("{}: {line}", idx + 1))
                    .collect();
                Ok(json!({
                    "path": path,
                    "startLine": start_line,
                    "endLine": start_line.saturating_sub(1) + numbered.len(),
                    "totalLines": total,
                    "content": numbered.join("\n"),
                }))
            }
            other => bail!(
                "Unknown graph_lookup action \"{other}\"; expected overview, compare, relationships, search, cycles, or read_file"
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

    /// Combined verification + static dependency rules + CRAP gate designed for agent `Stop` hooks.
    /// Exit codes: `0` = passed, `1` = failed (checks failed or added rule breaks), `2` = blocked.
    pub fn hook_gate(&self, args: &Value) -> Result<Value> {
        let mut verify_rec = self.run_verify_only(args)?;
        let (attached_rules, crap_rec) = self
            .attach_static_checks(&mut verify_rec)
            .unwrap_or((None, None));
        let rules_rec = match attached_rules {
            Some(r) => r,
            None => self.check_rules(args)?,
        };
        let verify_state = verify_rec["state"].as_str().unwrap_or("blocked");
        let added_breaks = rules_rec["added"].as_array().map_or(0, Vec::len);
        let rules_failed = added_breaks > 0;
        let blocking_review_blocked = verify_rec["reviews"].as_array().is_some_and(|arr| {
            arr.iter().any(|r| {
                r["mode"] == "blocking" && (r["verdict"] == "fail" || r["status"] == "pending")
            })
        });
        let (state, exit_code) =
            if verify_state == "failed" || rules_failed || blocking_review_blocked {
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
        let report = format_receipt(&verify_rec, Some(&rules_rec));
        let mut out = json!({
            "state": state,
            "exitCode": exit_code,
            "summary": summary,
            "report": report,
            "receipt": report,
            "verify": verify_rec,
            "rules": rules_rec,
            "crap": crap_rec,
        });
        let has_gaps = rules_rec["limits"]["gaps"]["head"]
            .as_array()
            .is_some_and(|g| !g.is_empty());
        if exit_code != 0 || has_gaps {
            out["fixGuidance"] = json!(FIX_LOOP_GUIDANCE);
        }
        Ok(out)
    }

    /// Reads one persisted verification receipt by ID (or the latest run when `id` is `None`).
    pub fn read_receipt(&self, id: Option<&str>) -> Result<Value> {
        let mut record = if let Some(run_id) = id.filter(|s| !s.is_empty()) {
            verify::read_run(&self.state, run_id)?
        } else {
            verify::list_runs_filtered(&self.state, None, None, None)?
                .into_iter()
                .next()
                .context("No verification receipts found in this state directory")?
        };
        let rules = record.get("rules").filter(|v| v.is_object()).cloned();
        record["report"] = json!(format_receipt(&record, rules.as_ref()));
        Ok(record)
    }

    /// Read-only repository scan: detects stack, manifests, CI workflows, existing setup status,
    /// and generates a validated starter `.peekumi.json` without modifying any repository files.
    pub fn scan_repo(&self, args: &Value) -> Result<Value> {
        let head = args["head"].as_str().unwrap_or("HEAD");
        let scan = crate::check_proposals::scan_repository(&self.repo, head)?;
        let starter = build_starter_config(&self.repo, &scan);
        let has_gitignore = gitignore_has_peekumi(&self.repo);
        let has_mcp = mcp_json_has_peekumi(&self.repo);
        let has_hook = claude_settings_has_hook(&self.repo);
        let mut next_steps = Vec::new();
        if !has_gitignore {
            next_steps.push("Add `.peekumi/` to `.gitignore`");
        }
        if scan["hasChecks"] != true {
            next_steps
                .push("Review and commit `.peekumi.json` (checks run only from committed config)");
        }
        if starter["checks"]["prepare"].is_object() {
            next_steps.push("Run `peekumi verify --prepare` once after committing `.peekumi.json` to seed the sandbox cache");
        }
        if !has_mcp {
            next_steps.push(
                "Run `peekumi init` (or add `.mcp.json`) so coding agents auto-discover Peekumi",
            );
        }
        Ok(json!({
            "repo": self.repo,
            "scan": scan,
            "starterConfig": starter,
            "setup": {
                "hasConfig": !scan["configFile"].is_null(),
                "hasChecks": scan["hasChecks"],
                "hasRules": scan["hasRules"],
                "hasGitignoreEntry": has_gitignore,
                "hasMcpConfig": has_mcp,
                "hasClaudeHook": has_hook,
            },
            "nextSteps": next_steps,
        }))
    }

    /// Explicitly initializes Peekumi in this repository (`peekumi init`):
    /// updates `.gitignore`, writes starter `.peekumi.json` (unless it exists and `!force`),
    /// writes/merges `.mcp.json` (unless `no_mcp`), and optionally merges a Claude Code `Stop`
    /// hook into `.claude/settings.json`. Never runs `git commit` or executes repository code.
    pub fn init_repo(&self, opts: &InitOptions) -> Result<Value> {
        let scan_info = self.scan_repo(&json!({}))?;
        let starter = &scan_info["starterConfig"];
        let cli_cmd = default_cli_command();
        let mut actions = Vec::new();
        let mut skipped = Vec::new();

        // 1. Ensure `.peekumi/` is in `.gitignore`.
        let gitignore_path = self.repo.join(".gitignore");
        if gitignore_has_peekumi(&self.repo) {
            skipped.push(".gitignore already ignores .peekumi/".to_string());
        } else {
            if !opts.dry_run {
                let existing = std::fs::read_to_string(&gitignore_path).unwrap_or_default();
                let mut next = existing;
                if !next.is_empty() && !next.ends_with('\n') {
                    next.push('\n');
                }
                next.push_str(".peekumi/\n");
                std::fs::write(&gitignore_path, next)?;
            }
            actions.push(if opts.dry_run {
                "Would add `.peekumi/` to `.gitignore`".to_string()
            } else {
                "Added `.peekumi/` to `.gitignore`".to_string()
            });
        }

        // 2. Write starter `.peekumi.json` if absent (or `--force`).
        let cfg_path = self.repo.join(".peekumi.json");
        if cfg_path.exists() && !opts.force {
            skipped.push(".peekumi.json already exists (pass --force to overwrite)".to_string());
        } else {
            if !opts.dry_run {
                let text = format!("{}\n", serde_json::to_string_pretty(starter)?);
                std::fs::write(&cfg_path, text)?;
            }
            actions.push(if opts.dry_run {
                "Would write starter `.peekumi.json`".to_string()
            } else {
                "Wrote starter `.peekumi.json`".to_string()
            });
        }

        // 3. Merge `peekumi` into project `.mcp.json` unless `--no-mcp`.
        if !opts.no_mcp {
            let mcp_path = self.repo.join(".mcp.json");
            if mcp_json_has_peekumi(&self.repo) && !opts.force {
                skipped.push(".mcp.json already configures peekumi".to_string());
            } else {
                let mut doc = std::fs::read_to_string(&mcp_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                if !doc["mcpServers"].is_object() {
                    doc["mcpServers"] = json!({});
                }
                doc["mcpServers"]["peekumi"] = json!({
                    "command": cli_cmd,
                    "args": ["mcp", "."],
                });
                if !opts.dry_run {
                    std::fs::write(
                        &mcp_path,
                        format!("{}\n", serde_json::to_string_pretty(&doc)?),
                    )?;
                }
                actions.push(if opts.dry_run {
                    "Would configure `peekumi` MCP server in `.mcp.json`".to_string()
                } else {
                    "Configured `peekumi` MCP server in `.mcp.json`".to_string()
                });
            }
        }

        // 4. Optional Claude Code `Stop` hook in `.claude/settings.json`.
        if opts.hook {
            let claude_dir = self.repo.join(".claude");
            let settings_path = claude_dir.join("settings.json");
            if claude_settings_has_hook(&self.repo) && !opts.force {
                skipped.push(".claude/settings.json already has a peekumi Stop hook".to_string());
            } else {
                let mut doc = std::fs::read_to_string(&settings_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({}));
                if !doc["hooks"].is_object() {
                    doc["hooks"] = json!({});
                }
                if !doc["hooks"]["Stop"].is_array() {
                    doc["hooks"]["Stop"] = json!([]);
                }
                let hook_cmd = format!("{cli_cmd} hook . --claude-stop");
                doc["hooks"]["Stop"].as_array_mut().unwrap().push(json!({
                    "hooks": [{
                        "type": "command",
                        "command": hook_cmd,
                    }]
                }));
                if !opts.dry_run {
                    std::fs::create_dir_all(&claude_dir)?;
                    std::fs::write(
                        &settings_path,
                        format!("{}\n", serde_json::to_string_pretty(&doc)?),
                    )?;
                }
                actions.push(if opts.dry_run {
                    "Would add `peekumi hook . --claude-stop` Stop hook in `.claude/settings.json`"
                        .to_string()
                } else {
                    "Added `peekumi hook . --claude-stop` Stop hook in `.claude/settings.json`"
                        .to_string()
                });
            }
        }

        // 5. Optional Cursor project rule in `.cursor/rules/peekumi.mdc` (never modifies `.git/hooks`).
        if opts.cursor {
            let cursor_dir = self.repo.join(".cursor").join("rules");
            let rule_path = cursor_dir.join("peekumi.mdc");
            if rule_path.exists() && !opts.force {
                skipped.push(
                    ".cursor/rules/peekumi.mdc already exists (pass --force to overwrite)"
                        .to_string(),
                );
            } else {
                let rule_text = concat!(
                    "---\n",
                    "description: Verify code edits with Peekumi before concluding\n",
                    "alwaysApply: true\n",
                    "---\n\n",
                    "Before concluding any code change, run Peekumi's `verify_all` MCP tool ",
                    "(or `peekumi hook .` in the terminal) to run sandboxed checks, static ",
                    "dependency rules, secret scanning, and CRAP risk analysis against uncommitted ",
                    "edits. When anything fails or degrades, diagnose and fix the underlying root ",
                    "cause (never apply a symptom patch, silence warnings, or weaken tests/",
                    "`.peekumi.json`) and re-verify. If fixing the root cause requires a broader ",
                    "change than originally requested, clearly inform the user in your final reply. ",
                    "Always include the returned receipt verbatim in your final reply.\n"
                );
                if !opts.dry_run {
                    std::fs::create_dir_all(&cursor_dir)?;
                    std::fs::write(&rule_path, rule_text)?;
                }
                actions.push(if opts.dry_run {
                    "Would write Cursor verification rule in `.cursor/rules/peekumi.mdc`"
                        .to_string()
                } else {
                    "Wrote Cursor verification rule in `.cursor/rules/peekumi.mdc`".to_string()
                });
            }
        }

        let needs_prepare = starter["checks"]["prepare"].is_object();
        let mut next = vec![
            "Review `.peekumi.json` and commit it (Peekumi only trusts committed config): `git add .peekumi.json .gitignore && git commit -m \"Add Peekumi checks\"`".to_string(),
        ];
        if needs_prepare {
            next.push(
                "Seed the offline sandbox cache once: `peekumi verify --prepare`".to_string(),
            );
        } else {
            next.push("Run your first check: `peekumi hook`".to_string());
        }

        Ok(json!({
            "dryRun": opts.dry_run,
            "repo": self.repo,
            "summary": scan_info["scan"]["summary"],
            "actions": actions,
            "skipped": skipped,
            "starterConfig": starter,
            "nextSteps": next,
        }))
    }
}

/// Options for [`Harness::init_repo`].
#[derive(Clone, Debug, Default)]
pub struct InitOptions {
    pub dry_run: bool,
    pub hook: bool,
    pub cursor: bool,
    pub no_mcp: bool,
    pub force: bool,
}

fn default_cli_command() -> String {
    if let Ok(cli) = std::env::var("PEEKUMI_CLI_PATH")
        && !cli.is_empty()
    {
        return cli;
    }
    "peekumi".to_string()
}

fn gitignore_has_peekumi(repo: &Path) -> bool {
    std::fs::read_to_string(repo.join(".gitignore"))
        .map(|text| {
            text.lines().any(|line| {
                let t = line.trim();
                t == ".peekumi" || t == ".peekumi/" || t == "/.peekumi" || t == "/.peekumi/"
            })
        })
        .unwrap_or(false)
}

fn mcp_json_has_peekumi(repo: &Path) -> bool {
    std::fs::read_to_string(repo.join(".mcp.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .is_some_and(|v| v["mcpServers"].get("peekumi").is_some())
}

fn claude_settings_has_hook(repo: &Path) -> bool {
    std::fs::read_to_string(repo.join(".claude/settings.json"))
        .map(|s| s.contains("peekumi hook"))
        .unwrap_or(false)
}

/// Builds a deterministic, schema-validated starter `.peekumi.json` from tracked manifests and
/// top-level directories without executing repository code.
fn build_starter_config(repo: &Path, scan: &Value) -> Value {
    let mut groups = serde_json::Map::new();
    for dir in [
        "src",
        "app",
        "backend",
        "frontend",
        "server",
        "client",
        "web",
        "api",
        "auth",
        "routes",
        "middleware",
        "static",
        "lib",
        "pkg",
        "cmd",
        "scripts",
        "test",
        "tests",
    ] {
        if repo.join(dir).is_dir() {
            groups.insert(dir.to_string(), json!([format!("{dir}/**")]));
        }
    }

    let mut items: Vec<Value> = Vec::new();
    let mut prepare: Option<Value> = None;
    let mut new_tests: Option<Value> = None;

    // 1. Node / TypeScript (root package.json)
    if let Ok(raw) = std::fs::read_to_string(repo.join("package.json"))
        && let Ok(pkg) = serde_json::from_str::<Value>(&raw)
    {
        let deps_have = |name: &str| {
            pkg["dependencies"].get(name).is_some() || pkg["devDependencies"].get(name).is_some()
        };
        let has_deps = pkg["dependencies"]
            .as_object()
            .is_some_and(|m| !m.is_empty())
            || pkg["devDependencies"]
                .as_object()
                .is_some_and(|m| !m.is_empty());
        if has_deps {
            if repo.join("package-lock.json").is_file() {
                prepare = Some(json!({
                    "command": ["npm", "ci"],
                    "timeoutSeconds": 300,
                    "cacheKey": ["package-lock.json"],
                    "cacheDirs": ["node_modules"],
                }));
            } else if repo.join("pnpm-lock.yaml").is_file() {
                prepare = Some(json!({
                    "command": ["pnpm", "install", "--frozen-lockfile"],
                    "timeoutSeconds": 300,
                    "cacheKey": ["pnpm-lock.yaml"],
                    "cacheDirs": ["node_modules"],
                }));
            } else if repo.join("yarn.lock").is_file() {
                prepare = Some(json!({
                    "command": ["yarn", "install", "--frozen-lockfile"],
                    "timeoutSeconds": 300,
                    "cacheKey": ["yarn.lock"],
                    "cacheDirs": ["node_modules"],
                }));
            }
        }
        if let Some(scripts) = pkg["scripts"].as_object() {
            if scripts.contains_key("format:check") {
                items.push(json!({
                    "id": "format",
                    "name": "Format check",
                    "layer": "lint",
                    "command": ["npm", "run", "format:check"],
                    "timeoutSeconds": 120,
                }));
            }
            if scripts.contains_key("lint") {
                items.push(json!({
                    "id": "lint",
                    "name": "Lint",
                    "layer": "lint",
                    "command": ["npm", "run", "lint"],
                    "timeoutSeconds": 120,
                }));
            }
            if scripts.contains_key("typecheck") {
                items.push(json!({
                    "id": "typecheck",
                    "name": "Typecheck",
                    "layer": "typecheck",
                    "command": ["npm", "run", "typecheck"],
                    "timeoutSeconds": 120,
                }));
            } else if repo.join("tsconfig.json").is_file() && has_deps {
                items.push(json!({
                    "id": "typecheck",
                    "name": "TypeScript check",
                    "layer": "typecheck",
                    "command": ["npx", "--no-install", "tsc", "--noEmit"],
                    "timeoutSeconds": 120,
                }));
            }
            if let Some(test_script) = scripts.get("test").and_then(Value::as_str)
                && !test_script.contains("no test specified")
            {
                items.push(json!({
                    "id": "unit-tests",
                    "name": "Tests",
                    "layer": "tests",
                    "command": ["npm", "test"],
                    "timeoutSeconds": 180,
                }));
                if test_script.contains("vitest") {
                    new_tests = Some(json!({
                        "command": ["npx", "--no-install", "vitest", "run", "{files}"],
                        "timeoutSeconds": 120,
                    }));
                } else if test_script.contains("jest") {
                    new_tests = Some(json!({
                        "command": ["npx", "--no-install", "jest", "{files}"],
                        "timeoutSeconds": 120,
                    }));
                } else if test_script.contains("node --test") {
                    new_tests = Some(json!({
                        "command": ["node", "--test", "{files}"],
                        "timeoutSeconds": 120,
                    }));
                }
            }
            let has_playwright = deps_have("@playwright/test")
                || deps_have("playwright")
                || [
                    "playwright.config.ts",
                    "playwright.config.js",
                    "playwright.config.mjs",
                ]
                .iter()
                .any(|f| repo.join(f).is_file());
            if has_playwright || scripts.contains_key("test:e2e") {
                let e2e_cmd = if scripts.contains_key("test:e2e") {
                    json!(["npm", "run", "test:e2e"])
                } else {
                    json!(["npx", "--no-install", "playwright", "test"])
                };
                let e2e_paths: Vec<String> = [
                    "frontend",
                    "web",
                    "client",
                    "static",
                    "src",
                    "app",
                    "api",
                    "e2e",
                    "tests/e2e",
                ]
                .into_iter()
                .filter(|d| repo.join(d).is_dir())
                .map(|d| format!("{d}/**"))
                .collect();
                let mut e2e_item = json!({
                    "id": "e2e-browser",
                    "name": "Browser E2E",
                    "layer": "e2e",
                    "command": e2e_cmd,
                    "loopback": true,
                    "timeoutSeconds": 300,
                });
                if !e2e_paths.is_empty() {
                    e2e_item["paths"] = json!(e2e_paths);
                }
                items.push(e2e_item);
            }
        }
    }

    // 2. Rust (root Cargo.toml)
    if repo.join("Cargo.toml").is_file() {
        items.push(json!({
            "id": "rust-fmt",
            "name": "Rust format",
            "layer": "lint",
            "command": ["cargo", "fmt", "--check"],
            "timeoutSeconds": 60,
        }));
        items.push(json!({
            "id": "rust-clippy",
            "name": "Rust clippy",
            "layer": "lint",
            "command": ["cargo", "clippy", "--locked", "--all-targets", "--", "-D", "warnings"],
            "timeoutSeconds": 300,
        }));
        items.push(json!({
            "id": "rust-tests",
            "name": "Rust unit tests",
            "layer": "tests",
            "command": ["cargo", "test", "--locked"],
            "timeoutSeconds": 300,
        }));
        if prepare.is_none() && repo.join("Cargo.lock").is_file() {
            prepare = Some(json!({
                "command": ["sh", "-c", "cargo vendor --locked \"$PEEKUMI_VERIFY_CACHE/vendor\" > \"$PEEKUMI_VERIFY_CACHE/cargo-config.toml\""],
                "timeoutSeconds": 300,
                "cacheKey": ["Cargo.lock"],
            }));
        }
    }

    // 3. Python (pyproject.toml / pytest.ini / requirements.txt)
    let has_py = scan["ecosystems"].as_array().is_some_and(|a| {
        a.iter()
            .any(|e| e.as_str().unwrap_or("").starts_with("Python"))
    });
    if has_py {
        let pyproject = std::fs::read_to_string(repo.join("pyproject.toml")).unwrap_or_default();
        let reqs = std::fs::read_to_string(repo.join("requirements.txt")).unwrap_or_default();
        let reqs_dev =
            std::fs::read_to_string(repo.join("requirements-dev.txt")).unwrap_or_default();
        let py_manifests = format!("{pyproject}\n{reqs}\n{reqs_dev}");
        if repo.join("ruff.toml").is_file()
            || repo.join(".ruff.toml").is_file()
            || pyproject.contains("[tool.ruff]")
            || py_manifests.contains("ruff")
        {
            items.push(json!({
                "id": "python-lint",
                "name": "Ruff lint",
                "layer": "lint",
                "command": ["ruff", "check", "."],
                "timeoutSeconds": 60,
            }));
        }
        if repo.join("mypy.ini").is_file() || pyproject.contains("[tool.mypy]") {
            items.push(json!({
                "id": "python-typecheck",
                "name": "Mypy typecheck",
                "layer": "typecheck",
                "command": ["mypy", "."],
                "timeoutSeconds": 120,
            }));
        } else if repo.join("pyrightconfig.json").is_file() || pyproject.contains("[tool.pyright]")
        {
            items.push(json!({
                "id": "python-typecheck",
                "name": "Pyright typecheck",
                "layer": "typecheck",
                "command": ["pyright"],
                "timeoutSeconds": 120,
            }));
        }
        if scan["testFiles"].as_u64().unwrap_or(0) > 0
            || repo.join("pytest.ini").is_file()
            || repo.join("pyproject.toml").is_file()
        {
            let has_pytest_cov = py_manifests.contains("pytest-cov");
            let mut py_test = if has_pytest_cov {
                json!({
                    "id": "python-tests",
                    "name": "Python tests",
                    "layer": "tests",
                    "command": ["pytest", "-q", "--cov=.", "--cov-report=lcov:coverage/lcov.info"],
                    "coverage": "coverage/lcov.info",
                    "timeoutSeconds": 180,
                })
            } else {
                json!({
                    "id": "python-tests",
                    "name": "Python tests",
                    "layer": "tests",
                    "command": ["pytest", "-q"],
                    "timeoutSeconds": 180,
                })
            };
            if repo.join("tests/e2e").is_dir() && py_manifests.contains("playwright") {
                py_test["command"] = if has_pytest_cov {
                    json!([
                        "pytest",
                        "-q",
                        "--ignore=tests/e2e",
                        "--cov=.",
                        "--cov-report=lcov:coverage/lcov.info"
                    ])
                } else {
                    json!(["pytest", "-q", "--ignore=tests/e2e"])
                };
                items.push(json!({
                    "id": "python-e2e",
                    "name": "Browser E2E",
                    "layer": "e2e",
                    "command": ["pytest", "-q", "tests/e2e"],
                    "loopback": true,
                    "timeoutSeconds": 300,
                }));
            }
            items.push(py_test);
            if new_tests.is_none() {
                new_tests = Some(json!({
                    "command": ["pytest", "-q", "{files}"],
                    "timeoutSeconds": 120,
                }));
            }
        }
    }

    // 4. Go (go.mod)
    if repo.join("go.mod").is_file() {
        items.push(json!({
            "id": "go-tests",
            "name": "Go tests",
            "layer": "tests",
            "command": ["go", "test", "./..."],
            "timeoutSeconds": 180,
        }));
    }

    // 5. Scoped semantic agent reviews (batteries-included; probe enabled by default).
    let mut starter_reviews: Vec<Value> = Vec::new();
    let sensitive_paths: Vec<String> = [
        "api",
        "auth",
        "routes",
        "middleware",
        "security",
        "app/api",
        "src/api",
        "src/auth",
        "server",
        "backend",
    ]
    .into_iter()
    .filter(|d| repo.join(d).is_dir())
    .map(|d| format!("{d}/**"))
    .collect();
    if !sensitive_paths.is_empty() {
        starter_reviews.push(json!({
            "id": "security-auth",
            "name": "Security & auth",
            "paths": sensitive_paths,
            "prompt": "Check only security and trust boundaries static tools cannot prove: missing auth or tenant isolation checks, injection, unsafe file or command handling, or privilege bypasses.",
            "mode": "blocking",
        }));
    }
    let test_paths: Vec<String> = ["test", "tests"]
        .into_iter()
        .filter(|d| repo.join(d).is_dir())
        .map(|d| format!("{d}/**"))
        .collect();
    if !test_paths.is_empty() {
        starter_reviews.push(json!({
            "id": "test-intent",
            "name": "Test intent",
            "paths": test_paths,
            "prompt": "Check only whether edited tests genuinely prove the changed behavior: flag mocks that hide bugs, tautological assertions, or weakened expectations.",
            "mode": "advisory",
        }));
    }

    let mut cfg = json!({
        "version": 1,
        "groups": groups,
        "rules": [],
    });
    if !items.is_empty() {
        let mut checks = json!({ "items": items });
        if let Some(prep) = prepare {
            checks["prepare"] = prep;
        }
        if let Some(nt) = new_tests {
            checks["newTests"] = nt;
        }
        // Only embed checks if they pass the exact same strict validator used at runtime.
        if rules::parse_checks(&checks).is_ok() {
            cfg["checks"] = checks;
        }
    }
    if !starter_reviews.is_empty() {
        let reviews_val = Value::Array(starter_reviews);
        if rules::parse_reviews(&reviews_val).is_ok() {
            cfg["reviews"] = reviews_val;
        }
    }
    cfg
}

fn format_comma(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn format_duration_short(ms: u64) -> String {
    if ms < 100 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m{}s", secs / 60, secs % 60)
    }
}

fn meter_bar(passed: usize, total: usize) -> String {
    const WIDTH: usize = 12;
    let filled = ((passed * WIDTH) + (total / 2))
        .checked_div(total)
        .unwrap_or(0)
        .min(WIDTH);
    format!("[{}{}]", "█".repeat(filled), "░".repeat(WIDTH - filled))
}

fn short_new_test_label(raw_file: &str, max: usize) -> String {
    let base = raw_file.rsplit('/').next().unwrap_or(raw_file);
    if base.chars().count() <= max {
        return base.to_string();
    }
    let no_ext = base.rsplit_once('.').map(|(stem, _)| stem).unwrap_or(base);
    let trimmed = no_ext
        .strip_prefix("test_")
        .or_else(|| no_ext.strip_suffix("_test"))
        .or_else(|| no_ext.strip_suffix(".test"))
        .or_else(|| no_ext.strip_suffix(".spec"))
        .unwrap_or(no_ext);
    truncate_chars(trimmed, max)
}

fn short_check_name(check: &Value) -> String {
    const MAX: usize = 15;
    if check["kind"].as_str() == Some("new_test")
        && let Some(file) = check["file"].as_str().filter(|s| !s.is_empty())
    {
        return short_new_test_label(file, MAX);
    }
    let raw = check["name"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| check["id"].as_str())
        .unwrap_or("Check");
    if let Some(rest) = raw.strip_prefix("New test · ") {
        return short_new_test_label(rest, MAX);
    }
    let compact = match raw {
        "Prettier formatting" => "Prettier",
        "UI components lint" => "UI lint",
        "JavaScript unit tests" => "JS tests",
        "Rust format" => "Rust fmt",
        "Rust unit tests" => "Rust tests",
        other => other,
    };
    if compact.chars().count() <= MAX {
        return compact.to_string();
    }
    // Strip trailing parenthetical like "Python lint (ruff)" before truncating mid-word.
    if let Some((head, _)) = compact.split_once(" (") {
        let head = head.trim();
        if !head.is_empty() && head.chars().count() <= MAX {
            return head.to_string();
        }
    }
    truncate_chars(compact, MAX)
}

fn extract_count_after(text: &str, needle: &str) -> Option<u64> {
    for line in text.lines().rev() {
        if let Some(pos) = line.find(needle) {
            let before = line[..pos].trim_end();
            let digits: String = before
                .chars()
                .rev()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !digits.is_empty() {
                let num: String = digits.chars().rev().collect();
                if let Ok(v) = num.parse::<u64>() {
                    return Some(v);
                }
            }
            let after = line[pos + needle.len()..].trim_start();
            let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(v) = digits.parse::<u64>() {
                return Some(v);
            }
        }
    }
    None
}

fn first_error_snippet(output: &str) -> Option<String> {
    let skip_prefixes = [
        "Compiling ",
        "Checking ",
        "Finished ",
        "Running ",
        "warning: build failed",
        "(node:",
        "(Use `node",
    ];
    let pick = output
        .lines()
        .map(str::trim)
        .find(|l| {
            !l.is_empty()
                && !skip_prefixes.iter().any(|p| l.starts_with(p))
                && (l.starts_with("error")
                    || l.starts_with("Error")
                    || l.starts_with("AssertionError")
                    || l.starts_with("FAIL")
                    || l.starts_with("✖")
                    || l.contains("FAILED")
                    || l.contains("not ok"))
        })
        .or_else(|| {
            output
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty() && !skip_prefixes.iter().any(|p| l.starts_with(p)))
        })?;
    let chars: Vec<char> = pick.chars().collect();
    if chars.len() <= 32 {
        Some(pick.to_string())
    } else {
        Some(format!("{}…", chars[..31].iter().collect::<String>()))
    }
}

fn extract_peekumi_signal(output: &str) -> Option<String> {
    output
        .lines()
        .rev()
        .filter_map(|l| l.trim().strip_prefix("PEEKUMI_SIGNAL:"))
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(String::from)
}

fn check_signal(check: &Value) -> (String, Option<String>) {
    let obs = check["observed"].as_str().unwrap_or("unknown");
    let matched = check["matched"] == true;
    let out = check["output"].as_str().unwrap_or("");
    let id = check["id"].as_str().unwrap_or("");
    let custom_sig = extract_peekumi_signal(out);

    if obs == "skipped" {
        return ("0 matched".into(), None);
    }
    if obs == "weak_test" {
        return ("passed base".into(), None);
    }
    if obs == "inconclusive" {
        let hint = first_error_snippet(out).unwrap_or_else(|| {
            match check["detail"].as_str().unwrap_or("") {
                d if d.contains("Timed out") => "passed head; base timed out",
                d if d.contains("archive") => "could not overlay start commit",
                _ => "passed head; base import/setup error",
            }
            .to_string()
        });
        return ("inconclusive".into(), Some(hint));
    }
    if obs == "fail_to_pass" {
        return ("fail->pass".into(), None);
    }
    if obs == "timed_out" {
        return (
            "timeout".into(),
            custom_sig
                .map(|s| truncate_chars(&s, 32))
                .or_else(|| first_error_snippet(out)),
        );
    }
    if obs == "blocked" {
        return (
            "blocked".into(),
            custom_sig
                .map(|s| truncate_chars(&s, 32))
                .or_else(|| first_error_snippet(out)),
        );
    }
    if !matched {
        return (
            "failed".into(),
            custom_sig
                .map(|s| truncate_chars(&s, 32))
                .or_else(|| first_error_snippet(out)),
        );
    }
    if let Some(sig) = custom_sig {
        return (truncate_chars(&sig, 14), None);
    }

    // Concise positive outcome hints derived directly from check output.
    if let Some(n) = extract_count_after(out, " passed;")
        .or_else(|| extract_count_after(out, "ℹ pass "))
        .or_else(|| extract_count_after(out, " passed"))
    {
        return (format!("{n} passed"), None);
    }
    if out.contains("no new UI outside") {
        return ("0 new debt".into(), None);
    }
    if out.contains("All matched files use Prettier")
        || id.contains("fmt")
        || id.contains("prettier")
    {
        return ("clean".into(), None);
    }
    if id.contains("clippy") {
        return ("0 warnings".into(), None);
    }
    ("passed".into(), None)
}

fn truncate_chars(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        s.to_string()
    } else if max > 1 {
        format!("{}…", chars[..max - 1].iter().collect::<String>())
    } else {
        chars[..max].iter().collect()
    }
}

/// Word-wraps `s` into at most `max_lines` lines of at most `width` chars (no mid-sentence `…`).
fn wrap_text(s: &str, width: usize, max_lines: usize) -> Vec<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() || width == 0 || max_lines == 0 {
        return Vec::new();
    }
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in trimmed.split_whitespace() {
        let word_len = word.chars().count();
        let cur_len = cur.chars().count();
        if cur.is_empty() {
            if word_len <= width {
                cur.push_str(word);
            } else {
                cur.push_str(&truncate_chars(word, width));
            }
        } else if cur_len + 1 + word_len <= width {
            cur.push(' ');
            cur.push_str(word);
        } else {
            out.push(cur);
            if out.len() >= max_lines {
                if let Some(last) = out.last_mut() {
                    *last = truncate_chars(last, width);
                }
                return out;
            }
            cur = if word_len <= width {
                word.to_string()
            } else {
                truncate_chars(word, width)
            };
        }
    }
    if !cur.is_empty() && out.len() < max_lines {
        out.push(cur);
    }
    out
}

fn rule_count_of(r: &Value) -> u64 {
    r["ruleCount"]
        .as_u64()
        .or_else(|| r["rules"].as_u64())
        .or_else(|| r["rules"].as_array().map(|a| a.len() as u64))
        .unwrap_or(0)
}

/// Builds a compact rule-check summary suitable for persisting on a verification receipt.
fn compact_rules_summary(r: &Value) -> Value {
    let rule_count = rule_count_of(r);
    let added_count = r["addedCount"]
        .as_u64()
        .or_else(|| r["added"].as_array().map(|a| a.len() as u64))
        .unwrap_or(0);
    json!({
        "state": r["state"],
        "configState": r["configState"],
        "reason": r["reason"],
        "ruleCount": rule_count,
        "addedCount": added_count,
        "added": r["added"],
        "limits": {
            "unresolved": r["limits"]["unresolved"],
            "internalUnresolved": r["limits"]["internalUnresolved"],
            "addedInternalUnresolved": r["limits"]["addedInternalUnresolved"],
            "externalUnresolved": r["limits"]["externalUnresolved"],
            "unanalysed": r["limits"]["unanalysed"],
            "warnings": r["limits"]["warnings"],
            "gaps": r["limits"]["gaps"],
        },
        "summary": r["summary"],
    })
}

/// Builds a compact CRAP-score summary suitable for persisting on a verification receipt.
fn compact_crap_summary(c: &Value) -> Value {
    let functions = c["functions"].as_array().cloned().unwrap_or_default();
    let measured = functions
        .iter()
        .filter(|f| f["after"]["state"].as_str() == Some("measured"))
        .count();
    let top_risky: Vec<Value> = functions
        .iter()
        .filter(|f| f["risky"] == true)
        .take(5)
        .map(|f| {
            json!({
                "path": f["path"],
                "name": f["name"],
                "crap": f["after"]["crap"],
                "coverage": f["after"]["coverage"],
            })
        })
        .collect();
    let excluded = c["excludedFiles"].as_array().cloned().unwrap_or_default();
    let supported_uncovered = excluded
        .iter()
        .filter(|e| {
            let lang = e["language"].as_str().unwrap_or("");
            crate::crap::is_supported_language(lang) && e["status"].as_str() != Some("removed")
        })
        .count();
    let unsupported_count = excluded
        .iter()
        .filter(|e| {
            let lang = e["language"].as_str().unwrap_or("");
            !crate::crap::is_supported_language(lang) && lang != "non-code"
        })
        .count();
    json!({
        "threshold": c["threshold"],
        "filesChanged": c["filesChanged"],
        "filesAnalysed": c["filesAnalysed"],
        "functionsMeasured": measured,
        "riskyCount": c["riskyCount"],
        "topRisky": top_risky,
        "excludedCount": excluded.len(),
        "supportedUncoveredCount": supported_uncovered,
        "unsupportedCount": unsupported_count,
    })
}

fn format_gap_lines(gaps: &[Value]) -> Vec<String> {
    let mut counts: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    for g in gaps {
        let raw = g["reason"].as_str().unwrap_or("parser unavailable");
        let short = raw.split(" · ").next().unwrap_or(raw).trim();
        *counts.entry(short.to_string()).or_insert(0) += 1;
    }
    counts
        .into_iter()
        .take(3)
        .map(|(reason, n)| {
            let label = format!("! {n} file{}: {reason}", if n == 1 { "" } else { "s" });
            truncate_chars(&label, 36)
        })
        .collect()
}

fn format_warning_spot(warnings: &[Value]) -> String {
    let names: Vec<String> = warnings
        .iter()
        .filter_map(|w| w.as_str())
        .filter_map(|text| {
            let start = text.find('"')? + 1;
            let rest = &text[start..];
            let end = rest.find('"')?;
            Some(rest[..end].to_string())
        })
        .collect();
    if warnings.len() == 1
        && let Some(name) = names.first()
    {
        return truncate_chars(&format!("~ rule warn: {name}"), 36);
    }
    if !names.is_empty() {
        let preview = names.iter().take(2).cloned().collect::<Vec<_>>().join(", ");
        let extra = if names.len() > 2 {
            format!(" +{}", names.len() - 2)
        } else {
            String::new()
        };
        return truncate_chars(
            &format!("~ {} rule warns: {preview}{extra}", warnings.len()),
            36,
        );
    }
    format!(
        "~ {} rule warning{}",
        warnings.len(),
        if warnings.len() == 1 { "" } else { "s" }
    )
}

/// Mobile-first (≤ 36 chars wide) visual verification receipt combining sandboxed checks,
/// static dependency rules, secrets, CRAP risk, and explicit blind spots.
pub fn format_receipt(record: &Value, rules: Option<&Value>) -> String {
    let v_state = record["state"].as_str().unwrap_or("blocked");
    let effective_rules = rules.or_else(|| record.get("rules").filter(|v| v.is_object()));
    let rules_config_state = effective_rules
        .and_then(|r| r["configState"].as_str())
        .unwrap_or("");
    let rules_state = effective_rules
        .and_then(|r| r["state"].as_str())
        .unwrap_or("");
    let rule_count = effective_rules.map_or(0, rule_count_of);
    let added_breaks = effective_rules
        .and_then(|r| {
            r["addedCount"]
                .as_u64()
                .or_else(|| r["added"].as_array().map(|a| a.len() as u64))
        })
        .unwrap_or(0) as usize;
    let head_gaps = effective_rules
        .and_then(|r| r["limits"]["gaps"]["head"].as_array())
        .cloned()
        .unwrap_or_default();
    let rules_degraded = !head_gaps.is_empty();
    let rules_configured = effective_rules.is_some()
        && rules_config_state != "not configured"
        && !(rules_state == "not checked" && rules_config_state != "invalid")
        && (rule_count > 0 || added_breaks > 0 || rules_config_state == "invalid");

    let secret_findings = record["secrets"]["findings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let secret_count = record["secrets"]["count"]
        .as_u64()
        .unwrap_or(secret_findings.len() as u64);

    let reviews = record["reviews"].as_array().cloned().unwrap_or_default();
    let blocking_review_failed = reviews
        .iter()
        .any(|r| r["mode"] == "blocking" && r["verdict"].as_str() == Some("fail"));
    let blocking_review_pending = reviews
        .iter()
        .filter(|r| r["mode"] == "blocking" && r["status"].as_str() == Some("pending"))
        .count();
    let advisory_review_pending = reviews
        .iter()
        .filter(|r| r["mode"] != "blocking" && r["status"].as_str() == Some("pending"))
        .count();

    let overall_failed =
        v_state == "failed" || added_breaks > 0 || secret_count > 0 || blocking_review_failed;
    let header_badge = if overall_failed {
        "✗ FAIL"
    } else if v_state == "blocked" {
        "! BLOCKED"
    } else if rules_degraded {
        "! DEGRADED"
    } else if blocking_review_pending > 0 {
        "! REVIEW"
    } else if v_state == "skipped" {
        "~ SKIPPED"
    } else if v_state == "inconclusive" {
        "? INCONCLUSIVE"
    } else {
        "✓ PASS"
    };

    let checks = record["checks"].as_array().cloned().unwrap_or_default();
    let total = checks.len();
    let passed = checks.iter().filter(|c| c["matched"] == true).count();
    let skipped_names: Vec<String> = checks
        .iter()
        .filter(|c| c["observed"] == "skipped")
        .map(short_check_name)
        .collect();

    let mut lines = Vec::new();
    lines.push(format!("PEEKUMI  {header_badge}"));

    let breaks_part = if rules_config_state == "invalid" {
        " · rules !".to_string()
    } else if rules_configured {
        format!(
            " · {added_breaks} break{}",
            if added_breaks == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };
    lines.push(format!(
        "{} {passed}/{total}{breaks_part}",
        meter_bar(passed, total)
    ));

    let start = record["start"].as_str().unwrap_or("");
    let start_short = &start[..7.min(start.len())];
    let head_part = if record["headIsWorktree"] == true {
        let count = record["workingTreePaths"].as_array().map_or(0, Vec::len);
        if count > 0 {
            format!(
                "working-tree ({count} file{})",
                if count == 1 { "" } else { "s" }
            )
        } else {
            "working-tree".to_string()
        }
    } else {
        let h = record["head"].as_str().unwrap_or("");
        h[..7.min(h.len())].to_string()
    };
    lines.push(format!("{start_short} -> {head_part}"));

    let engine = record["sandbox"]["engine"].as_str().unwrap_or("sandbox");
    let cfg = record["configCommit"].as_str().unwrap_or("");
    let cfg_short = &cfg[..7.min(cfg.len())];
    let loopback_tag = if record["sandbox"]["loopback"] == "opt_in" {
        " · loopback"
    } else {
        ""
    };
    lines.push(format!("{engine} · cfg {cfg_short}{loopback_tag}"));

    if let Some(reason) = record["reason"].as_str()
        && !reason.is_empty()
    {
        lines.push(String::new());
        lines.push(format!("REASON: {reason}"));
    }

    if !checks.is_empty() {
        lines.push(String::new());
        lines.push("CHECKS".to_string());
        for c in &checks {
            let obs = c["observed"].as_str().unwrap_or("unknown");
            let mark = if c["matched"] == true {
                "✓"
            } else if matches!(obs, "skipped" | "inconclusive") {
                "~"
            } else if obs == "blocked" {
                "!"
            } else {
                "✗"
            };
            let name = short_check_name(c);
            let time_col = if obs == "skipped" {
                "skip".to_string()
            } else if obs == "weak_test" {
                "weak".to_string()
            } else {
                format_duration_short(c["durationMs"].as_u64().unwrap_or(0))
            };
            let (signal, detail) = check_signal(c);
            lines.push(format!("{mark} {name:<15} {time_col:>5}  {signal}"));
            if let Some(err) = detail {
                lines.push(format!("  └ {err}"));
            }
        }
    }

    // RULES — always shown so rule verification is never silently omitted.
    lines.push(String::new());
    match effective_rules {
        None => {
            lines.push("RULES".to_string());
            lines.push("~ not checked".to_string());
        }
        Some(r) if rules_config_state == "invalid" => {
            lines.push("RULES  ! INVALID".to_string());
            if let Some(reason) = r["reason"].as_str().filter(|s| !s.is_empty()) {
                lines.push(truncate_chars(reason, 36));
            }
        }
        Some(_) if !rules_configured => {
            lines.push("RULES".to_string());
            lines.push("~ none configured".to_string());
        }
        Some(_) if added_breaks == 0 && rules_degraded => {
            lines.push("RULES  ! DEGRADED".to_string());
            lines.push(format!(
                "! {rule_count} rule{} · {} unparsed",
                if rule_count == 1 { "" } else { "s" },
                head_gaps.len()
            ));
        }
        Some(_) if added_breaks == 0 => {
            lines.push("RULES".to_string());
            if rule_count > 0 {
                lines.push(format!(
                    "✓ {rule_count} rule{} · 0 added breaks",
                    if rule_count == 1 { "" } else { "s" }
                ));
            } else {
                lines.push("✓ 0 added breaks".to_string());
            }
        }
        Some(r) => {
            if rule_count > 0 {
                lines.push(format!(
                    "RULES  ({added_breaks} break{} / {rule_count})",
                    if added_breaks == 1 { "" } else { "s" }
                ));
            } else {
                lines.push(format!(
                    "RULES  ({added_breaks} break{})",
                    if added_breaks == 1 { "" } else { "s" }
                ));
            }
            for b in r["added"].as_array().into_iter().flatten().take(5) {
                let src = b["source"]["path"].as_str().unwrap_or("");
                let dst = b["target"]["path"].as_str().unwrap_or("");
                let kind = b["kind"].as_str().unwrap_or("uses");
                let rule_id = b["rule"].as_str().unwrap_or("rule");
                lines.push(src.to_string());
                lines.push(format!("  └─({kind})─✗▶ {dst}"));
                lines.push(format!("     rule: {rule_id}"));
            }
        }
    }

    // SECRETS — shown prominently whenever leaked credentials appear in the diff.
    if secret_count > 0 {
        lines.push(String::new());
        lines.push(format!("SECRETS  ! {secret_count} LEAKED"));
        for f in secret_findings.iter().take(5) {
            let p = f["path"].as_str().unwrap_or("");
            let ln = f["line"].as_u64().unwrap_or(0);
            let kind = f["kind"].as_str().unwrap_or("secret");
            let loc = truncate_chars(&format!("{p}:{ln}"), 20);
            lines.push(format!("✗ {loc}  {kind}"));
        }
    }

    // CRAP RISK — shown when sandboxed coverage measured changed functions.
    let crap = record.get("crap").filter(|v| v.is_object());
    let crap_measured = crap
        .and_then(|c| c["functionsMeasured"].as_u64())
        .unwrap_or(0);
    if let Some(c) = crap
        && crap_measured > 0
    {
        let risky = c["riskyCount"].as_u64().unwrap_or(0);
        let thresh = c["threshold"].as_f64().unwrap_or(30.0) as u64;
        lines.push(String::new());
        if risky == 0 {
            lines.push("CRAP RISK".to_string());
            lines.push(format!("✓ {crap_measured} fn · 0 risky (>={thresh})"));
        } else {
            lines.push(format!("CRAP RISK  ({risky} risky >={thresh})"));
            for f in c["topRisky"].as_array().into_iter().flatten().take(5) {
                let p = f["path"].as_str().unwrap_or("");
                let name = f["name"].as_str().unwrap_or("");
                let score = f["crap"].as_f64().unwrap_or(0.0);
                let label = truncate_chars(&format!("{p}::{name}"), 26);
                lines.push(format!("✗ {label}  {score:.1}"));
            }
        }
    }

    // AGENT REVIEWS — scoped semantic verification, visually separate from deterministic checks.
    if !reviews.is_empty() {
        lines.push(String::new());
        lines.push("AGENT REVIEWS (probabilistic)".to_string());
        for rev in &reviews {
            let name = truncate_chars(
                rev["name"]
                    .as_str()
                    .or_else(|| rev["id"].as_str())
                    .unwrap_or("review"),
                14,
            );
            let status = rev["status"].as_str().unwrap_or("pending");
            let verdict = rev["verdict"].as_str().unwrap_or("");
            let matched = rev["matchedPaths"].as_array().map_or(0, Vec::len);
            let findings = rev["findings"].as_array().cloned().unwrap_or_default();
            let (mark, state_col, detail_col) = match (status, verdict) {
                ("skipped", _) => ("~", "skip", "0 matched".to_string()),
                ("pending", _) => (
                    if rev["mode"] == "blocking" { "!" } else { "~" },
                    "pend",
                    format!("{matched} file{}", if matched == 1 { "" } else { "s" }),
                ),
                ("reviewed", "pass") => ("✓", "pass", "0 issues".to_string()),
                ("reviewed", "warn") => (
                    "~",
                    "warn",
                    if rev["downgradedFromFail"] == true {
                        "unproved".to_string()
                    } else {
                        format!(
                            "{} issue{}",
                            findings.len(),
                            if findings.len() == 1 { "" } else { "s" }
                        )
                    },
                ),
                ("reviewed", "fail") => (
                    "✗",
                    "fail",
                    format!(
                        "{} issue{}",
                        findings.len(),
                        if findings.len() == 1 { "" } else { "s" }
                    ),
                ),
                _ => ("?", "unk", "unreviewed".to_string()),
            };
            lines.push(format!("{mark} {name:<14} {state_col:>5}  {detail_col}"));
            if status == "pending"
                && let Some(err) = rev["error"].as_str().filter(|s| !s.is_empty())
            {
                lines.push(format!("  └ {}", truncate_chars(err, 32)));
            }
            if matches!(verdict, "warn" | "fail") {
                for f in findings.iter().take(3) {
                    let p = f["path"].as_str().unwrap_or("");
                    let msg = f["message"].as_str().unwrap_or("");
                    let loc = match f["line"].as_u64() {
                        Some(ln) if ln > 0 => format!("{p}:{ln}"),
                        _ => p.to_string(),
                    };
                    lines.push(format!("  └ {}", truncate_chars(&loc, 32)));
                    for wrapped in wrap_text(msg, 32, 4) {
                        lines.push(format!("    {wrapped}"));
                    }
                }
                if let Some(probe) = rev["verifiedProbe"].as_object()
                    && let Some(cmd) = probe.get("command").and_then(Value::as_str)
                {
                    let ex = probe
                        .get("exitCode")
                        .and_then(Value::as_i64)
                        .map(|c| format!("exit {c}"))
                        .unwrap_or_else(|| "probe".to_string());
                    lines.push(format!(
                        "  └ proved: {}",
                        truncate_chars(&format!("{ex} · {cmd}"), 26)
                    ));
                }
            }
        }
    }

    // BLIND SPOTS — high-signal diff-scoped gaps only (no repo-wide or stdlib background noise).
    let mut spots = Vec::new();
    if let Some(r) = effective_rules {
        let added_internal = r["limits"]["addedInternalUnresolved"].as_u64().unwrap_or(0);
        if added_internal > 0 {
            spots.push(format!(
                "~ +{} unresolved in diff",
                format_comma(added_internal)
            ));
        }
        if !head_gaps.is_empty() {
            spots.extend(format_gap_lines(&head_gaps));
        }
        let unanalysed = r["limits"]["unanalysed"].as_array().map_or(0, Vec::len);
        if unanalysed > 0 {
            spots.push(format!(
                "~ {unanalysed} file{} not analysed",
                if unanalysed == 1 { "" } else { "s" }
            ));
        }
        if let Some(warnings) = r["limits"]["warnings"].as_array()
            && !warnings.is_empty()
        {
            spots.push(format_warning_spot(warnings));
        }
    }
    if let Some(c) = crap
        && crap_measured == 0
    {
        let uncovered = c["supportedUncoveredCount"].as_u64().unwrap_or(0);
        let unsupported = c["unsupportedCount"].as_u64().unwrap_or(0);
        if uncovered > 0 {
            spots.push(format!(
                "~ CRAP: {uncovered} file{} uncovered",
                if uncovered == 1 { "" } else { "s" }
            ));
        } else if unsupported > 0 {
            spots.push(format!("~ CRAP: {unsupported} unsupported lang"));
        } else if c["excludedCount"].as_u64().unwrap_or(0) > 0 && c["pythonWithoutCoverage"] == true
        {
            spots.push("~ CRAP: no coverage data".to_string());
        }
    }
    if !skipped_names.is_empty() {
        spots.push(format!(
            "~ {} skipped ({})",
            skipped_names.len(),
            skipped_names.join(", ")
        ));
    }
    if record["configChanged"] == true {
        spots.push("! config changed (.peekumi.json)".to_string());
    }
    if let Some(dyn_files) = record["dynamicImportFiles"].as_array()
        && !dyn_files.is_empty()
    {
        let first = dyn_files[0].as_str().unwrap_or("");
        let extra = if dyn_files.len() > 1 {
            format!(" +{}", dyn_files.len() - 1)
        } else {
            String::new()
        };
        spots.push(format!(
            "! dynamic import: {}",
            truncate_chars(&format!("{first}{extra}"), 18)
        ));
    }
    if let Some(tests) = record["tamper"]["tests"].as_array()
        && !tests.is_empty()
    {
        let first = tests[0].as_str().unwrap_or("");
        let extra = if tests.len() > 1 {
            format!(" +{}", tests.len() - 1)
        } else {
            String::new()
        };
        spots.push(format!("! tests edited: {first}{extra}"));
    }
    if let Some(ci) = record["tamper"]["ci"].as_array()
        && !ci.is_empty()
    {
        let first = ci[0].as_str().unwrap_or("");
        let extra = if ci.len() > 1 {
            format!(" +{}", ci.len() - 1)
        } else {
            String::new()
        };
        spots.push(format!("! CI edited: {first}{extra}"));
    }
    if v_state != "passed"
        && let Some(inline) = record["inlineTestFiles"].as_array()
        && !inline.is_empty()
    {
        spots.push(format!(
            "~ inline rust tests: {} file{}",
            inline.len(),
            if inline.len() == 1 { "" } else { "s" }
        ));
    }

    if blocking_review_pending > 0 {
        spots.push(format!(
            "! {blocking_review_pending} blocking review{} pending",
            if blocking_review_pending == 1 {
                ""
            } else {
                "s"
            }
        ));
    }
    if advisory_review_pending > 0 {
        spots.push(format!(
            "~ {advisory_review_pending} agent review{} pending",
            if advisory_review_pending == 1 {
                ""
            } else {
                "s"
            }
        ));
    }
    let any_external_review = reviews
        .iter()
        .any(|r| r["status"] == "reviewed" && r["source"].as_str() != Some("independent"));
    if any_external_review {
        spots.push("~ review recorded externally".to_string());
    }

    lines.push(String::new());
    lines.push("BLIND SPOTS".to_string());
    if spots.is_empty() {
        lines.push("✓ none detected".to_string());
    } else {
        lines.extend(spots);
    }

    if let Some(id) = record["id"].as_str().filter(|s| !s.is_empty()) {
        lines.push(String::new());
        lines.push(format!("receipt: {id}"));
    }

    lines.join("\n")
}

/// Concise, mobile-first verification receipt suitable for agent replies and terminal output.
pub fn format_verify_report(record: &Value) -> String {
    format_receipt(record, None)
}

/// Concise, mobile-first static dependency rule summary.
pub fn format_rules_report(result: &Value) -> String {
    let config_state = result["configState"].as_str().unwrap_or("");
    let rule_count = rule_count_of(result);
    let added = result["added"].as_array().map_or(0, Vec::len);
    let unanalysed = result["limits"]["unanalysed"]
        .as_array()
        .map_or(0, Vec::len);
    let head_gaps = result["limits"]["gaps"]["head"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let warnings = result["limits"]["warnings"]
        .as_array()
        .cloned()
        .unwrap_or_default();

    let badge = if added > 0 {
        "✗ FAIL"
    } else if config_state == "invalid" {
        "! INVALID"
    } else if config_state == "not configured" {
        "~ NONE"
    } else if !head_gaps.is_empty() {
        "! DEGRADED"
    } else {
        "✓ PASS"
    };
    let mut lines = vec![format!("PEEKUMI RULES  {badge}")];
    if config_state == "not configured" {
        lines.push("none configured".to_string());
    } else if config_state == "invalid" {
        if let Some(reason) = result["reason"].as_str().filter(|s| !s.is_empty()) {
            lines.push(truncate_chars(reason, 36));
        }
    } else {
        lines.push(format!(
            "{rule_count} rule{} · {added} break{}",
            if rule_count == 1 { "" } else { "s" },
            if added == 1 { "" } else { "s" }
        ));
    }
    if let Some(breaks) = result["added"].as_array()
        && !breaks.is_empty()
    {
        lines.push(String::new());
        for b in breaks.iter().take(10) {
            lines.push(b["source"]["path"].as_str().unwrap_or("").to_string());
            lines.push(format!(
                "  └─({})─✗▶ {}",
                b["kind"].as_str().unwrap_or("uses"),
                b["target"]["path"].as_str().unwrap_or(""),
            ));
            lines.push(format!(
                "     rule: {}",
                b["rule"].as_str().unwrap_or("rule")
            ));
        }
    }

    let mut spots = Vec::new();
    let added_internal = result["limits"]["addedInternalUnresolved"]
        .as_u64()
        .unwrap_or(0);
    if added_internal > 0 {
        spots.push(format!(
            "~ +{} unresolved in diff",
            format_comma(added_internal)
        ));
    }
    if !head_gaps.is_empty() {
        spots.extend(format_gap_lines(&head_gaps));
    }
    if unanalysed > 0 {
        spots.push(format!(
            "~ {unanalysed} file{} not analysed",
            if unanalysed == 1 { "" } else { "s" }
        ));
    }
    if !warnings.is_empty() {
        spots.push(format_warning_spot(&warnings));
    }

    lines.push(String::new());
    lines.push("BLIND SPOTS".to_string());
    if spots.is_empty() {
        lines.push("✓ none detected".to_string());
    } else {
        lines.extend(spots);
    }
    lines.join("\n")
}

/// MCP tool definitions exposed by `peekumi mcp`.
pub fn mcp_tools() -> Value {
    let mut tools = json!([
        {
            "name": "verify_all",
            "description": "Run Peekumi OS-sandboxed verification checks, diff secret scanning, static dependency rules, and CRAP risk in one call against uncommitted working-tree edits (default) or start..head. Returns a compact mobile-first visual receipt first (quote it verbatim to the user) plus structured JSON. On failure or degraded analysis, diagnose and fix the root cause (never patch symptoms or weaken tests/.peekumi.json) and clearly inform the user in your final reply if the root-cause fix required a broader change.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "start": {"type": "string"},
                    "head": {"type": "string"},
                    "working_tree": {"type": "boolean"},
                    "prepare": {"type": "boolean"},
                    "run_reviews": {"type": "boolean", "description": "Execute matched reviews[] via Peekumi's independent zero-tool read-only reviewer. Defaults to true."},
                    "config_ref": {"type": "string"}
                },
                "additionalProperties": false
            }
        },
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
                    "run_reviews": {"type": "boolean", "description": "Execute matched reviews[] via Peekumi's independent zero-tool read-only reviewer. Defaults to true."},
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
            "description": "Validate a proposed sandboxed verification check against Peekumi's strict check schema (rejects unsafe env vars, path traversal, or duplicate IDs) without editing .peekumi.json. Supports optional `layer` tag (tests, lint, typecheck, security, architecture, custom) and `PEEKUMI_SIGNAL:` stdout summaries. Saves a pending proposal for explicit owner confirmation.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "name": {"type": "string"},
                    "layer": {"type": "string", "description": "Optional check layer slug (e.g. tests, lint, typecheck, security, architecture, custom)."},
                    "command": {"type": "array", "items": {"type": "string"}, "minItems": 1},
                    "paths": {"type": "array", "items": {"type": "string"}},
                    "timeout_seconds": {"type": "integer", "minimum": 1, "maximum": 1800},
                    "expect": {"type": "string", "enum": ["pass", "fail"]},
                    "cwd": {"type": "string"},
                    "coverage": {"type": "string"},
                    "loopback": {"type": "boolean", "description": "Optional offline localhost-only opt-in (default false) for local server + headless browser E2E checks; external internet stays denied."},
                    "artifacts": {"type": "array", "items": {"type": "string"}},
                    "env": {"type": "object"},
                    "reason": {"type": "string"}
                },
                "required": ["id", "command"],
                "additionalProperties": false
            }
        },
        {
            "name": "propose_review",
            "description": "Validate a proposed scoped semantic agent review layer (`reviews` in .peekumi.json) without editing .peekumi.json. Rejects checks that deterministic tools (formatters, linters, typecheckers, static rules[], built-in SECRETS) already cover. Use only for semantic checks static tools cannot prove, scoped by `paths`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "string"},
                    "name": {"type": "string"},
                    "prompt": {"type": "string", "description": "What an independent read-only reviewer should check on matching changed files."},
                    "paths": {"type": "array", "items": {"type": "string"}, "description": "Optional path globs that trigger this review layer."},
                    "mode": {"type": "string", "enum": ["advisory", "blocking"], "description": "advisory (default) or blocking."},
                    "probe": {"oneOf": [{"type": "boolean"}, {"type": "string", "enum": ["off", "optional", "required"]}], "description": "Defaults to true (optional offline sandbox probes, max 4). Set \"required\" to require a server-verified failing sandbox probe to fail, or false to opt out (read-only)."},
                    "reason": {"type": "string"}
                },
                "required": ["id", "prompt"],
                "additionalProperties": false
            }
        },
        {
            "name": "record_review",
            "description": "Attach an independent read-only agent review verdict (pass, warn, or fail) with exact file:line citations onto a persisted verification receipt. Always run semantic reviews in a fresh read-only reviewer context separate from the author.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "receipt_id": {"type": "string", "description": "Receipt ID (defaults to latest receipt if omitted)."},
                    "review_id": {"type": "string", "description": "ID of the configured review layer."},
                    "verdict": {"type": "string", "enum": ["pass", "warn", "fail"]},
                    "summary": {"type": "string"},
                    "reviewer": {"type": "string", "description": "Label of the independent reviewer/model."},
                    "findings": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "properties": {
                                "path": {"type": "string"},
                                "line": {"type": "integer", "minimum": 1},
                                "message": {"type": "string"}
                            },
                            "required": ["path", "message"]
                        }
                    }
                },
                "required": ["review_id", "verdict"],
                "additionalProperties": false
            }
        },
        {
            "name": "list_proposals",
            "description": "List pending rule, check, and review-layer proposals awaiting owner confirmation.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "crap_scores",
            "description": "Compute before/after CRAP risk scores for Python, JS/TS, and Rust functions from sandboxed LCOV coverage recorded for the compared commits (explicitly lists uncovered or unsupported files).",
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
            "description": "Read-only static code graph and source inspection (overview, compare, relationships, search, cycles, read_file). Never executes repository code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["overview", "compare", "relationships", "search", "cycles", "read_file"]},
                    "path": {"type": "string"},
                    "query": {"type": "string"},
                    "start_line": {"type": "integer", "minimum": 1},
                    "end_line": {"type": "integer", "minimum": 1},
                    "start": {"type": "string"},
                    "head": {"type": "string"},
                    "working_tree": {"type": "boolean"}
                },
                "required": ["action"],
                "additionalProperties": false
            }
        },
        {
            "name": "scan_repo",
            "description": "Read-only scan of the repository stack, manifests, CI workflows, existing Peekumi setup status, and a validated starter .peekumi.json candidate. Never executes repository code or writes files.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "head": {"type": "string"}
                },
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
    ]);
    if let Some(arr) = tools.as_array_mut() {
        for tool in arr {
            if let Some(props) = tool["inputSchema"]["properties"].as_object_mut() {
                props.insert(
                    "repo".to_string(),
                    json!({
                        "type": "string",
                        "description": "Optional path to the target Git repository (overrides the MCP server working directory for global installs)."
                    }),
                );
            }
        }
    }
    tools
}

/// MCP prompt definitions exposed by `peekumi mcp` (`prompts/list` & `prompts/get`).
pub fn mcp_prompts() -> Value {
    let mut prompts = json!([
        {
            "name": "audit-architecture",
            "description": "Agent-driven architectural rule discovery with optional user input. Uses Peekumi's 8 engineering principles (layering, acyclic core, dependency inversion, open-closed adapter contracts, encapsulation, test isolation) to propose high-value anti-rot rules.",
            "arguments": [
                {
                    "name": "focus",
                    "description": "Optional user boundaries or architectural areas to emphasize (e.g. 'adapters must never be called directly').",
                    "required": false
                }
            ]
        },
        {
            "name": "setup-verification",
            "description": "Agent-driven onboarding for a repository: inspects manifests, CI workflows, linters, formatters, typecheckers, tests, LCOV coverage (CRAP), newTests fail-to-pass, and architecture rules so the user does not configure .peekumi.json by hand.",
            "arguments": [
                {
                    "name": "goal",
                    "description": "Optional user preferences or extra guardrails to include on init.",
                    "required": false
                }
            ]
        },
        {
            "name": "add-check-layer",
            "description": "Design and plug in a custom verification layer — either a deterministic sandboxed tool/script (with layer tag and PEEKUMI_SIGNAL: output) or a scoped semantic agent review layer (reviews[]).",
            "arguments": [
                {
                    "name": "goal",
                    "description": "What the new check layer should catch (e.g. 'plug in semgrep', 'block raw SQL outside db/', or 'review API endpoints for auth').",
                    "required": true
                },
                {
                    "name": "kind",
                    "description": "Optional: 'deterministic' (sandboxed tool/script) or 'review' (scoped semantic agent review).",
                    "required": false
                }
            ]
        }
    ]);
    if let Some(arr) = prompts.as_array_mut() {
        for p in arr {
            if let Some(args) = p["arguments"].as_array_mut() {
                args.push(json!({
                    "name": "repo",
                    "description": "Optional path to the target Git repository (overrides the MCP server working directory).",
                    "required": false
                }));
            }
        }
    }
    prompts
}

impl Harness {
    /// Returns a harness bound to `args["repo"]` when specified (for global MCP installs),
    /// otherwise clones `self`.
    fn for_args(&self, args: &Value) -> Result<Self> {
        let Some(repo_arg) = args["repo"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return Ok(self.clone());
        };
        let repo = Path::new(repo_arg)
            .canonicalize()
            .with_context(|| format!("Cannot open repository directory \"{repo_arg}\""))?;
        let state = repo.join(".peekumi");
        std::fs::create_dir_all(&state)?;
        Ok(Self {
            repo,
            state,
            parser_root: self.parser_root.clone(),
            python: self.python.clone(),
            node: self.node.clone(),
            lookup_scope: None,
            probe_enabled: false,
            probe_budget: std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            probe_log: None,
        })
    }
    /// Renders one live MCP prompt (`audit-architecture`, `setup-verification`, or `add-check-layer`)
    /// hydrated with read-only context from the current repository.
    pub fn get_mcp_prompt(&self, name: &str, args: &Value) -> Result<Value> {
        let principles_text = crate::audit::PRINCIPLES
            .iter()
            .map(|(k, v)| format!("- **{k}**: {v}"))
            .collect::<Vec<_>>()
            .join("\n");
        let existing_cfg = std::fs::read_to_string(self.repo.join(".peekumi.json"))
            .unwrap_or_else(|_| "(no .peekumi.json yet)".to_string());

        match name {
            "audit-architecture" => {
                let focus = args["focus"].as_str().unwrap_or("").trim();
                let cycles = self
                    .graph_lookup(&json!({ "action": "cycles" }))
                    .ok()
                    .and_then(|v| serde_json::to_string_pretty(&v).ok())
                    .unwrap_or_else(|| "{}".to_string());
                let focus_block = if focus.is_empty() {
                    "First ask the user (briefly, 1-2 questions) if there are specific boundaries, adapters, or invariants they want protected — or proceed right away if they asked you to propose a full set.".to_string()
                } else {
                    format!("User focus to prioritize: {focus}")
                };
                let text = format!(
                    "You are auditing this repository's architecture to propose Peekumi dependency rules that prevent codebase rot.\n\n\
                     {focus_block}\n\n\
                     ## Engineering principles\n\
                     {principles_text}\n\n\
                     ## How to run the audit\n\
                     1. Use `graph_lookup` (`overview`, `relationships`, `cycles`) and read READMEs/entry points to understand the real design intent — NEVER blindly mirror existing imports, because existing code may already contain mistakes (e.g. callers reaching directly into concrete adapters instead of the adapter contract).\n\
                     2. Keep rules high-signal and anti-pedantic: propose only rules that stop realistic, costly mistakes (layer violations, circular core deps, bypassing adapter interfaces, product importing tests/scripts, cross-feature coupling). Skip trivial rules.\n\
                     3. Use Peekumi's three rule forms (`from`+`to`, `from`+`only`, `layers`) with `kinds` from `imports`, `calls`, `implements`, `inherits`.\n\
                     4. Call `propose_rule` for EACH candidate rule so Peekumi trials it against the real static graph, counts current breaks/unresolved links, and rejects duplicates or already-covered rules.\n\
                     5. Present the surviving proposals in plain English (principle, what mistake it stops, any current breaks + root-cause fix cost) and ask the owner which ones to commit to `.peekumi.json`.\n\n\
                     ## Current .peekumi.json\n\
                     ```json\n{existing_cfg}\n```\n\n\
                     ## Current dependency cycles\n\
                     ```json\n{cycles}\n```"
                );
                Ok(json!({
                    "description": "Agent-driven architectural rule audit grounded in Peekumi's 8 principles.",
                    "messages": [{ "role": "user", "content": { "type": "text", "text": text } }],
                }))
            }
            "setup-verification" => {
                let goal = args["goal"].as_str().unwrap_or("").trim();
                let scan = self
                    .scan_repo(&json!({}))
                    .ok()
                    .and_then(|v| serde_json::to_string_pretty(&v).ok())
                    .unwrap_or_else(|| "{}".to_string());
                let goal_line = if goal.is_empty() {
                    String::new()
                } else {
                    format!("User preferences: {goal}\n\n")
                };
                let text = format!(
                    "You are proactively setting up complete Peekumi verification for this repository so the user does not have to configure checks by hand.\n\n\
                     {goal_line}\
                     ## Step-by-step setup (batteries-included by default)\n\
                     1. Review the repository scan below, existing `.peekumi.json` (if upgrading), manifests, and CI workflows (`.github/workflows/*`, `package.json`, `pyproject.toml`, `Cargo.toml`, `Makefile`).\n\
                     2. Enable ALL applicable offline-sandbox-safe layers in one pass (let the owner opt out rather than asking them to remember each layer):\n\
                        - `checks.prepare`: cache offline dependencies (`node_modules`, `cargo vendor`, Python venv) keyed by lockfiles (`cacheKey`).\n\
                        - `checks.items`: formatting, linting, typechecking, unit tests, and security/static tools already used in the repo. Tag each item with `layer` (`lint`, `typecheck`, `tests`, `e2e`, `security`, `architecture`, `custom`).\n\
                        - Enable LCOV `coverage` on test checks where supported (Python `pytest --cov`, Node `--experimental-test-coverage --test-reporter=lcov`, Vitest/Jest lcov, Rust llvm-cov) so CRAP risk works automatically.\n\
                        - Configure `checks.newTests` (`{{files}}`, optional `paths`, optional `loopback: true` for offline browser/localhost E2E fail-to-pass).\n\
                        - If Playwright or local HTTP E2E tests exist, add a scoped `e2e` check with `loopback: true` and `artifacts` (still zero internet).\n\
                        - Exclude checks requiring live external DBs/Docker/internet and explain why clearly.\n\
                     3. Run the 8-principle architecture rule audit (trial candidates with `propose_rule`) so `.peekumi.json` starts with meaningful anti-rot rules, not an empty `rules: []`.\n\
                     4. Wire scoped `reviews[]` by default (`security-auth` blocking on `api/**`/`auth/**`/`routes/**`/`backend/**` if present; `test-intent` advisory on `test/**`/`tests/**`). Note that `probe` defaults to enabled (offline sandbox repro probes); use `\"probe\": \"required\"` for high-stakes blocking gates or `\"probe\": false` to opt out.\n\
                     5. Present the proposed `.peekumi.json` (highlighting anything enabled by default so the owner can opt out) for explicit owner confirmation & commit, then run `peekumi verify --prepare` (if `prepare` exists) and `verify_all`.\n\n\
                     ## Repository scan\n\
                     ```json\n{scan}\n```"
                );
                Ok(json!({
                    "description": "Proactive agent-driven verification and architecture setup.",
                    "messages": [{ "role": "user", "content": { "type": "text", "text": text } }],
                }))
            }
            "add-check-layer" => {
                let goal = args["goal"]
                    .as_str()
                    .filter(|s| !s.trim().is_empty())
                    .context("add-check-layer requires a non-empty `goal` argument")?;
                let kind = args["kind"].as_str().unwrap_or("auto");
                let text = format!(
                    "The user wants to add a custom Peekumi check layer for: **{goal}** (requested kind: `{kind}`).\n\n\
                     ## Choose the right layer honestly\n\
                     - **Deterministic check (`checks.items`)** — use whenever a CLI tool (`semgrep`, `knip`, `gitleaks`, `sqlfluff`, `cargo-audit`, `ruff`, `eslint`) or a small zero-dep AST/regex script (like `scripts/checks/<name>.mjs` or `.py`) can check it reproducibly inside Peekumi's offline OS sandbox.\n\
                       - Tag it with `layer` (e.g. `security`, `architecture`, `lint`, `custom`).\n\
                       - Print one concise summary line `PEEKUMI_SIGNAL: <short outcome>` (e.g. `PEEKUMI_SIGNAL: 0 raw queries`) so Peekumi's visual receipt renders it natively.\n\
                       - Validate it via `propose_check`, and verify it catches a real failing example and passes on clean code.\n\
                     - **Scoped semantic agent review (`reviews`)** — use ONLY when the check requires human/LLM judgment that static code analysis cannot prove (e.g. missing authorization logic, zero-downtime DB migration safety, race conditions, UX copy invariants).\n\
                       - Scope it tightly with `paths` globs so it only runs when relevant files change.\n\
                       - Require exact `file:line` citations in `prompt`, and set `mode` (`advisory` or `blocking`).\n\
                       - Validate it via `propose_review` (never mix probabilistic reviews into deterministic `checks.items`).\n\n\
                     Present the validated snippet in plain English for owner confirmation and commit.\n\n\
                     ## Current .peekumi.json\n\
                     ```json\n{existing_cfg}\n```"
                );
                Ok(json!({
                    "description": "Design and plug in a deterministic tool/script check or scoped semantic review layer.",
                    "messages": [{ "role": "user", "content": { "type": "text", "text": text } }],
                }))
            }
            other => bail!("Unknown MCP prompt \"{other}\""),
        }
    }
}

/// Handles one MCP JSON-RPC 2.0 request object against `harness`.
/// Returns `None` for JSON-RPC notifications (messages without an `id`).
pub fn handle_mcp_request(harness: &Harness, request: &Value) -> Option<Value> {
    let id = request.get("id")?.clone();
    let method = request["method"].as_str().unwrap_or("");
    let result: Result<Value> = match method {
        "initialize" => Ok(json!({
            "protocolVersion": "2024-11-05",
            "capabilities": { "tools": {}, "prompts": {} },
            "serverInfo": {
                "name": "peekumi-harness",
                "version": env!("CARGO_PKG_VERSION"),
            },
        })),
        "ping" => Ok(json!({})),
        "tools/list" => {
            let tools = if harness.lookup_scope.is_some() {
                let mut only: Vec<Value> = mcp_tools()
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|t| t["name"] == "graph_lookup")
                    .collect();
                if harness.probe_enabled {
                    only.push(json!({
                        "name": "run_sandbox_probe",
                        "description": "Execute a throwaway verification command or script inside Peekumi's offline OS sandbox (Seatbelt/bwrap) against the archived head snapshot. No network, no .git, no host checkout writes, read-only cache, max 4 probes per review, 60s max timeout.",
                        "inputSchema": {
                            "type": "object",
                            "properties": {
                                "command": {
                                    "type": "array",
                                    "items": { "type": "string" },
                                    "minItems": 1,
                                    "maxItems": 32,
                                    "description": "Argv array to execute (use `{script}` placeholder when supplying `script`)."
                                },
                                "script": {
                                    "type": "string",
                                    "description": "Optional throwaway script written to sandbox $TMPDIR/probe_script (<= 32 KiB)."
                                },
                                "timeout_seconds": {
                                    "type": "integer",
                                    "minimum": 1,
                                    "maximum": 60
                                }
                            },
                            "required": ["command"],
                            "additionalProperties": false
                        }
                    }));
                }
                Value::Array(only)
            } else {
                mcp_tools()
            };
            Ok(json!({ "tools": tools }))
        }
        "prompts/list" => {
            if harness.lookup_scope.is_some() {
                Ok(json!({ "prompts": [] }))
            } else {
                Ok(json!({ "prompts": mcp_prompts() }))
            }
        }
        "prompts/get" => {
            if harness.lookup_scope.is_some() {
                Err(anyhow::anyhow!(
                    "Prompts are disabled in read-only lookup mode"
                ))
            } else {
                let name = request["params"]["name"].as_str().unwrap_or("");
                let empty = json!({});
                let args = if request["params"]["arguments"].is_object() {
                    &request["params"]["arguments"]
                } else {
                    &empty
                };
                harness
                    .for_args(args)
                    .and_then(|target| target.get_mcp_prompt(name, args))
            }
        }
        "tools/call" => {
            let name = request["params"]["name"].as_str().unwrap_or("");
            let args = &request["params"]["arguments"];
            let empty = json!({});
            let args = if args.is_object() { args } else { &empty };
            let outcome = if let Some((ref pinned_start, ref pinned_head)) = harness.lookup_scope {
                match name {
                    "graph_lookup" => {
                        let mut scoped = args.clone();
                        if let Some(obj) = scoped.as_object_mut() {
                            obj.remove("repo");
                            obj.insert("start".into(), json!(pinned_start));
                            obj.insert("head".into(), json!(pinned_head));
                            obj.insert("working_tree".into(), json!(false));
                        }
                        harness.graph_lookup(&scoped)
                    }
                    "run_sandbox_probe" if harness.probe_enabled => {
                        const MAX_PROBES_PER_REVIEW: usize = 4;
                        let used = harness
                            .probe_budget
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if used >= MAX_PROBES_PER_REVIEW {
                            Err(anyhow::anyhow!(
                                "Sandbox probe budget exceeded (max {MAX_PROBES_PER_REVIEW} probes per review)"
                            ))
                        } else {
                            args["command"]
                                .as_array()
                                .context("run_sandbox_probe requires a non-empty command array")
                                .and_then(|arr| {
                                    arr.iter()
                                        .map(|v| {
                                            v.as_str()
                                                .map(String::from)
                                                .context("Each command argument must be a string")
                                        })
                                        .collect::<Result<Vec<String>>>()
                                })
                                .and_then(|command| {
                                    let script = args["script"].as_str();
                                    let timeout = args["timeout_seconds"].as_u64().unwrap_or(30);
                                    let res = verify::run_probe_in_sandbox(
                                        &harness.repo,
                                        &harness.state,
                                        pinned_start,
                                        pinned_head,
                                        &command,
                                        script,
                                        timeout,
                                    )?;
                                    if let Some(ref log_path) = harness.probe_log
                                        && let Ok(mut file) = std::fs::OpenOptions::new()
                                            .create(true)
                                            .append(true)
                                            .open(log_path)
                                    {
                                        let output_excerpt: String = res["output"]
                                            .as_str()
                                            .unwrap_or("")
                                            .lines()
                                            .rev()
                                            .find(|l| !l.trim().is_empty())
                                            .unwrap_or("")
                                            .trim()
                                            .chars()
                                            .take(100)
                                            .collect();
                                        let entry = json!({
                                            "command": command,
                                            "usedScript": script.is_some(),
                                            "observed": res["observed"],
                                            "exitCode": res["exitCode"],
                                            "outputExcerpt": output_excerpt,
                                        });
                                        let _ = writeln!(file, "{entry}");
                                    }
                                    Ok(res)
                                })
                        }
                    }
                    _ => Err(anyhow::anyhow!(
                        "Tool \"{name}\" is disabled in read-only lookup mode"
                    )),
                }
            } else {
                harness.for_args(args).and_then(|target| match name {
                    "verify_all" => target.hook_gate(args),
                    "verify_changes" => target.verify_changes(args),
                    "check_rules" => target.check_rules(args),
                    "propose_rule" => target.propose_rule(args),
                    "propose_check" => target.propose_check(args),
                    "propose_review" => target.propose_review(args),
                    "record_review" => target.record_review(args),
                    "list_proposals" => target.list_proposals(),
                    "crap_scores" => target.crap_scores(args),
                    "graph_lookup" => target.graph_lookup(args),
                    "scan_repo" => target.scan_repo(args),
                    "verification_history" => target.verification_history(args),
                    _ => Err(anyhow::anyhow!("Unknown tool \"{name}\"")),
                })
            };
            Ok(match outcome {
                Ok(value) => {
                    let json_text =
                        serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                    let mut content = Vec::new();
                    if matches!(
                        name,
                        "verify_all" | "verify_changes" | "check_rules" | "record_review"
                    ) && let Some(report) = value["report"].as_str()
                        && !report.is_empty()
                    {
                        content.push(json!({ "type": "text", "text": report }));
                    }
                    content.push(json!({ "type": "text", "text": json_text }));
                    json!({ "content": content })
                }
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
    /// Pin MCP server strictly to read-only `graph_lookup` on `start..head` (internal reviewer mode).
    #[arg(long, hide = true)]
    read_only_start: Option<String>,
    /// Pin MCP server strictly to read-only `graph_lookup` on `start..head` (internal reviewer mode).
    #[arg(long, hide = true)]
    read_only_head: Option<String>,
    /// Also expose `run_sandbox_probe` (offline Seatbelt/bwrap, max 4 probes) in read-only mode.
    #[arg(long, hide = true)]
    allow_probe: bool,
    /// Server-side JSONL log path recording real `run_sandbox_probe` runs (used with `--allow-probe`).
    #[arg(long, hide = true)]
    probe_log: Option<PathBuf>,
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
    /// Skip running matched scoped agent reviews automatically.
    #[arg(long)]
    no_reviews: bool,
    #[arg(long)]
    config_ref: Option<String>,
    #[arg(long)]
    json: bool,
    /// Emit Claude Code native Stop hook JSON (`systemMessage` on pass, `decision: "block"` on fail/blocked).
    #[arg(long)]
    claude_stop: bool,
    #[arg(long, default_value = ".peekumi")]
    state_dir: PathBuf,
}

#[derive(Parser, Debug)]
#[command(
    name = "peekumi receipt",
    about = "Display a persisted verification receipt (latest by default, or by receipt ID)"
)]
struct ReceiptCli {
    /// Optional receipt ID (for example `v7a9c12e4f81a2b`). Defaults to the latest receipt.
    id: Option<String>,
    /// Repository directory (defaults to the current working directory).
    #[arg(long, default_value = ".")]
    dir: PathBuf,
    /// Include full raw output for failed checks.
    #[arg(long)]
    full: bool,
    /// Print the raw JSON receipt.
    #[arg(long)]
    json: bool,
    #[arg(long, default_value = ".peekumi")]
    state_dir: PathBuf,
}

#[derive(Parser, Debug)]
#[command(
    name = "peekumi init",
    about = "Bootstrap .peekumi.json, .gitignore, .mcp.json, and optional agent hooks for a repository"
)]
struct InitCli {
    #[arg(default_value = ".")]
    directory: PathBuf,
    /// Preview what would be created without writing any files.
    #[arg(long)]
    dry_run: bool,
    /// Also add a Claude Code Stop hook (`peekumi hook .`) in `.claude/settings.json`.
    #[arg(long)]
    hook: bool,
    /// Also write a Cursor verification rule in `.cursor/rules/peekumi.mdc`.
    #[arg(long)]
    cursor: bool,
    /// Skip writing `.mcp.json`.
    #[arg(long)]
    no_mcp: bool,
    /// Overwrite existing `.peekumi.json` or MCP/hook entries.
    #[arg(long)]
    force: bool,
    /// Print the full init result as JSON.
    #[arg(long)]
    json: bool,
    #[arg(long, default_value = ".peekumi")]
    state_dir: PathBuf,
}

/// Entry point for `peekumi init [directory] [--dry-run] [--hook] [--cursor] [--no-mcp] [--force] [--json]`.
pub fn init_cli(args: Vec<String>) -> ! {
    let opts = InitCli::parse_from(args);
    let init_opts = InitOptions {
        dry_run: opts.dry_run,
        hook: opts.hook,
        cursor: opts.cursor,
        no_mcp: opts.no_mcp,
        force: opts.force,
    };
    let outcome =
        Harness::open(&opts.directory, &opts.state_dir).and_then(|h| h.init_repo(&init_opts));
    match outcome {
        Ok(res) => {
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                println!(
                    "peekumi init: {}",
                    res["summary"].as_str().unwrap_or("Ready")
                );
                for a in res["actions"].as_array().into_iter().flatten() {
                    if let Some(s) = a.as_str() {
                        println!("  + {s}");
                    }
                }
                for s in res["skipped"].as_array().into_iter().flatten() {
                    if let Some(s) = s.as_str() {
                        println!("  · {s}");
                    }
                }
                if let Some(steps) = res["nextSteps"].as_array()
                    && !steps.is_empty()
                {
                    println!("\nNext:");
                    for step in steps {
                        if let Some(s) = step.as_str() {
                            println!("  - {s}");
                        }
                    }
                }
            }
            std::process::exit(0);
        }
        Err(e) => {
            if opts.json {
                println!("{}", json!({ "error": e.to_string() }));
            } else {
                eprintln!("peekumi init: {e}");
            }
            std::process::exit(2);
        }
    }
}

/// Entry point for `peekumi mcp [directory] [--state-dir <dir>]`.
pub fn mcp_cli(args: Vec<String>) -> ! {
    let opts = McpCli::parse_from(args);
    let code = match Harness::open(&opts.directory, &opts.state_dir).and_then(|mut h| {
        if let (Some(s), Some(e)) = (opts.read_only_start, opts.read_only_head) {
            h.lookup_scope = Some((s, e));
            h.probe_enabled = opts.allow_probe;
            if opts.allow_probe {
                h.probe_log = opts.probe_log;
            }
        }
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
            "run_reviews": !opts.no_reviews,
            "config_ref": opts.config_ref,
        }))
    });
    match outcome {
        Ok(res) => {
            let report = res["report"].as_str().unwrap_or("");
            let code = res["exitCode"].as_i64().unwrap_or(2) as i32;
            if opts.claude_stop {
                let payload = if code == 0 {
                    json!({ "systemMessage": report })
                } else {
                    json!({
                        "decision": "block",
                        "reason": format!("{report}\n\n{FIX_LOOP_GUIDANCE}"),
                    })
                };
                println!("{}", payload);
                std::process::exit(0);
            }
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                println!("{report}");
            }
            std::process::exit(code);
        }
        Err(e) => {
            if opts.claude_stop {
                println!(
                    "{}",
                    json!({ "decision": "block", "reason": format!("PEEKUMI  ! BLOCKED\n{e}") })
                );
                std::process::exit(0);
            }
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

/// Entry point for `peekumi receipt [id] [--dir <path>] [--full] [--json]`.
pub fn receipt_cli(args: Vec<String>) -> ! {
    let opts = ReceiptCli::parse_from(args);
    let outcome =
        Harness::open(&opts.dir, &opts.state_dir).and_then(|h| h.read_receipt(opts.id.as_deref()));
    match outcome {
        Ok(res) => {
            if opts.json {
                println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
            } else {
                println!("{}", res["report"].as_str().unwrap_or(""));
                if opts.full
                    && let Some(checks) = res["checks"].as_array()
                {
                    for c in checks {
                        if c["matched"] != true
                            && let Some(out) = c["output"].as_str()
                            && !out.trim().is_empty()
                        {
                            println!(
                                "\n--- {} output ---\n{}",
                                c["name"].as_str().unwrap_or(c["id"].as_str().unwrap_or("")),
                                out.trim()
                            );
                        }
                    }
                }
            }
            std::process::exit(0);
        }
        Err(e) => {
            if opts.json {
                println!("{}", json!({ "error": e.to_string() }));
            } else {
                eprintln!("peekumi receipt: {e}");
            }
            std::process::exit(1);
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

    #[test]
    fn format_receipt_shows_checks_rules_crap_and_blind_spots() {
        let record = json!({
            "id": "v1234567890abcd",
            "state": "passed",
            "start": "aaaaaaa000000000000000000000000000000000",
            "head": "bbbbbbb000000000000000000000000000000000",
            "headIsWorktree": true,
            "workingTreePaths": ["app/auth.py"],
            "configCommit": "aaaaaaa000000000000000000000000000000000",
            "sandbox": { "engine": "seatbelt" },
            "checks": [{
                "id": "unit",
                "name": "JS tests",
                "matched": true,
                "observed": "passed",
                "durationMs": 1200,
                "output": "18 passed"
            }],
            "rules": {
                "state": "limited",
                "configState": "evaluated",
                "ruleCount": 21,
                "addedCount": 0,
                "added": [],
                "limits": {
                    "unresolved": 11231,
                    "internalUnresolved": 110,
                    "addedInternalUnresolved": 4,
                    "externalUnresolved": 11121,
                    "unanalysed": [],
                    "warnings": []
                }
            },
            "reviews": [
                {
                    "id": "auth",
                    "name": "Auth",
                    "mode": "advisory",
                    "status": "reviewed",
                    "verdict": "warn",
                    "source": "independent",
                    "matchedPaths": ["app/auth.py"],
                    "findings": [{
                        "path": "app/auth.py",
                        "line": 12,
                        "message": "Missing tenant isolation check on admin export route"
                    }]
                }
            ],
            "crap": {
                "threshold": 30.0,
                "functionsMeasured": 2,
                "riskyCount": 1,
                "topRisky": [{ "path": "app/auth.py", "name": "login", "crap": 42.3 }],
                "excludedCount": 0,
                "pythonWithoutCoverage": false
            }
        });
        let text = format_receipt(&record, None);
        assert!(text.contains("PEEKUMI  ✓ PASS"), "{text}");
        assert!(text.contains("[████████████] 1/1 · 0 breaks"), "{text}");
        assert!(
            text.contains("RULES\n✓ 21 rules · 0 added breaks"),
            "{text}"
        );
        assert!(text.contains("CRAP RISK  (1 risky >=30)"), "{text}");
        assert!(text.contains("✗ app/auth.py::login  42.3"), "{text}");
        assert!(text.contains("AGENT REVIEWS (probabilistic)"), "{text}");
        assert!(
            text.contains("Missing tenant isolation check") && text.contains("admin export route"),
            "Finding should wrap cleanly without truncating away the defect: {text}"
        );
        assert!(text.contains("~ +4 unresolved in diff"), "{text}");
        assert!(!text.contains("external/stdlib"), "{text}");
        assert!(text.contains("receipt: v1234567890abcd"), "{text}");

        // Older persisted receipts without rules explicitly say "~ not checked"
        let legacy = json!({
            "id": "vlegacy",
            "state": "passed",
            "start": "aaaaaaa000000000000000000000000000000000",
            "head": "bbbbbbb000000000000000000000000000000000",
            "configCommit": "aaaaaaa000000000000000000000000000000000",
            "sandbox": { "engine": "seatbelt" },
            "checks": []
        });
        let legacy_text = format_receipt(&legacy, None);
        assert!(
            legacy_text.contains("RULES\n~ not checked"),
            "{legacy_text}"
        );

        // Inconclusive newTests render with neutral `~` and a plain-English hint, not `✗`
        let inc = json!({
            "id": "vinc",
            "state": "passed",
            "start": "aaaaaaa000000000000000000000000000000000",
            "head": "bbbbbbb000000000000000000000000000000000",
            "configCommit": "aaaaaaa000000000000000000000000000000000",
            "sandbox": { "engine": "seatbelt" },
            "checks": [{
                "id": "new-test-0",
                "name": "New test · tests/test_proactive_agent.py",
                "kind": "new_test",
                "file": "tests/test_proactive_agent.py",
                "matched": false,
                "observed": "inconclusive",
                "detail": "Compile/import/setup error on start overlay — not proof",
                "durationMs": 1200,
                "output": "ModuleNotFoundError: No module named 'app.api.intake'"
            }]
        });
        let inc_text = format_receipt(&inc, None);
        assert!(inc_text.contains("~ proactive_agent"), "{inc_text}");
        assert!(!inc_text.contains("✗ proactive_agent"), "{inc_text}");
        assert!(
            inc_text.contains("└ ModuleNotFoundError: No module"),
            "{inc_text}"
        );

        // Parser failures in scope must NEVER print a false-green PASS
        let degraded = json!({
            "id": "vdegraded",
            "state": "passed",
            "start": "aaaaaaa000000000000000000000000000000000",
            "head": "bbbbbbb000000000000000000000000000000000",
            "configCommit": "aaaaaaa000000000000000000000000000000000",
            "sandbox": { "engine": "seatbelt" },
            "checks": [],
            "rules": {
                "state": "limited",
                "configState": "evaluated",
                "ruleCount": 24,
                "addedCount": 0,
                "added": [],
                "limits": {
                    "unresolved": 0,
                    "unanalysed": [],
                    "warnings": ["Rule \"service-worker-standalone\" checked no relationship. Check its groups and kinds."],
                    "gaps": {
                        "start": [],
                        "head": [
                            {"path": "frontend/app.js", "reason": "TypeScript unavailable · file-level analysis"},
                            {"path": "frontend/ui.js", "reason": "TypeScript unavailable · file-level analysis"}
                        ]
                    }
                }
            }
        });
        let degraded_text = format_receipt(&degraded, None);
        assert!(
            degraded_text.contains("PEEKUMI  ! DEGRADED"),
            "{degraded_text}"
        );
        assert!(!degraded_text.contains("✓ PASS"), "{degraded_text}");
        assert!(
            degraded_text.contains("RULES  ! DEGRADED\n! 24 rules · 2 unparsed"),
            "{degraded_text}"
        );
        assert!(
            degraded_text.contains("! 2 files: TypeScript unavailable"),
            "{degraded_text}"
        );
        assert!(
            degraded_text.contains("~ rule warn: service-worker-"),
            "{degraded_text}"
        );
        assert_eq!(
            crate::process::resolve_executable("/nonexistent/python"),
            "/nonexistent/python"
        );

        // New-test labels show the actual test filename instead of identical "New test · te…"
        assert_eq!(
            short_check_name(&json!({
                "kind": "new_test",
                "file": "tests/test_auth.py",
                "name": "New test · tests/test_auth.py"
            })),
            "test_auth.py"
        );
        assert_eq!(
            short_check_name(&json!({
                "kind": "new_test",
                "file": "tests/test_transaction_sync.py",
                "name": "New test · tests/test_transaction_sync.py"
            })),
            "transaction_sy…"
        );
        assert_eq!(
            short_check_name(&json!({"name": "Python lint (ruff)"})),
            "Python lint"
        );
        assert_eq!(
            short_check_name(&json!({"name": "JS syntax check"})),
            "JS syntax check"
        );
    }

    #[test]
    fn read_only_mcp_locks_tools_and_revs_server_side() {
        let dir = tempfile::tempdir().unwrap();
        let mut h = Harness::open(dir.path(), Path::new(".peekumi")).unwrap();
        h.lookup_scope = Some(("aaaa".into(), "bbbb".into()));

        let list = handle_mcp_request(
            &h,
            &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {}}),
        )
        .unwrap();
        let names: Vec<&str> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(names, vec!["graph_lookup"]);

        let blocked_tool = handle_mcp_request(
            &h,
            &json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": { "name": "record_review", "arguments": { "review_id": "x", "verdict": "pass" } }
            }),
        )
        .unwrap();
        assert_eq!(blocked_tool["result"]["isError"], true);
        assert!(
            blocked_tool["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("disabled in read-only lookup mode")
        );

        let prompts = handle_mcp_request(
            &h,
            &json!({"jsonrpc": "2.0", "id": 3, "method": "prompts/list", "params": {}}),
        )
        .unwrap();
        assert_eq!(prompts["result"]["prompts"].as_array().unwrap().len(), 0);

        // Probe disabled by default in read-only mode
        let blocked_probe = handle_mcp_request(
            &h,
            &json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": { "name": "run_sandbox_probe", "arguments": { "command": ["true"] } }
            }),
        )
        .unwrap();
        assert_eq!(blocked_probe["result"]["isError"], true);

        // When probe_enabled is true, tools/list exposes both graph_lookup and run_sandbox_probe,
        // and the 5th probe is rejected by the hard budget cap.
        h.probe_enabled = true;
        let list_probe = handle_mcp_request(
            &h,
            &json!({"jsonrpc": "2.0", "id": 5, "method": "tools/list", "params": {}}),
        )
        .unwrap();
        let probe_names: Vec<&str> = list_probe["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|t| t["name"].as_str())
            .collect();
        assert_eq!(probe_names, vec!["graph_lookup", "run_sandbox_probe"]);

        h.probe_budget.store(4, std::sync::atomic::Ordering::SeqCst);
        let over_budget = handle_mcp_request(
            &h,
            &json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "run_sandbox_probe", "arguments": { "command": ["true"] } }
            }),
        )
        .unwrap();
        assert_eq!(over_budget["result"]["isError"], true);
        assert!(
            over_budget["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("budget exceeded")
        );
    }
}
