//! Proposed sandboxed checks for onboarding a repository, and deterministic stack scanning.
//!
//! When a repository has no `checks` section in `.peekumi.json` (or when the owner wants to add
//! checks), Peekumi first performs a fast read-only scan of tracked manifests, CI workflows,
//! test roots, and locally available runners (`scan_repository`) and builds a list of check
//! kinds with recommended ones preselected. When the owner confirms their chosen kinds, the Ask
//! agent reads the repository's manifests and CI workflows via read-only lookups in the
//! background and proposes offline sandbox-ready checks validated against [`crate::rules::parse_checks`].
//!
//! The last proposal is stored in `check-proposals.json` in the repository's private state
//! folder so mobile devices can leave and receive a notification when it finishes.
use crate::{App, agent_call::proposal_pass, rules};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

/// One change to the saved check proposal at a time.
static SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Shown when another Ask/audit/proposal job currently holds the Ask lock.
const BUSY: &str = "Another agent run is in progress: an Ask answer, a rule audit or a proposal. Peekumi starts this one when it ends.";

/// All supported check-kind identifiers, in display order.
const ALL_KINDS: [&str; 6] = [
    "unit_tests",
    "coverage_crap",
    "lint",
    "typecheck",
    "new_tests",
    "build",
];

fn file(app: &App) -> PathBuf {
    app.workflow.state.join("check-proposals.json")
}

fn load(app: &App) -> Value {
    std::fs::read(file(app))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}))
}

fn save(app: &App, state: &Value) -> Result<()> {
    let path = file(app);
    let partial = path.with_extension("partial");
    std::fs::write(&partial, serde_json::to_vec(state)?)?;
    std::fs::rename(partial, path)?;
    Ok(())
}

/// Runs read-only Git against `repo` with hooks disabled and returns trimmed UTF-8 stdout.
fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let mut full = vec![
        "--no-optional-locks",
        "--literal-pathspecs",
        "-c",
        "core.hooksPath=/dev/null",
        "-C",
    ];
    full.push(repo.to_str().context("Non-UTF-8 repository path")?);
    full.extend_from_slice(args);
    let out = crate::process::run("git", &full, None, vec![])?;
    Ok(String::from_utf8(out)?.trim().to_string())
}

/// Checks whether a tool binary is reachable on `PATH` without executing repository code.
fn tool_available(program: &str) -> bool {
    crate::process::run_for(
        program,
        &["--version"],
        None,
        vec![],
        std::time::Duration::from_secs(2),
    )
    .is_ok()
}

/// Inspects `.peekumi.json` / `.strata.json` at `commit` to report whether `checks` and `rules`
/// are already configured.
fn config_presence(repo: &Path, commit: &str) -> (Option<String>, bool, bool) {
    for name in rules::CONFIG_FILES {
        if let Ok(source) = git(repo, &["show", &format!("{commit}:{name}")])
            && let Ok(val) = serde_json::from_str::<Value>(&source)
        {
            let has_checks = val
                .get("checks")
                .filter(|v| !v.is_null())
                .is_some_and(|c| rules::parse_checks(c).is_ok());
            let has_rules = val
                .get("rules")
                .and_then(Value::as_array)
                .is_some_and(|r| !r.is_empty());
            return (Some(name.to_string()), has_checks, has_rules);
        }
    }
    (None, false, false)
}

