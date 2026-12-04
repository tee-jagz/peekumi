//! Durable review comments, frozen task previews and owner-only verification.
//! State lives outside committed source. SQLite transactions serialize UI and agent reports.
use crate::agents::{self, Job};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, TransactionBehavior};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
/// Repository-scoped workflow store shared by the API, runner and reporting process.
#[derive(Clone)]
pub struct Workflow {
    pub repo: PathBuf,
    pub state: PathBuf,
    pub watched: String,
    pub codex: String,
    pub claude: String,
    /// Model and effort that Ask uses until the owner chooses others (see the agents module).
    pub ask_default: [String; 2],
    /// The server's private folder for secrets that every repository shares (API keys).
    pub secrets: PathBuf,
    /// The repository's ID in the server's list. A notification's link opens this repository;
    /// it is empty for the primary repository of a test store.
    pub repository_id: String,
    /// The code graph lookup grants of running tasks (see the lookup module), by key.
    pub grants: crate::lookup::Grants,
    /// Writes the repository map of a task's text for its instructions at a commit (see the
    /// graph_brief module). The server sets it; without it, tasks have no map.
    pub briefing: std::sync::Arc<std::sync::OnceLock<Briefing>>,
    /// Runs the engine's rule check of the work from a start commit to a head (see the engine's
    /// `rule_check`), from any thread that is not an async worker. The server sets it; without
    /// it, a session turn records that its rules were not checked.
    pub rule_checker: std::sync::Arc<std::sync::OnceLock<RuleChecker>>,
    /// The conversation of each run whose items the app read (see the conversation module), by
    /// run ID. Each keeps its place in the log, so a read only parses what the log gained.
    pub conversations: std::sync::Arc<
        std::sync::Mutex<std::collections::HashMap<String, crate::conversation::Translator>>,
    >,
}
/// See [`Workflow::briefing`].
pub type Briefing = Box<dyn Fn(&[Value], &str) -> String + Send + Sync>;
/// See [`Workflow::rule_checker`].
pub type RuleChecker = Box<dyn Fn(&str, &str) -> Result<Value> + Send + Sync>;
/// Milliseconds since the Unix epoch for audit events, independent of commit dates.
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
/// Returns a required, bounded, nonempty text field without changing its content.
pub fn text<'a>(v: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    let s = v[key].as_str().with_context(|| format!("Missing {key}"))?;
    let name = if key == "text" { "instruction" } else { key };
    ensure!(!s.trim().is_empty(), "The {name} is empty");
    ensure!(s.len() <= max, "The {name} is too long");
    ensure!(!s.contains('\0'), "Invalid {key}");
    Ok(s)
}
pub(crate) fn list<'a>(v: &'a mut Value, key: &str) -> &'a mut Vec<Value> {
    v[key].as_array_mut().unwrap()
}
pub(crate) fn find<'a>(v: &'a Value, key: &str, id: &str) -> Result<&'a Value> {
    v[key]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == id)
        .context("Not found")
}
pub(crate) fn find_mut<'a>(v: &'a mut Value, key: &str, id: &str) -> Result<&'a mut Value> {
    list(v, key)
        .iter_mut()
        .find(|x| x["id"] == id)
        .context("Not found")
}
/// Appends a complete comment-state event so edits and previous reports remain inspectable.
pub(crate) fn event(c: &mut Value, actor: &str) {
    c["version"] = json!(c["version"].as_u64().unwrap_or(0) + 1);
    c["updatedAt"] = json!(now());
    let mut record = c.clone();
    record.as_object_mut().unwrap().remove("history");
    record["actor"] = json!(actor);
    c["history"].as_array_mut().unwrap().push(record);
}
impl Workflow {
    /// Opens a private database bound to one canonical repository and watched ref.
    pub fn new(
        repo: &Path,
        state: &Path,
        watched: &str,
        codex: &str,
        claude: &str,
    ) -> Result<Self> {
        std::fs::create_dir_all(state)?;
        let this = Self {
            repo: repo.canonicalize()?,
            state: state.canonicalize()?,
            watched: watched.into(),
            codex: codex.into(),
            claude: claude.into(),
            ask_default: ["sonnet".into(), "low".into()],
            secrets: state.canonicalize()?,
            repository_id: String::new(),
            grants: Default::default(),
            briefing: Default::default(),
            rule_checker: Default::default(),
            conversations: Default::default(),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&this.state, std::fs::Permissions::from_mode(0o700))?;
        }
        let conn = this.connection()?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        ensure!(
            version <= 1,
            "Workflow state was created by a newer Peekumi version; upgrade before opening it"
        );
        conn.execute_batch("BEGIN IMMEDIATE; CREATE TABLE IF NOT EXISTS workflow (id INTEGER PRIMARY KEY CHECK(id=1), body TEXT NOT NULL); PRAGMA user_version=1; COMMIT;")?;
        conn.execute(
            "INSERT OR IGNORE INTO workflow VALUES (1,?1)",
            [json!({"repo":this.repo,"comments":[],"runs":[]}).to_string()],
        )?;
        this.update(|v| {
            ensure!(
                v["repo"] == json!(this.repo),
                "Workflow state belongs to a different repository"
            );
            Ok(Value::Null)
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(
                this.state.join("workflow.sqlite"),
                std::fs::Permissions::from_mode(0o600),
            )?;
        }
        Ok(this)
    }
    fn connection(&self) -> Result<Connection> {
        let c = Connection::open(self.state.join("workflow.sqlite"))?;
        c.busy_timeout(Duration::from_secs(10))?;
        Ok(c)
    }
    /// Applies a complete state transition atomically, rolling back validation failures.
    pub fn update<T>(&self, f: impl FnOnce(&mut Value) -> Result<T>) -> Result<T> {
        let mut conn = self.connection()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw: String = tx.query_row("SELECT body FROM workflow WHERE id=1", [], |r| r.get(0))?;
        let mut v: Value = serde_json::from_str(&raw)?;
        let before = crate::lifecycle::statuses(&v);
        let out = f(&mut v)?;
        // Every status change must be one that the life cycle allows (see `lifecycle`).
        crate::lifecycle::check(&before, &v)?;
        tx.execute("UPDATE workflow SET body=?1 WHERE id=1", [v.to_string()])?;
        tx.commit()?;
        Ok(out)
    }
    /// Reads current workflow state. Reporting credentials are hashes and never returned to browsers.
    pub fn read(&self) -> Result<Value> {
        let c = self.connection()?;
        let raw: String = c.query_row("SELECT body FROM workflow WHERE id=1", [], |r| r.get(0))?;
        Ok(serde_json::from_str(&raw)?)
    }
    /// Runs Git with hooks disabled and literal pathspecs;
    /// never changes the inspected checkout. The output is trimmed.
    pub fn git(&self, args: &[&str]) -> Result<String> {
        Ok(self.git_exact(args)?.trim().into())
    }
    /// As `git`, with the output exactly as Git wrote it: for formats where a leading space
    /// means something (`git status --porcelain`: " M path" is a change in the work tree).
    pub fn git_exact(&self, args: &[&str]) -> Result<String> {
        let mut a = vec![
            "--no-optional-locks",
            "--literal-pathspecs",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
        ];
        a.push(self.repo.to_str().context("Non UTF-8 repository path")?);
        a.extend_from_slice(args);
        Ok(String::from_utf8(crate::process::run(
            "git",
            &a,
            None,
            vec![],
        )?)?)
    }
    /// As `git`, for read-only commands that may name a snapshot of uncommitted changes (see the
    /// worktree module). A command that can write objects must use `git`.
    pub fn git_read(&self, args: &[&str]) -> Result<String> {
        let mut a = vec!["--no-optional-locks", "--literal-pathspecs", "-C"];
        a.push(self.repo.to_str().context("Non UTF-8 repository path")?);
        a.extend_from_slice(args);
        Ok(String::from_utf8(crate::process::run_env(
            "git",
            &a,
            None,
            vec![],
            std::time::Duration::from_secs(30),
            &crate::worktree::read_env(&self.state),
        )?)?
        .trim()
        .into())
    }
    /// Resolves an explicit commit without accepting Git options.
    pub fn resolve(&self, revision: &str) -> Result<String> {
        ensure!(
            !revision.is_empty() && revision.len() < 256 && !revision.starts_with('-'),
            "Invalid revision"
        );
        self.git(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ])
    }
    /// Checks whether all result commits are already on the watched branch.
    /// This is read-only and does not imply that a deployment has occurred.
    fn annotate_application(&self, run: &mut Value) {
        run["applied"] = json!(self.applied(run));
        run["targetBranch"] = json!(self.watched.trim_start_matches("refs/heads/"));
    }
    /// True once every result commit of `run` is on the watched branch: the task is applied,
    /// so its work is settled and later changes start a new task.
    pub(crate) fn applied(&self, run: &Value) -> bool {
        run["results"].as_array().is_some_and(|commits| {
            !commits.is_empty()
                && commits.iter().all(|commit| {
                    commit.as_str().is_some_and(|sha| {
                        !sha.starts_with('-')
                            && self
                                .git(&["merge-base", "--is-ancestor", sha, &self.watched])
                                .is_ok()
                    })
                })
        })
    }
    /// Serves the owner's workflow routes. Dispatch only accepts an unchanged persisted preview.
    pub fn route(&self, method: &str, path: &str, body: Value) -> Result<Value> {
        // Merging an approved task: see the merge module.
        if let Some(result) = self.merge_route(method, path, &body) {
            return result;
        }
        // The agent, model and effort for Ask and for tasks: see the agents module.
        if path == "/api/agents" || path.starts_with("/api/agents/") {
            return self.agents_route(method, path, &body);
        }
        if method == "GET" && path == "/api/workflow" {
            let mut v = self.read()?;
            for r in list(&mut v, "runs") {
                r.as_object_mut().unwrap().remove("reportHash");
                self.annotate_application(r);
            }
            v["watched"] = json!(self.watched);
            return Ok(v);
        }
        // Sessions: a live conversation with an agent (see the agent_session module).
        if let Some(result) = self.session_route(method, path, &body) {
            return result;
        }
        if method == "POST" && path == "/api/comments" {
            let comment = self.checked_comment(&body)?;
            // An instruction written while exploring a finished task joins that task's next round.
            let for_run = body["forRun"].as_str().map(str::to_string);
            return self.update(|v| {
                ensure!(
                    v["comments"].as_array().unwrap().len() < 10000,
                    "Comment limit reached"
                );
                if let Some(run) = &for_run {
                    let r = find(v, "runs", run)?;
                    ensure!(
                        !active(r) && r["status"] != "preview",
                        "Wait for this task to finish"
                    );
                    ensure!(
                        !self.applied(r),
                        "This task is applied to main; start a new task for further changes"
                    );
                    ensure!(
                        r["revisedBy"].is_null(),
                        "Changes were already requested; continue from the latest round"
                    );
                }
                let mut c = comment;
                if let Some(run) = &for_run {
                    c["forRun"] = json!(run);
                }
                event(&mut c, "owner");
                list(v, "comments").push(c.clone());
                Ok(c)
            });
        }
        if method == "PATCH" && path.starts_with("/api/comments/") {
            let id = path.trim_start_matches("/api/comments/");
            return self.update(|v| {
                let c = find(v,"comments",id)?;
                ensure!(body["version"] == c["version"],"Comment changed; refresh before editing");
                let action = text(&body,"action",32)?;
                if ["verify","unverify","reopen","delete"].contains(&action) && let Some(run) = c["runId"].as_str() {
                    ensure!(!active(find(v,"runs",run)?), "Wait for the run to finish");
                }
                if action == "unverify" {
                    // Reopening a review is possible only while the work is not yet on main.
                    ensure!(c["status"] == "verified", "Only approved instructions can be reopened for review");
                    let run = find(v,"runs",c["runId"].as_str().context("Missing run")?)?;
                    ensure!(run["revisedBy"].is_null(), "A later round continues this task");
                    ensure!(!self.applied(run), "This task is applied to main; start a new task for further changes");
                }
                // An approval covers a whole task at exact commits, in one request (see the
                // review module), never one instruction at a time.
                ensure!(action != "verify", "Approve the task as a whole: POST /api/runs/<id>/approve with its start and head");
                let run_id = c["runId"].as_str().map(str::to_string);
                let c = find_mut(v,"comments",id)?;
                match action {
                    "edit" => { ensure!(c["status"] == "draft", "Only drafts can be edited");
                        c["text"] = json!(text(&body,"text",12000)?);
                    }
                    "delete" => { ensure!(["draft","flagged"].contains(&c["status"].as_str().unwrap_or("")),"Only draft or flagged comments can be deleted");
                        c["status"] = json!("deleted");
                    }
                    "reopen" => { ensure!(["addressed","flagged","unreported"].contains(&c["status"].as_str().unwrap_or("")),"This comment cannot be reopened");
                        c["status"] = json!("draft");
                        c["report"] = Value::Null;
                        c["runId"] = Value::Null;
                    }
                    "unverify" => {
                        // Taking one instruction back takes back the task's approval: the
                        // record and every approved instruction go back to review. The
                        // approval stays in the history.
                        let run = run_id.as_deref().context("Missing run")?;
                        crate::review::clear_approval(v, run, "unapprove")?;
                        return Ok(find(v,"comments",id)?.clone());
                    }
                    _ => bail!("Unknown comment action"),
                }
                event(c,"owner");
                Ok(c.clone())
            });
        }
        if method == "POST" && path == "/api/runs/preview" {
            return self.preview(&body);
        }
        if method == "POST" && path == "/api/runs" {
            let id = text(&body, "previewId", 64)?;
            let token = crate::random_token();
            let start = self.resolve(&self.watched)?;
            let run = self.update(|v| {
                let r = find(v, "runs", id)?.clone();
                // Retries return the original run;
                // they never launch another process.
                if r["status"] != "preview" {
                    return Ok(json!({"existing":true,"id":id}));
                }
                ensure!(
                    !v["runs"].as_array().unwrap().iter().any(active),
                    "A run is already active"
                );
                ensure!(
                    r["base"] == start,
                    "Watched branch advanced; preview the task again"
                );
                for snapshot in r["comments"].as_array().unwrap() {
                    let c = find(v, "comments", snapshot["id"].as_str().unwrap())?;
                    ensure!(
                        c["status"] == "draft" && c["version"] == snapshot["version"],
                        "Drafts changed; preview the task again"
                    );
                }
                for snapshot in r["comments"].as_array().unwrap() {
                    let c = find_mut(v, "comments", snapshot["id"].as_str().unwrap())?;
                    c["status"] = json!("with_agent");
                    c["runId"] = json!(id);
                    event(c, "owner");
                }
                let r = find_mut(v, "runs", id)?;
                r["status"] = json!("starting");
                r["startedAt"] = json!(now());
                r["reportHash"] = json!(crate::hash::hash(token.as_bytes()));
                Ok(json!({"id":id,"status":"starting"}))
            })?;
            if run["existing"] != true {
                crate::runner::launch(self.clone(), id.to_string(), token);
            }
            return Ok(run);
        }
        if method == "POST" && path.ends_with("/revise") && path.starts_with("/api/runs/") {
            let previous = path
                .trim_start_matches("/api/runs/")
                .trim_end_matches("/revise");
            let (mut run, token) = self.revise(previous, &body)?;
            let id = run["id"].as_str().unwrap_or_default().to_string();
            crate::runner::launch(self.clone(), id, token);
            run.as_object_mut().unwrap().remove("reportHash");
            return Ok(run);
        }
        if method == "POST" && path.ends_with("/cancel") && path.starts_with("/api/runs/") {
            let id = path
                .trim_start_matches("/api/runs/")
                .trim_end_matches("/cancel");
            return self.update(|v| {
                let r = find_mut(v, "runs", id)?;
                ensure!(active(r), "Run is already finished");
                ensure!(r["status"] != "interrupted", "Stop the original agent process on the host; recovery cannot safely signal a reused PID");
                r["cancelRequested"] = json!(true);
                Ok(json!({"ok":true}))
            });
        }
        if method == "GET" && path.starts_with("/api/runs/") {
            let v = self.read()?;
            let id = path.trim_start_matches("/api/runs/");
            let mut r = find(&v, "runs", id)?.clone();
            r.as_object_mut().unwrap().remove("reportHash");
            self.annotate_application(&mut r);
            // A task's raw log, for its Agent log. A session's conversation comes from
            // `/api/runs/<id>/items` (see the conversation module), never as the whole log.
            if r["kind"] != "session" {
                let log = self.state.join("runs").join(id).join("output.log");
                r["output"] = json!(String::from_utf8_lossy(
                    &std::fs::read(log).unwrap_or_default()
                ));
            }
            // The run's changed files, for the marks on the map (see the agent_session module).
            r["changed"] = json!(self.session_changes(&r));
            return Ok(r);
        }
        bail!("Unknown workflow route")
    }
    /// A new draft comment from `{text, sha, anchor}`, checked: the text is bounded, the commit
    /// exists, and the anchor names a path that exists at that commit. Not stored yet.
    pub(crate) fn checked_comment(&self, body: &Value) -> Result<Value> {
        let content = text(body, "text", 12000)?;
        // An instruction can be about uncommitted changes: their snapshot is not in the
        // repository, so the task text says so (see `task_text`).
        let revision = text(body, "sha", 256)?;
        ensure!(
            !revision.starts_with('-') && revision.len() < 256,
            "Invalid revision"
        );
        let sha = self.git_read(&[
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ])?;
        let uncommitted = self.git(&["cat-file", "-e", &sha]).is_err();
        let anchor = &body["anchor"];
        let kind = text(anchor, "kind", 32)?;
        ensure!(
            ["repo", "folder", "file", "symbol", "edge"].contains(&kind),
            "Invalid anchor kind"
        );
        let path = anchor["path"].as_str().unwrap_or("");
        ensure!(
            path.len() <= 2048
                && !path.starts_with('/')
                && !path.split('/').any(|p| p == "..")
                && !path.contains('\0'),
            "Invalid anchor path"
        );
        if kind != "repo" {
            ensure!(!path.is_empty(), "Missing anchor path");
            self.git_read(&["cat-file", "-e", &format!("{sha}:{path}")])?;
        }
        ensure!(anchor.to_string().len() <= 6000, "Anchor too large");
        if kind == "symbol" {
            text(anchor, "symbol", 512)?;
        }
        if kind == "edge" {
            text(anchor, "target", 2048)?;
            text(anchor, "relationship", 32)?;
        }
        Ok(
            json!({"id":format!("c{}", &crate::random_token()[..16]),"anchor":anchor,"sha":sha,"uncommitted":uncommitted,"text":content,"status":"draft","version":0,"createdAt":now(),"history":[]}),
        )
    }
    /// The items of run `id`'s conversation that changed after `after` (see
    /// `conversation::Translator::since`): the app reads these in place of the whole log.
    pub fn run_items(&self, id: &str, after: u64, epoch: Option<&str>) -> Result<Value> {
        let run = self.run(id)?;
        let agent = run["agent"].as_str().unwrap_or("").to_string();
        let mut all = self.conversations.lock().unwrap_or_else(|e| e.into_inner());
        let conversation = all
            .entry(id.to_string())
            .or_insert_with(|| crate::conversation::Translator::new(&agent));
        conversation.read_from(&self.state.join("runs").join(id).join("output.log"))?;
        let mut out = conversation.since(after, epoch);
        drop(all);
        out["status"] = run["status"].clone();
        // The files the run changed, for the marks on the map.
        out["changed"] = json!(self.session_changes(&run));
        Ok(out)
    }
    /// The commit that the owner started a run's work from (its `start`): the base of the first
    /// round, or the target of the last update from the watched branch. Its rules are the rules
    /// for every round, and rule checks compare with it (see the engine's `rule_check`). A run
    /// from before `start` existed uses the base of its first round.
    pub(crate) fn start_of(&self, run: &Value) -> Result<String> {
        if let Some(start) = run["start"].as_str() {
            return Ok(start.to_string());
        }
        let state = self.read()?;
        let runs = state["runs"].as_array().cloned().unwrap_or_default();
        let mut first = run.clone();
        while let Some(previous) = first["revises"].as_str() {
            match runs.iter().find(|r| r["id"] == previous) {
                Some(r) => first = r.clone(),
                None => break,
            }
        }
        first["base"]
            .as_str()
            .map(String::from)
            .context("Missing base")
    }
    /// The dependency rule configuration at `base`, or a note that there is none.
    pub(crate) fn rules_at(&self, base: &str) -> Result<String> {
        let rules = crate::rules::CONFIG_FILES
            .iter()
            .find_map(|name| self.git(&["show", &format!("{base}:{name}")]).ok())
            .unwrap_or_else(|| "No dependency rule configuration at this revision.".into());
        ensure!(rules.len() <= 65536, "Rule configuration is too large");
        Ok(rules)
    }
    /// Freezes the exact brief, selected draft versions, rules and watched-branch commit.
    fn preview(&self, body: &Value) -> Result<Value> {
        // The owner's choice for tasks from this device (`using`), or `agent` alone with its
        // default model, or the server's default. The task keeps it for all its rounds.
        let using = if body["using"].is_null() && body["agent"].is_string() {
            json!({"agent": text(body, "agent", 32)?})
        } else {
            body["using"].clone()
        };
        let chosen = self
            .choice(crate::agents::Job::Task, &using)
            .map_err(|e| anyhow::anyhow!("Unsupported agent: {e}"))?;
        let (model, effort) = (chosen["model"].clone(), chosen["effort"].clone());
        let agent = chosen["agent"].as_str().unwrap_or("codex");
        let ids = body["commentIds"]
            .as_array()
            .context("Missing commentIds")?;
        ensure!(!ids.is_empty() && ids.len() <= 100, "Select 1–100 drafts");
        let mut unique = std::collections::HashSet::new();
        for id in ids {
            ensure!(
                unique.insert(id.as_str().context("Invalid comment id")?),
                "Duplicate comment id"
            );
        }
        let brief = body["brief"].as_str().unwrap_or("");
        ensure!(brief.len() <= 20000, "Brief too large");
        let base = self.resolve(&self.watched)?;
        let rules = crate::rules::CONFIG_FILES
            .iter()
            .find_map(|name| self.git(&["show", &format!("{base}:{name}")]).ok())
            .unwrap_or_else(|| "No dependency rule configuration at this revision.".into());
        ensure!(rules.len() <= 65536, "Rule configuration is too large");
        // The graph section is written before the transaction: it reads the code graph.
        let section = {
            let state = self.read()?;
            let picked: Vec<Value> = ids
                .iter()
                .filter_map(|id| {
                    find(&state, "comments", id.as_str().unwrap_or(""))
                        .ok()
                        .cloned()
                })
                .collect();
            self.graph_section(&picked, &base)
        };
        self.update(|v| {
            let mut comments=vec![];
            for id in ids { let c = find(v,"comments",id.as_str().unwrap())?;
                ensure!(c["status"]=="draft","Only drafts can be sent");
                ensure!(c["forRun"].is_null(),"This instruction is waiting to go back to its task");
                let mut c=c.clone();
                c.as_object_mut().unwrap().remove("history");
                comments.push(c);
            }
            let id = crate::random_token()[..16].to_string();
            let branch = format!("peekumi/run-{id}");
            let start = format!("Start from {base} on {}.", self.watched);
            let graph = graph_enabled();
            let task = self.task_text(agent, &id, &branch, &start, "", brief, &comments, &[], &rules, graph, &section);
            let r=json!({"id":id,"agent":agent,"model":model,"effort":effort,"graph":graph,"branch":branch,"base":base,"start":base,"watched":self.watched,"brief":brief,"comments":comments,"rules":rules,"task":task,"status":"preview","createdAt":now(),"results":[]});
            // Unsent previews have no audit value after a new preview and cannot be dispatched again.
            list(v,"runs").retain(|r| r["status"]!="preview");
            list(v,"runs").push(r.clone());
            Ok(r)
        })
    }
    /// Writes the exact task an agent receives: where to start, any changes the owner asked
    /// for after an earlier round, the instructions (with that round's results), the
    /// dependency rules and the reporting contract.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn task_text(
        &self,
        agent: &str,
        id: &str,
        branch: &str,
        start: &str,
        requested: &str,
        brief: &str,
        comments: &[Value],
        done: &[Value],
        rules: &str,
        graph: bool,
        section: &str,
    ) -> String {
        let mut task = format!(
            "# Task for {agent}, run {id}\nRepository: {}\n{start} Work only on {branch} in the supplied worktree. Do not push, and do not merge into other branches.\n\n",
            self.repo.file_name().unwrap_or_default().to_string_lossy()
        );
        if !requested.is_empty() {
            task.push_str(&format!(
                "## Changes requested by the owner\n{requested}\n\n"
            ));
        }
        task.push_str(&format!("## Brief\n{brief}\n\n## Review comments\n"));
        for c in comments {
            let left_on = if c["uncommitted"] == true {
                "uncommitted changes of the owner, which are not in this worktree".to_string()
            } else {
                c["sha"].as_str().unwrap().to_string()
            };
            task.push_str(&format!(
                "\n[{}] {} (left on {left_on})\n{}\n",
                c["id"].as_str().unwrap(),
                c["anchor"],
                c["text"].as_str().unwrap()
            ));
            let earlier = &c["report"];
            if let Some(result) = earlier["note"].as_str().or(earlier["reason"].as_str()) {
                task.push_str(&format!("Earlier round's report: {result}\n"));
            }
        }
        if !done.is_empty() {
            task.push_str("\n## Already done in an earlier round\nThese instructions are complete and their commits are already on this branch. Keep that work intact. Do not report on them.\n");
            for c in done {
                task.push_str(&format!(
                    "\n[{}] {}\n{}\nReport: {}\n",
                    c["id"].as_str().unwrap(),
                    c["anchor"],
                    c["text"].as_str().unwrap(),
                    c["report"]["note"].as_str().unwrap_or("")
                ));
            }
        }
        if !section.trim().is_empty() {
            task.push_str(&format!("\n## Repository map\n{section}"));
        }
        if graph {
            task.push_str("\n## Code graph tools\nPeekumi's read-only code graph of this repository at the start commit: highlight opens a folder, file or declaration with the details you ask for; route follows calls into a declaration or between two declarations; find_declarations finds a declaration by name; read_declaration, relationships, search_code and read_file read the same commit. The graph shows the start commit, not your own changes. Static calls only: some calls (on values whose type is not written, or through dynamic code) stay unresolved.\n");
        }
        task.push_str(&format!("\n## Dependency rules at start\n{rules}\n\n## Reporting contract\nUse the peekumi MCP tools get_run, resolve_comment and flag_comment. Commit completed work before reporting. Every addressed commit must carry trailers Peekumi-Run: {id}, Peekumi-Comment: <comment id> (repeat for each comment), and Peekumi-Agent: {agent}. Git reads trailers only from the last paragraph, so end the message with one block and no blank line in it, for example:\n\n```\nPeekumi-Run: {id}\nPeekumi-Comment: <comment id>\nPeekumi-Agent: {agent}\n```\n\nDo not add a Co-Authored-By line: the Peekumi-Agent trailer names the agent.\n\n Call resolve_comment with comment_id, commit_sha, note and checks (commands, outcomes and limitations). If blocked, use flag_comment with comment_id and reason. Never claim owner verification. Do not alter Peekumi state or another worktree. Run appropriate checks and describe failures honestly. If your tools include check_rules (peekumi_graph), commit your work and call it before you report: fix each rule break that your commits add, or explain it in the checks of your report.\n"));
        task
    }
    /// Starts the next round of a finished task with the owner's requested changes. The new
    /// run builds on the previous round's last commit on a fresh branch, so earlier work is
    /// kept and merging the latest round applies every round. Instructions not yet approved
    /// move to the new round; the previous round is marked as revised and cannot be revised again.
    /// Returns the new run, already starting.
    fn revise(&self, previous: &str, body: &Value) -> Result<(Value, String)> {
        // The overall note is optional once instructions were collected for this task.
        let requested = match body["feedback"].as_str().map(str::trim) {
            None | Some("") => "",
            Some(_) => text(body, "feedback", 12000)?,
        };
        let earlier = self.run(previous)?;
        ensure!(!active(&earlier), "Wait for this task to finish");
        ensure!(
            !self.applied(&earlier),
            "This task is applied to main; start a new task for further changes"
        );
        let branch_tip = self.resolve(&format!(
            "refs/heads/{}",
            earlier["branch"].as_str().context("Missing branch")?
        ));
        // A round that never created its branch has nothing to build on; start where it did.
        let base = match branch_tip {
            Ok(sha) => sha,
            Err(_) => earlier["base"]
                .as_str()
                .context("Missing base")?
                .to_string(),
        };
        // The rules of the commit that the owner started the task from apply to every round,
        // so a round cannot weaken them for the next one.
        let rule_start = self.start_of(&earlier)?;
        let rules = crate::rules::CONFIG_FILES
            .iter()
            .find_map(|name| self.git(&["show", &format!("{rule_start}:{name}")]).ok())
            .unwrap_or_else(|| "No dependency rule configuration at this revision.".into());
        ensure!(rules.len() <= 65536, "Rule configuration is too large");
        // The graph section for this round's work and the requested changes, written before
        // the transaction because it reads the code graph.
        let section = if earlier["graph"] == true {
            let state = self.read()?;
            let mut work: Vec<Value> = state["comments"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| {
                    let status = c["status"].as_str().unwrap_or("");
                    (c["runId"] == previous && ["flagged", "unreported"].contains(&status))
                        || (c["forRun"] == previous && status == "draft")
                })
                .cloned()
                .collect();
            if !requested.is_empty() {
                work.push(json!({"text": requested}));
            }
            self.graph_section(&work, &base)
        } else {
            String::new()
        };
        let token = crate::random_token();
        let run = self.update(|v| {
            ensure!(
                !v["runs"].as_array().unwrap().iter().any(active),
                "A run is already active"
            );
            let r = find(v, "runs", previous)?.clone();
            ensure!(
                r["revisedBy"].is_null(),
                "Changes were already requested; continue from the latest round"
            );
            // Flagged and unreported instructions and newly collected changes are this round's
            // work. Instructions the agent already addressed travel along as finished work:
            // they keep their report and wait for approval, and the agent need not report them.
            let mut comments = vec![];
            let mut done = vec![];
            for c in v["comments"].as_array().unwrap() {
                let status = c["status"].as_str().unwrap_or("");
                let earlier = c["runId"] == previous;
                let snapshot = || {
                    let mut c = c.clone();
                    c.as_object_mut().unwrap().remove("history");
                    c
                };
                if (earlier && ["flagged", "unreported"].contains(&status))
                    || (c["forRun"] == previous && status == "draft")
                {
                    comments.push(snapshot());
                } else if earlier && status == "addressed" {
                    done.push(snapshot());
                }
            }
            ensure!(
                !requested.is_empty() || comments.iter().any(|c| c["forRun"] == previous),
                "Say what needs fixing"
            );
            ensure!(!comments.is_empty(), "Nothing in this task is left to change");
            let agent = r["agent"].as_str().context("Missing agent")?;
            let round = r["round"].as_u64().unwrap_or(1) + 1;
            let id = crate::random_token()[..16].to_string();
            let branch = format!("peekumi/run-{id}");
            let start = format!(
                "Round {round}. Start from {base}, the last commit of the previous round on {}. That work is already committed: build on it rather than starting over.",
                r["branch"].as_str().unwrap_or("")
            );
            let brief = r["brief"].as_str().unwrap_or("");
            let graph = r["graph"] == true;
            let task = self.task_text(agent, &id, &branch, &start, requested, brief, &comments, &done, &rules, graph, &section);
            for snapshot in &done {
                let c = find_mut(v, "comments", snapshot["id"].as_str().unwrap())?;
                c["runId"] = json!(id);
                event(c, "owner");
            }
            for snapshot in &comments {
                let c = find_mut(v, "comments", snapshot["id"].as_str().unwrap())?;
                c["status"] = json!("with_agent");
                c["runId"] = json!(id);
                c["report"] = Value::Null;
                c.as_object_mut().unwrap().remove("forRun");
                event(c, "owner");
            }
            find_mut(v, "runs", previous)?["revisedBy"] = json!(id);
            let next = json!({"id":id,"agent":agent,"model":r["model"],"effort":r["effort"],"graph":graph,"branch":branch,"base":base,"start":rule_start,"watched":self.watched,"brief":brief,"feedback":requested,"comments":comments,"done":done,"rules":rules,"task":task,"status":"starting","createdAt":now(),"startedAt":now(),"results":[],"revises":previous,"round":round,"reportHash":crate::hash::hash(token.as_bytes())});
            list(v, "runs").push(next.clone());
            Ok(next)
        })?;
        Ok((run, token))
    }
    /// Reads one internal run, including its credential hash for the reporting boundary.
    pub fn run(&self, id: &str) -> Result<Value> {
        Ok(find(&self.read()?, "runs", id)?.clone())
    }
    /// Persists runner progress without exposing reporting authority to the browser.
    pub fn patch_run(&self, id: &str, patch: Value) -> Result<Value> {
        self.update(|v| {
            let r = find_mut(v, "runs", id)?;
            for (k, val) in patch.as_object().unwrap() {
                r[k] = val.clone();
            }
            Ok(r.clone())
        })
    }
    /// Ends a run and marks every unanswered comment Unreported;
    /// reports are never auto-verified.
    pub fn finish(&self, id: &str, status: &str, message: &str, results: Value) -> Result<Value> {
        let mut stopped_by_owner = false;
        let done = self.update(|v| {
            let r = find_mut(v, "runs", id)?;
            stopped_by_owner = r["cancelRequested"] == true;
            r["status"] = json!(status);
            r["message"] = json!(message);
            r["finishedAt"] = json!(now());
            r["results"] = results;
            r["reportHash"] = Value::Null;
            for c in list(v, "comments") {
                if c["runId"] == id && c["status"] == "with_agent" {
                    c["status"] = json!("unreported");
                    event(c, "runner");
                }
            }
            Ok(json!({"ok":true}))
        })?;
        // When an agent finishes with new commits and the start commit defines checks,
        // start an offline sandboxed verification run automatically (never auto-prepare).
        if status == "completed"
            && let Ok(run) = self.run(id)
            && let Some(head) = run["results"]
                .as_array()
                .and_then(|list| list.last())
                .and_then(Value::as_str)
            && let Ok(start) = self.start_of(&run)
            && crate::verify::has_checks_at(&self.repo, &start)
        {
            let acceptance = run["acceptanceCheck"].as_object().and_then(|_| {
                crate::rules::parse_acceptance(&json!({
                    "command": run["acceptanceCheck"]["command"],
                    "expectFailOnStart": run["acceptanceCheck"]["expectFailOnStart"],
                    "timeoutSeconds": run["acceptanceCheck"]["timeoutSeconds"],
                }))
                .ok()
            });
            let _ = crate::verify::start_background(crate::verify::Request {
                repo: self.repo.clone(),
                state: self.state.clone(),
                start,
                head: head.to_string(),
                working_tree: false,
                prepare: false,
                trigger: "auto".into(),
                run_id: Some(id.to_string()),
                config_ref: None,
                trial_head_checks: false,
                acceptance,
            });
        }
        // The owner who stopped a run knows that it stopped.
        if !stopped_by_owner && let Ok(run) = self.run(id) {
            let (title, body) = match status {
                "completed" => (
                    "Task ready for review",
                    "The agent finished. Review its work.",
                ),
                "cancelled" => ("Task stopped", "The task reached its one-hour limit."),
                _ => ("Task needs you", message),
            };
            self.notify(&run, title, body);
        }
        Ok(done)
    }
    /// Tells the owner's devices about `run` (see the push module): `title`, then the run's
    /// name and `detail`. The notification opens the run; a newer one for the same run
    /// replaces it.
    pub fn notify(&self, run: &Value, title: &str, detail: &str) {
        let name = run["title"]
            .as_str()
            .or_else(|| run["comments"][0]["text"].as_str())
            .unwrap_or("");
        let name: String = name.lines().next().unwrap_or("").chars().take(80).collect();
        let detail: String = detail.chars().take(160).collect();
        let body = [name.trim(), detail.trim()]
            .into_iter()
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let id = run["id"].as_str().unwrap_or("");
        self.notify_link(title, &body, &format!("task={id}"), &format!("run-{id}"));
    }
    /// Tells the owner's devices `title` and `body` (see the push module). The notification
    /// opens this repository with `query` in the address (for example `task=<id>`); a newer
    /// notification with the same `tag` replaces it.
    pub fn notify_link(&self, title: &str, body: &str, query: &str, tag: &str) {
        let mut url = String::from("/?");
        if !self.repository_id.is_empty() {
            url += &format!("repo={}&", self.repository_id);
        }
        url += query;
        crate::push::notify(
            &self.secrets,
            json!({"title": title, "body": body, "url": url, "tag": tag}),
        );
    }
    /// Accepts only reports for this active run and commits actually reachable from its branch.
    pub fn report(&self, id: &str, token: &str, tool: &str, args: &Value) -> Result<Value> {
        self.update(|v|{
            let run=find(v,"runs",id)?.clone();
            ensure!(active(&run) && crate::equal(run["reportHash"].as_str().unwrap_or(""),&crate::hash::hash(token.as_bytes())),"Run reporting credential rejected");
            if tool=="get_run" { let mut r=run;
                r.as_object_mut().unwrap().remove("reportHash");
                return Ok(r);
            }
            ensure!(["resolve_comment","flag_comment"].contains(&tool),"Unknown reporting tool");
            let cid=text(args,"comment_id",64)?;
            let c=find(v,"comments",cid)?;
            ensure!(c["runId"]==id && c["status"]=="with_agent","Comment is not awaiting this run");
            let report=if tool=="resolve_comment"{
                let sha=self.resolve(text(args,"commit_sha",256)?)?;
                ensure!(run["base"]!=sha,"Report must reference a new commit");
                self.git(&["merge-base","--is-ancestor",run["base"].as_str().unwrap(),&sha])?;
                self.git(&["merge-base","--is-ancestor",&sha,run["branch"].as_str().unwrap()])?;
                let trailers=self.git(&["show","-s","--format=%(trailers:only,unfold)",&sha])?;
                // Commits from runs started before the rename carry Strata- trailers; both are accepted.
                let missing:Vec<String>=[format!("Run: {id}"),format!("Comment: {cid}"),format!("Agent: {}",run["agent"].as_str().unwrap())].into_iter()
                    .filter(|required|!trailers.lines().any(|l|l==format!("Peekumi-{required}")||l==format!("Strata-{required}")))
                    .map(|required|format!("Peekumi-{required}")).collect();
                // Git reads trailers only from the last paragraph, so the error says what it found.
                ensure!(missing.is_empty(),"Commit is missing required attribution trailers: {}. Git found these trailers: {}. Put all trailers together in the last paragraph of the message, with no blank line between them, then amend the commit and report again",
                    missing.join(", "),if trailers.trim().is_empty(){"none".to_string()}else{trailers.trim().lines().collect::<Vec<_>>().join(", ")});
                json!({"commit":sha,"note":text(args,"note",12000)?,"checks":text(args,"checks",20000)?,"at":now(),"agent":run["agent"]})
            }else{json!({"reason":text(args,"reason",12000)?,"at":now(),"agent":run["agent"]})};
            let c=find_mut(v,"comments",cid)?;
            c["report"]=report;
            c["status"]=json!(if tool=="resolve_comment"{"addressed"}else{"flagged"});
            event(c,"agent");
            Ok(c.clone())
        })
    }
}
/// True unless `PEEKUMI_TASK_GRAPH=0`: new tasks get the read-only code graph tools.
pub fn graph_enabled() -> bool {
    std::env::var("PEEKUMI_TASK_GRAPH").map_or(true, |v| v != "0")
}
/// True unless `PEEKUMI_TASK_GRAPH` is `0` or `tools`: new tasks also get the repository map
/// in their text (the native form).
pub fn graph_in_text() -> bool {
    graph_enabled() && std::env::var("PEEKUMI_TASK_GRAPH").map_or(true, |v| v != "tools")
}
impl Workflow {
    /// The repository map for a task with `comments` at `base`, when tasks have it in their text.
    pub(crate) fn graph_section(&self, comments: &[Value], base: &str) -> String {
        if !graph_in_text() {
            return String::new();
        }
        self.briefing
            .get()
            .map(|write| write(comments, base))
            .unwrap_or_default()
    }
}
/// Active and interrupted runs hold the repository slot until the supervisor closes them.
pub fn active(r: &Value) -> bool {
    crate::lifecycle::active(r["status"].as_str().unwrap_or(""))
}
/// The agents' part of the API (see the agents module), with the server's settings.
impl Workflow {
    /// What the agent providers read from this store's settings.
    pub fn agent_settings(&self) -> agents::Settings<'_> {
        agents::Settings {
            claude: &self.claude,
            codex: &self.codex,
            secrets: &self.secrets,
        }
    }
    /// The default choice for `job`: Claude Code with the server's Ask model and effort for
    /// Ask, and Codex with its own model for tasks.
    pub fn default_choice(&self, job: Job) -> Value {
        agents::default_choice(job, &self.ask_default)
    }
    /// The choice the app sent for `job` (`using: {agent, model, effort}`), checked: a known
    /// agent that can do the job, a safe model name or none, and `auto` or an effort word that
    /// the agent itself checks. Without one, the default.
    pub fn choice(&self, job: Job, using: &Value) -> Result<Value> {
        if using.is_null() {
            return Ok(self.default_choice(job));
        }
        let id = using["agent"].as_str().context("Choose an agent")?;
        let agent = agents::find(self.agent_settings(), id).context("Unknown agent")?;
        ensure!(
            agent.jobs().contains(&job),
            "{} cannot do this job",
            agent.label()
        );
        ensure!(
            agent.has_default_model() || using["model"].is_string(),
            "Choose a model for {} in Agents",
            agent.label()
        );
        let model = match &using["model"] {
            Value::Null => Value::Null,
            Value::String(name) => {
                let name = name.trim();
                ensure!(
                    agents::valid_model(name),
                    "Use only letters, digits and ._:/@-[] in a model name"
                );
                json!(name)
            }
            _ => anyhow::bail!("Invalid model"),
        };
        let effort = using["effort"].as_str().unwrap_or("auto");
        ensure!(
            !effort.is_empty()
                && effort.len() <= 16
                && effort.bytes().all(|b| b.is_ascii_lowercase()),
            "Unknown effort"
        );
        Ok(json!({"agent": id, "model": model, "effort": effort}))
    }
    /// `GET /api/agents`: every provider with its jobs, status and models for each job (each
    /// model with its effort levels), and the default choice for each job.
    /// `PUT /api/agents/openrouter-key` with `{key}` tests and saves an OpenRouter key;
    /// `DELETE` on the same path removes it. Both return the `GET` body.
    pub fn agents_route(&self, method: &str, path: &str, body: &Value) -> Result<Value> {
        if path == "/api/agents/openrouter-key" {
            let provider = agents::OpenRouter::new(&self.secrets);
            match method {
                "PUT" => provider.save_key(body["key"].as_str().context("Paste the key")?)?,
                "DELETE" => provider.remove_key()?,
                _ => anyhow::bail!("Unsupported key operation"),
            }
            return self.agents_route("GET", "/api/agents", &Value::Null);
        }
        ensure!(
            method == "GET" && path == "/api/agents",
            "Unsupported agents operation"
        );
        let agents: Vec<Value> = agents::registry(self.agent_settings())
            .iter()
            .map(|a| {
                let status = a.status();
                let mut models = json!({});
                let mut discovered = true;
                for job in a.jobs() {
                    let (list, found) = a.models(*job);
                    discovered &= found;
                    models[job.key()] = json!(list.iter().map(|m| json!({"id": m.id, "label": m.label, "note": m.note, "efforts": m.efforts, "defaultEffort": m.default_effort})).collect::<Vec<_>>());
                }
                json!({
                    "id": a.id(), "label": a.label(), "short": a.short(),
                    "jobs": a.jobs().iter().map(|j| j.key()).collect::<Vec<_>>(),
                    "defaultModel": a.has_default_model(),
                    "notes": {"ask": a.note(Job::Ask), "task": a.note(Job::Task)},
                    "key": a.key(),
                    "asksBeforeCommands": a.asks_before_commands(),
                    "capabilities": a.capabilities(),
                    "models": models,
                    "source": if discovered { "agent" } else { "built-in" },
                    "status": {"ready": status.ready, "reason": status.reason},
                })
            })
            .collect();
        Ok(json!({
            "agents": agents,
            "defaults": {"ask": self.default_choice(Job::Ask), "task": self.default_choice(Job::Task)},
        }))
    }
}