/// Builds a deterministic stack summary and recommended check kinds from `paths` (tracked file
/// paths at `head`) and `available_tools`. Pure logic so tests can exercise it without Git.
fn summarize_paths(
    paths: &[String],
    available_tools: &[String],
    config_file: Option<String>,
    has_checks: bool,
    has_rules: bool,
) -> Value {
    let mut manifests: Vec<String> = vec![];
    let mut ci_files: Vec<String> = vec![];
    let mut test_files = 0usize;
    let mut has_python = false;
    let mut has_ts = false;
    let mut has_js = false;
    let mut has_rust = false;
    let mut has_go = false;
    let mut has_ruff_or_py_lint = false;
    let mut has_js_lint = false;
    let mut has_py_types = false;
    let mut has_ts_config = false;

    const MANIFEST_FILES: &[&str] = &[
        "pyproject.toml",
        "uv.lock",
        "poetry.lock",
        "requirements.txt",
        "setup.py",
        "package.json",
        "package-lock.json",
        "pnpm-lock.yaml",
        "yarn.lock",
        "Cargo.toml",
        "Cargo.lock",
        "go.mod",
        "Makefile",
        "pytest.ini",
        "ruff.toml",
        ".ruff.toml",
        "mypy.ini",
        "pyrightconfig.json",
        "tsconfig.json",
        "vitest.config.ts",
        "vitest.config.js",
        "vitest.config.mjs",
        "jest.config.js",
        "jest.config.ts",
        "eslint.config.js",
        "eslint.config.mjs",
        ".eslintrc.json",
        ".eslintrc.js",
        ".prettierrc.json",
        ".prettierrc",
    ];

    for path in paths {
        let name = path.rsplit('/').next().unwrap_or(path);
        let lower = path.to_ascii_lowercase();
        if path.ends_with(".py") {
            has_python = true;
        } else if path.ends_with(".ts") || path.ends_with(".tsx") {
            has_ts = true;
        } else if path.ends_with(".js") || path.ends_with(".mjs") || path.ends_with(".jsx") {
            has_js = true;
        } else if path.ends_with(".rs") {
            has_rust = true;
        } else if path.ends_with(".go") {
            has_go = true;
        }

        if MANIFEST_FILES.contains(&name) && manifests.len() < 40 {
            manifests.push(path.clone());
        }
        if (lower.starts_with(".github/workflows/")
            && (lower.ends_with(".yml") || lower.ends_with(".yaml")))
            || lower == ".gitlab-ci.yml"
        {
            ci_files.push(path.clone());
        }
        if lower.contains("/tests/")
            || lower.contains("/test/")
            || lower.starts_with("tests/")
            || lower.starts_with("test/")
            || name.starts_with("test_")
            || name.ends_with("_test.py")
            || name.ends_with("_test.go")
            || name.contains(".test.")
            || name.contains(".spec.")
        {
            test_files += 1;
        }
        if matches!(name, "ruff.toml" | ".ruff.toml" | "pyproject.toml") {
            has_ruff_or_py_lint = true;
        }
        if matches!(
            name,
            "eslint.config.js"
                | "eslint.config.mjs"
                | ".eslintrc.json"
                | ".eslintrc.js"
                | ".prettierrc.json"
                | ".prettierrc"
        ) {
            has_js_lint = true;
        }
        if matches!(name, "mypy.ini" | "pyrightconfig.json") {
            has_py_types = true;
        }
        if name == "tsconfig.json" {
            has_ts_config = true;
        }
    }

    let mut ecosystems: Vec<String> = vec![];
    if has_python {
        let py_m: Vec<&str> = manifests
            .iter()
            .filter(|m| {
                let n = m.rsplit('/').next().unwrap_or(m);
                matches!(n, "pyproject.toml" | "uv.lock" | "requirements.txt")
            })
            .take(2)
            .map(String::as_str)
            .collect();
        ecosystems.push(if py_m.is_empty() {
            "Python".into()
        } else {
            format!("Python ({})", py_m.join(", "))
        });
    }
    if has_ts || has_js {
        let label = if has_ts { "TypeScript" } else { "JavaScript" };
        let js_m: Vec<&str> = manifests
            .iter()
            .filter(|m| m.ends_with("package.json"))
            .take(2)
            .map(String::as_str)
            .collect();
        ecosystems.push(if js_m.is_empty() {
            label.into()
        } else {
            format!("{label} ({})", js_m.join(", "))
        });
    }
    if has_rust {
        ecosystems.push("Rust (Cargo.toml)".into());
    }
    if has_go {
        ecosystems.push("Go (go.mod)".into());
    }

    let mut summary_parts = ecosystems.clone();
    if !ci_files.is_empty() {
        summary_parts.push(format!(
            "{} CI workflow{}",
            ci_files.len(),
            if ci_files.len() == 1 { "" } else { "s" }
        ));
    }
    let summary = if summary_parts.is_empty() {
        "No standard test or build manifests detected yet.".to_string()
    } else if summary_parts.len() == 1 {
        format!("Found {}.", summary_parts[0])
    } else {
        let last = summary_parts.pop().unwrap();
        format!("Found {}, and {last}.", summary_parts.join(", "))
    };

    let mut test_hints: Vec<&str> = vec![];
    if has_python {
        test_hints.push("pytest");
    }
    if has_ts || has_js {
        test_hints.push("vitest / node test");
    }
    if has_rust {
        test_hints.push("cargo test");
    }
    if has_go {
        test_hints.push("go test");
    }
    let unit_detail = if test_hints.is_empty() {
        "Fast offline unit tests for changed code".to_string()
    } else {
        format!("Fast offline tests ({})", test_hints.join(", "))
    };

    let mut lint_hints: Vec<&str> = vec![];
    if has_python {
        lint_hints.push("ruff");
    }
    if has_ts || has_js {
        lint_hints.push("eslint / prettier");
    }
    if has_rust {
        lint_hints.push("cargo fmt / clippy");
    }
    let lint_detail = if lint_hints.is_empty() {
        "Static lint and formatting checks".to_string()
    } else {
        format!("Static lint and style checks ({})", lint_hints.join(", "))
    };

    let mut type_hints: Vec<&str> = vec![];
    if has_python {
        type_hints.push("mypy / pyright");
    }
    if has_ts {
        type_hints.push("tsc --noEmit");
    }
    if has_rust {
        type_hints.push("cargo check");
    }
    let type_detail = if type_hints.is_empty() {
        "Static type verification".to_string()
    } else {
        format!("Static type checks ({})", type_hints.join(", "))
    };

    let kinds = vec![
        json!({
            "id": "unit_tests",
            "label": "Unit tests",
            "detail": unit_detail,
            "recommended": test_files > 0 || !ecosystems.is_empty(),
        }),
        json!({
            "id": "coverage_crap",
            "label": "Test risk & coverage (CRAP)",
            "detail": if has_python {
                "Python coverage to flag complex, lightly tested functions"
            } else {
                "Currently measured for Python files only"
            },
            "recommended": has_python,
        }),
        json!({
            "id": "lint",
            "label": "Lint & formatting",
            "detail": lint_detail,
            "recommended": has_ruff_or_py_lint || has_js_lint || has_rust,
        }),
        json!({
            "id": "typecheck",
            "label": "Type checking",
            "detail": type_detail,
            "recommended": has_ts_config || has_ts || has_py_types || has_rust,
        }),
        json!({
            "id": "new_tests",
            "label": "Fail-to-pass on new tests",
            "detail": "Confirms newly added tests failed before the change",
            "recommended": false,
        }),
        json!({
            "id": "build",
            "label": "Production build",
            "detail": "Verifies full build output (slower)",
            "recommended": false,
        }),
    ];

    json!({
        "summary": summary,
        "ecosystems": ecosystems,
        "manifests": manifests,
        "ciFiles": ci_files,
        "testFiles": test_files,
        "tools": available_tools,
        "configFile": config_file,
        "hasChecks": has_checks,
        "hasRules": has_rules,
        "kinds": kinds,
    })
}

/// Fast read-only scan of the repository at `head` (no LLM, no repository code execution).
pub fn scan_repository(repo: &Path, head: &str) -> Result<Value> {
    let rev = if head.is_empty() { "HEAD" } else { head };
    let sha = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{rev}^{{commit}}"),
        ],
    )?;
    let tree = git(repo, &["ls-tree", "-r", "--name-only", &sha])?;
    let paths: Vec<String> = tree
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let available_tools: Vec<String> = ["python3", "pytest", "uv", "node", "npm", "cargo", "go"]
        .into_iter()
        .filter(|t| tool_available(t))
        .map(str::to_string)
        .collect();
    let (config_file, has_checks, has_rules) = config_presence(repo, &sha);
    let mut scan = summarize_paths(&paths, &available_tools, config_file, has_checks, has_rules);
    scan["head"] = json!(sha);
    Ok(scan)
}

/// Starts a background check proposal pass for `body.head` scoped to `body.kinds` with the Ask
/// agent `body.using`. Returns `{running: true}`, or `{busy}` if Ask's lock is held.
pub fn start(app: Arc<App>, body: Value) -> Result<Value> {
    let head = body["head"].as_str().unwrap_or("").to_string();
    ensure!(!head.is_empty(), "Name the commit to inspect");
    let chosen_kinds: Vec<String> = body["kinds"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|k| ALL_KINDS.contains(k))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    ensure!(
        !chosen_kinds.is_empty(),
        "Select at least one kind of check"
    );
    {
        let _one = SAVE.lock().unwrap_or_else(|e| e.into_inner());
        let state = load(&app);
        if state["head"] == head.as_str()
            && state["running"]["process"].as_u64() == Some(u64::from(std::process::id()))
        {
            return Ok(json!({"running": true}));
        }
    }
    let Ok(guard) = app.ask_lock.clone().try_lock_owned() else {
        return Ok(json!({"busy": BUSY}));
    };
    {
        let _one = SAVE.lock().unwrap_or_else(|e| e.into_inner());
        save(
            &app,
            &json!({
                "head": head,
                "selectedKinds": chosen_kinds,
                "running": {"startedAt": crate::workflow::now(), "process": std::process::id()},
            }),
        )?;
    }
    tokio::spawn(async move {
        let _guard = guard;
        let result = propose_checks(&app, body, chosen_kinds.clone()).await;
        let (state, title, text) = match result {
            Ok(done) => {
                let n = done["items"].as_array().map_or(0, |arr| {
                    arr.iter().filter(|i| i["problem"].is_null()).count()
                });
                (
                    json!({
                        "head": head,
                        "selectedKinds": chosen_kinds,
                        "prepare": done["prepare"],
                        "prepareProblem": done["prepareProblem"],
                        "prepareSummary": done["prepareSummary"],
                        "newTests": done["newTests"],
                        "newTestsProblem": done["newTestsProblem"],
                        "items": done["items"],
                        "excluded": done["excluded"],
                        "provider": done["provider"],
                        "finishedAt": crate::workflow::now(),
                    }),
                    "Checks proposed",
                    format!(
                        "{n} sandboxed check{} ready to review.",
                        if n == 1 { "" } else { "s" }
                    ),
                )
            }
            Err(e) => {
                let message = crate::agent_call::plain_error(&e);
                (
                    json!({
                        "head": head,
                        "selectedKinds": chosen_kinds,
                        "error": message,
                        "finishedAt": crate::workflow::now(),
                    }),
                    "Check setup needs you",
                    message,
                )
            }
        };
        let _one = SAVE.lock().unwrap_or_else(|e| e.into_inner());
        if save(&app, &state).is_ok() {
            app.workflow
                .notify_link(title, &text, "checks=1", "check-proposal");
        }
    });
    Ok(json!({"running": true}))
}

/// Reads the instant deterministic scan plus any saved proposal for `head`.
pub fn read(app: &App, head: &str) -> Result<Value> {
    let scan = scan_repository(&app.options.directory, head)?;
    let resolved = scan["head"].as_str().unwrap_or(head);
    let _one = SAVE.lock().unwrap_or_else(|e| e.into_inner());
    let mut state = load(app);
    if state["running"]["process"]
        .as_u64()
        .is_some_and(|p| p != u64::from(std::process::id()))
    {
        state["running"] = Value::Null;
        state["error"] = json!("The check proposal stopped when Peekumi restarted. Try again.");
        save(app, &state)?;
    }
    let matches = state["head"].as_str() == Some(head) || state["head"].as_str() == Some(resolved);
    let mut out = if matches { state } else { json!({}) };
    out["scan"] = scan;
    Ok(out)
}

/// Validates a candidate `checks` object (or single check item) against [`crate::rules::parse_checks`].
pub fn validate(body: &Value) -> Value {
    let candidate = if body.get("checks").is_some_and(Value::is_object) {
        body["checks"].clone()
    } else if body.get("item").is_some_and(Value::is_object) {
        json!({"items": [body["item"]]})
    } else {
        return json!({"valid": false, "error": "Provide a checks object or item to validate"});
    };
    match rules::parse_checks(&candidate) {
        Ok(_) => json!({"valid": true}),
        Err(e) => json!({"valid": false, "error": e.to_string()}),
    }
}

/// System prompt for proposing sandboxed checks from manifests and CI workflows.
const PROPOSE_CHECKS: &str = "You design sandboxed verification checks for .peekumi.json in a Git repository. You read the repository ONLY through the read-only lookup tools and never run code.

Peekumi executes each check inside an OS sandbox against a `git archive` copy of one commit:
- Check items run with NO network access, a private empty HOME, stripped secret env vars, and no .git directory.
- An optional `prepare` step may run opt-in with network enabled to populate `$PEEKUMI_VERIFY_CACHE` (keyed by lockfiles in `cacheKey`, and optional `cacheDirs` copied into `$PEEKUMI_VERIFY_CACHE`). Check commands can read `$PEEKUMI_VERIFY_CACHE` read-only.
- Every `command` MUST be a non-empty JSON array of strings (argv). Use `[\"sh\", \"-c\", \"...\"]` only when reading `$PEEKUMI_VERIFY_CACHE` or chaining commands.
- Allowed fields in `checks`:
  - `prepare`: `{command: string[], timeoutSeconds?: number, cacheKey?: string[], cacheDirs?: string[]}`
  - `newTests`: `{command: string[], timeoutSeconds?: number, testSupportGlobs?: string[]}` where `command` MUST contain a literal `\"{files}\"` argument.
  - `items`: array of `{id: string (lowercase letters/digits/hyphens/underscores), name: string (plain English), command: string[], paths?: string[] (globs so monorepo checks only run when relevant files change), timeoutSeconds?: number, coverage?: string (relative LCOV path like \"coverage/lcov.info\" for Python CRAP), artifacts?: string[], env?: Record<string,string> (no HOME/PATH/TMPDIR/secret keys)}`.
- Only propose checks matching the requested `kinds` in the user message.
- Read the repository's manifests and CI workflows first so commands match how the project actually runs tests/linters/typecheckers.
- If a requested check requires Postgres, Redis, Docker, live API keys, or external network services, DO NOT put it in `items`; put it in `excluded` with a short plain-English `reason`.
- Reply with JSON only, no markdown commentary outside the JSON:
{\"prepare\": null | {...}, \"prepareSummary\": \"<short plain English summary or empty>\", \"newTests\": null | {...}, \"items\": [{\"id\": \"...\", \"kind\": \"unit_tests|coverage_crap|lint|typecheck|build\", \"name\": \"<plain English name>\", \"why\": \"<short plain English reason citing manifest/CI>\", \"meta\": \"<short scope note e.g. api/ changes · enables test risk (CRAP)>\", \"check\": {\"id\": \"...\", \"name\": \"...\", \"command\": [...], \"paths\": [...], \"timeoutSeconds\": 120, \"coverage\": \"...\"}}], \"excluded\": [{\"name\": \"<plain English name>\", \"reason\": \"<why it cannot run offline in sandbox>\"}]}";

/// Parses the agent's JSON reply and validates each proposed item, `prepare`, and `newTests`
/// against [`crate::rules::parse_checks`] so invalid configurations are never silently accepted.
fn read_proposals(raw: &str) -> Result<Value> {
    let start = raw.find('{').context("The agent did not reply with JSON")?;
    let end = raw
        .rfind('}')
        .context("The agent did not reply with JSON")?;
    ensure!(end > start, "The agent did not reply with JSON");
    let reply: Value =
        serde_json::from_str(&raw[start..=end]).context("The agent replied with invalid JSON")?;

    let prepare = reply.get("prepare").filter(|v| v.is_object()).cloned();
    let prepare_summary = reply["prepareSummary"]
        .as_str()
        .unwrap_or("")
        .trim()
        .chars()
        .take(240)
        .collect::<String>();
    let prepare_problem = prepare.as_ref().and_then(|prep| {
        let probe = json!({
            "prepare": prep,
            "items": [{"id": "probe", "name": "Probe", "command": ["true"]}],
        });
        rules::parse_checks(&probe).err().map(|e| e.to_string())
    });

    let new_tests = reply.get("newTests").filter(|v| v.is_object()).cloned();
    let new_tests_problem = new_tests.as_ref().and_then(|nt| {
        let probe = json!({
            "newTests": nt,
            "items": [{"id": "probe", "name": "Probe", "command": ["true"]}],
        });
        rules::parse_checks(&probe).err().map(|e| e.to_string())
    });

    let mut seen_ids = BTreeSet::new();
    let mut items = vec![];
    for entry in reply["items"].as_array().into_iter().flatten().take(16) {
        let mut check = if entry["check"].is_object() {
            entry["check"].clone()
        } else {
            entry.clone()
        };
        if !check.is_object() {
            continue;
        }
        let id = check["id"]
            .as_str()
            .or_else(|| entry["id"].as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let name = entry["name"]
            .as_str()
            .or_else(|| check["name"].as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if id.is_empty() || name.is_empty() || !seen_ids.insert(id.clone()) {
            continue;
        }
        check["id"] = json!(id);
        check["name"] = json!(name);
        // Strip non-schema wrapper keys when the agent flattened them into `check`.
        if let Some(obj) = check.as_object_mut() {
            for extra in ["why", "meta", "kind"] {
                obj.remove(extra);
            }
        }
        let problem = rules::parse_checks(&json!({"items": [&check]}))
            .err()
            .map(|e| e.to_string());
        let why = entry["why"]
            .as_str()
            .unwrap_or("")
            .trim()
            .chars()
            .take(300)
            .collect::<String>();
        let meta = entry["meta"]
            .as_str()
            .unwrap_or("")
            .trim()
            .chars()
            .take(180)
            .collect::<String>();
        let kind = entry["kind"].as_str().unwrap_or("").trim().to_string();
        items.push(json!({
            "id": id,
            "kind": kind,
            "name": name,
            "why": why,
            "meta": meta,
            "check": check,
            "problem": problem,
        }));
    }

    let excluded: Vec<Value> = reply["excluded"]
        .as_array()
        .into_iter()
        .flatten()
        .take(16)
        .filter_map(|e| {
            let name = e["name"].as_str()?.trim();
            let reason = e["reason"].as_str()?.trim();
            (!name.is_empty() && !reason.is_empty()).then(|| {
                json!({
                    "name": name.chars().take(120).collect::<String>(),
                    "reason": reason.chars().take(240).collect::<String>(),
                })
            })
        })
        .collect();

    ensure!(
        !items.is_empty() || !excluded.is_empty(),
        "The agent proposed no checks"
    );

    Ok(json!({
        "prepare": prepare,
        "prepareSummary": prepare_summary,
        "prepareProblem": prepare_problem,
        "newTests": new_tests,
        "newTestsProblem": new_tests_problem,
        "items": items,
        "excluded": excluded,
    }))
}

/// Runs the Ask agent read-only to propose sandboxed checks for `chosen_kinds` at `body.head`.
async fn propose_checks(app: &App, body: Value, chosen_kinds: Vec<String>) -> Result<Value> {
    let head = body["head"]
        .as_str()
        .filter(|h| !h.is_empty())
        .context("Name the commit to inspect")?;
    let scan = scan_repository(&app.options.directory, head)?;
    let sha = scan["head"].clone();
    let context = json!({
        "commit": sha,
        "requestedKinds": chosen_kinds,
        "detected": {
            "summary": scan["summary"],
            "ecosystems": scan["ecosystems"],
            "manifests": scan["manifests"],
            "ciFiles": scan["ciFiles"],
            "availableHostTools": scan["tools"],
            "configFile": scan["configFile"],
        }
    });
    let prompt = format!(
        "Propose sandboxed `.peekumi.json` checks for this repository at commit {}, covering ONLY the requested check kinds. Read the listed CI workflows and manifests first using read_file before proposing commands.\n\n{}",
        sha.as_str().unwrap_or(head),
        serde_json::to_string_pretty(&context)?
    );
    let (raw, provider) =
        proposal_pass(app, &body, PROPOSE_CHECKS, prompt, &sha, "24", 360).await?;
    let mut parsed = read_proposals(&raw)?;
    parsed["provider"] = json!(provider);
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_detects_python_ts_and_ci_with_recommended_kinds() {
        let paths: Vec<String> = [
            "api/pyproject.toml",
            "api/uv.lock",
            "api/app/main.py",
            "api/tests/test_main.py",
            "web/package.json",
            "web/tsconfig.json",
            "web/src/app.tsx",
            ".github/workflows/ci.yml",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        let tools = vec!["python3".into(), "node".into()];
        let scan = summarize_paths(&paths, &tools, Some(".peekumi.json".into()), false, true);
        assert_eq!(scan["hasChecks"], false);
        assert_eq!(scan["hasRules"], true);
        assert!(
            scan["summary"]
                .as_str()
                .unwrap()
                .contains("Python (api/pyproject.toml, api/uv.lock)")
        );
        assert!(scan["summary"].as_str().unwrap().contains("1 CI workflow"));
        let rec: Vec<&str> = scan["kinds"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|k| k["recommended"] == true)
            .filter_map(|k| k["id"].as_str())
            .collect();
        assert_eq!(
            rec,
            vec!["unit_tests", "coverage_crap", "lint", "typecheck"]
        );
    }

    #[test]
    fn read_proposals_validates_items_and_keeps_exclusions() {
        let raw = r#"```json
        {
          "prepare": null,
          "prepareSummary": "",
          "newTests": null,
          "items": [
            {
              "id": "api-unit",
              "kind": "unit_tests",
              "name": "Run API unit tests with coverage",
              "why": "From ci.yml",
              "meta": "api/ changes · enables CRAP",
              "check": {
                "id": "api-unit",
                "name": "Run API unit tests with coverage",
                "command": ["pytest", "api/tests/unit"],
                "paths": ["api/**"],
                "coverage": "coverage/lcov.info"
              }
            },
            {
              "id": "bad-env",
              "kind": "lint",
              "name": "Bad env check",
              "why": "Should be flagged",
              "check": {
                "id": "bad-env",
                "name": "Bad env check",
                "command": ["ruff", "check"],
                "env": {"API_KEY": "secret"}
              }
            }
          ],
          "excluded": [
            {"name": "Postgres integration tests", "reason": "Requires Postgres service"}
          ]
        }
        ```"#;
        let parsed = read_proposals(raw).unwrap();
        let items = parsed["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0]["problem"].is_null());
        assert!(items[1]["problem"].as_str().is_some());
        assert_eq!(parsed["excluded"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn validate_checks_catches_invalid_config() {
        let ok = validate(&json!({
            "checks": {"items": [{"id": "unit", "name": "Unit", "command": ["node", "--test"]}]}
        }));
        assert_eq!(ok["valid"], true);
        let bad = validate(&json!({
            "item": {"id": "Bad ID!", "name": "Bad", "command": ["node"]}
        }));
        assert_eq!(bad["valid"], false);
        assert!(bad["error"].as_str().is_some());
    }
}
