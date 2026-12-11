/**
 * @module Unified Verification Receipts view for the read-only companion PWA.
 *
 * Reads merged CLI/MCP (`<repo>/.peekumi/verify/runs`) and PWA verification receipts from
 * `GET /api/verify/runs`, drives the header status pill (`#openReceipts`), and renders
 * checks (with inline E2E screenshot previews), static rules, secrets, CRAP risk,
 * probabilistic agent reviews (with server-logged probe proofs), and blind spots using
 * `frontend/ui.js` components only.
 */
import {
  Actions,
  ArtifactGallery,
  Button,
  Command,
  Disclosure,
  EmptyState,
  EvidenceItem,
  EvidenceSection,
  List,
  Note,
  ProvenanceChips,
  Row,
  Spinner,
  Stack,
} from "./ui.js";

const IMAGE_EXT = /\.(png|jpe?g|webp)$/i;

function fmtDuration(ms) {
  if (!ms || ms < 1) return "";
  if (ms < 1000) return `${ms}ms`;
  if (ms < 60_000) return `${(ms / 1000).toFixed(1)}s`;
  const s = Math.round(ms / 1000);
  return `${Math.floor(s / 60)}m${s % 60}s`;
}

function fmtAge(ts) {
  if (!ts) return "";
  const secs = Math.max(0, Math.round((Date.now() - ts) / 1000));
  if (secs < 60) return "just now";
  if (secs < 3600) return `${Math.floor(secs / 60)}m ago`;
  if (secs < 86_400) return `${Math.floor(secs / 3600)}h ago`;
  return `${Math.floor(secs / 86_400)}d ago`;
}

function receiptBadge(run) {
  const state = run?.state || "unknown";
  const secrets = run?.secrets?.count || 0;
  const rules = run?.rules;
  const addedBreaks = rules?.addedCount ?? rules?.added?.length ?? 0;
  const rulesInvalid = rules?.configState === "invalid";
  const rulesDegraded = rules?.state === "degraded";
  const reviews = Array.isArray(run?.reviews) ? run.reviews : [];
  const blockingFail = reviews.some(
    (r) => r.mode === "blocking" && r.verdict === "fail",
  );
  const blockingPend = reviews.some(
    (r) => r.mode === "blocking" && r.status === "pending",
  );
  if (
    state === "failed" ||
    secrets > 0 ||
    addedBreaks > 0 ||
    rulesInvalid ||
    blockingFail
  ) {
    return { text: "FAIL", tone: "bad", pill: "✗ FAIL" };
  }
  if (state === "blocked") {
    return { text: "BLOCKED", tone: "bad", pill: "! BLOCKED" };
  }
  if (rulesDegraded) {
    return { text: "DEGRADED", tone: "open", pill: "! DEGRADED" };
  }
  if (blockingPend) {
    return { text: "REVIEW", tone: "open", pill: "! REVIEW" };
  }
  if (state === "skipped") {
    return { text: "SKIPPED", tone: "quiet", pill: "~ SKIP" };
  }
  if (state === "inconclusive") {
    return { text: "INCONCLUSIVE", tone: "open", pill: "~ INCONC" };
  }
  return { text: "PASS", tone: "good", pill: "✓ PASS" };
}

function checkOutcome(c) {
  const obs = c.observed || "unknown";
  if (obs === "skipped") return { label: "skip", tone: "quiet" };
  if (obs === "weak_test") return { label: "passed base", tone: "bad" };
  if (obs === "inconclusive") return { label: "inconclusive", tone: "open" };
  if (obs === "fail_to_pass") return { label: "fail→pass", tone: "good" };
  if (obs === "timed_out") return { label: "timeout", tone: "bad" };
  if (obs === "blocked") return { label: "blocked", tone: "bad" };
  if (c.matched) {
    const out = String(c.output || "");
    const sig = out
      .split("\n")
      .reverse()
      .map((l) => l.trim())
      .find((l) => l.startsWith("PEEKUMI_SIGNAL:"));
    if (sig) {
      return {
        label: sig.slice("PEEKUMI_SIGNAL:".length).trim().slice(0, 24),
        tone: "good",
      };
    }
    const id = String(c.id || "");
    const passedMatch = out.match(/(\d+)\s+passed|ℹ\s+pass\s+(\d+)/);
    if (passedMatch) {
      return {
        label: `${passedMatch[1] || passedMatch[2]} passed`,
        tone: "good",
      };
    }
    if (out.includes("no new UI outside")) {
      return { label: "0 new debt", tone: "good" };
    }
    if (
      out.includes("All matched files use Prettier") ||
      id.includes("fmt") ||
      id.includes("prettier")
    ) {
      return { label: "clean", tone: "good" };
    }
    if (id.includes("clippy")) {
      return { label: "0 warnings", tone: "good" };
    }
    return { label: "passed", tone: "good" };
  }
  return { label: "failed", tone: "bad" };
}

function firstErrorLine(output) {
  const lines = String(output || "")
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
  const hit = lines.find((l) =>
    /Error|Exception|FAIL|assert|error\[|denied|Cannot find|No such file/i.test(
      l,
    ),
  );
  return (hit || lines[0] || "").slice(0, 120);
}

/** Creates the unified Receipts controller for the companion PWA. */
export function createReceipts({
  api,
  onNavigateFile = () => {},
  onStatusChange = () => {},
  redraw = () => {},
}) {
  let runs = [];
  let selectedId = null;
  let loading = false;
  let errorText = "";

  function activeRun() {
    if (!runs.length) return null;
    return runs.find((r) => r.id === selectedId) || runs[0];
  }

  function notifyHeader() {
    const latest = runs[0];
    if (!latest) {
      onStatusChange({ pill: "Receipts", tone: "quiet", count: 0 });
      return;
    }
    const b = receiptBadge(latest);
    onStatusChange({ pill: b.pill, tone: b.tone, count: runs.length });
  }

  async function refresh() {
    loading = true;
    errorText = "";
    try {
      const data = await api("/api/verify/runs");
      runs = Array.isArray(data?.runs) ? data.runs : [];
      if (selectedId && !runs.some((r) => r.id === selectedId)) {
        selectedId = runs[0]?.id || null;
      } else if (!selectedId && runs[0]) {
        selectedId = runs[0].id;
      }
      notifyHeader();
    } catch (e) {
      errorText = e?.message || "Could not load receipts";
    } finally {
      loading = false;
      redraw();
    }
  }

  function renderRun(run) {
    const badge = receiptBadge(run);
    const startShort = (run.start || "").slice(0, 7) || "start";
    const headLabel = run.headIsWorktree
      ? `working-tree (${(run.workingTreePaths || []).length} files)`
      : (run.head || "").slice(0, 7) || "head";
    const chips = [
      { text: `${startShort} → ${headLabel}` },
      { text: run.sandbox?.engine || "sandbox" },
      run.configCommit && { text: `cfg ${run.configCommit.slice(0, 7)}` },
      run.sandbox?.loopback === "opt_in" && {
        text: "loopback",
        tone: "open",
      },
      { text: run.origin === "cli" ? "CLI" : "PWA" },
      run.finishedAt && { text: fmtAge(run.finishedAt) },
    ];

    const sections = [
      EvidenceSection(
        {
          title: `Receipt ${run.id}`,
          tone: badge.tone,
          summary: badge.text,
        },
        ProvenanceChips(chips),
        run.reason ? Note(run.reason) : null,
      ),
    ];

    // CHECKS
    const checks = Array.isArray(run.checks) ? run.checks : [];
    if (checks.length) {
      const passed = checks.filter((c) => c.matched).length;
      const checkTone = checks.some(
        (c) => !c.matched && !["skipped", "inconclusive"].includes(c.observed),
      )
        ? "bad"
        : checks.some((c) => c.observed === "inconclusive")
          ? "open"
          : "good";
      const items = checks.flatMap((c) => {
        const out = checkOutcome(c);
        const dur = fmtDuration(c.durationMs);
        const metaParts = [
          dur,
          c.layer,
          c.loopback ? "loopback" : "",
          c.observed === "inconclusive" ? firstErrorLine(c.output) : "",
        ].filter(Boolean);
        const row = EvidenceItem({
          label: c.name || c.id || "Check",
          outcome: out.label,
          tone: out.tone,
          meta: metaParts.join(" · "),
        });
        const extras = [];
        const imgs = (c.artifacts || [])
          .filter((a) => a.state === "captured" && IMAGE_EXT.test(a.path || ""))
          .map((a) => ({
            label: a.path.split("/").pop(),
            src: `/api/verify/runs/${encodeURIComponent(run.id)}/artifacts/${encodeURIComponent(c.id)}/${a.path
              .split("/")
              .map(encodeURIComponent)
              .join("/")}`,
          }));
        if (imgs.length) extras.push(ArtifactGallery(imgs));
        if (!c.matched && c.observed !== "skipped" && c.output) {
          extras.push(
            Disclosure(
              { summary: "Show output", key: `out:${run.id}:${c.id}` },
              Command(String(c.output).slice(-4000)),
            ),
          );
        }
        return [row, ...extras];
      });
      sections.push(
        EvidenceSection(
          {
            title: "Checks",
            tone: checkTone,
            summary: `${passed}/${checks.length}`,
          },
          ...items,
        ),
      );
    }

    // RULES
    if (run.rules && typeof run.rules === "object") {
      const r = run.rules;
      const added = Array.isArray(r.added) ? r.added : [];
      const count = r.ruleCount ?? r.rules ?? 0;
      const tone =
        r.configState === "invalid" || added.length > 0
          ? "bad"
          : r.state === "degraded"
            ? "open"
            : "good";
      sections.push(
        EvidenceSection(
          {
            title: "Rules",
            tone,
            summary: added.length
              ? `${added.length} break${added.length === 1 ? "" : "s"}`
              : `${count} clean`,
          },
          ...(added.length
            ? added.map((b) =>
                EvidenceItem({
                  label: `${b.source?.path || ""} → ${b.target?.path || ""}`,
                  outcome: b.rule || "break",
                  tone: "bad",
                  meta: b.kind || "uses",
                  onClick: b.source?.path
                    ? () => onNavigateFile(b.source.path)
                    : null,
                }),
              )
            : [Note(`${count} rules checked · 0 added breaks`)]),
        ),
      );
    }

    // SECRETS
    const secrets = run.secrets?.findings || [];
    if (secrets.length) {
      sections.push(
        EvidenceSection(
          {
            title: "Secrets",
            tone: "bad",
            summary: `${secrets.length} leaked`,
          },
          ...secrets.map((f) =>
            EvidenceItem({
              label: `${f.path}:${f.line || 1}`,
              outcome: f.kind || "secret",
              tone: "bad",
              onClick: f.path ? () => onNavigateFile(f.path) : null,
            }),
          ),
        ),
      );
    }

    // CRAP RISK
    if (run.crap && run.crap.functionsMeasured > 0) {
      const risky = run.crap.topRisky || [];
      sections.push(
        EvidenceSection(
          {
            title: "CRAP risk",
            tone: risky.length ? "bad" : "good",
            summary: risky.length
              ? `${risky.length} risky`
              : `${run.crap.functionsMeasured} fn ok`,
          },
          ...(risky.length
            ? risky.map((f) =>
                EvidenceItem({
                  label: `${f.path}::${f.name}`,
                  outcome: Number(f.crap || 0).toFixed(1),
                  tone: "bad",
                  onClick: f.path ? () => onNavigateFile(f.path) : null,
                }),
              )
            : [
                Note(
                  `${run.crap.functionsMeasured} changed functions measured`,
                ),
              ]),
        ),
      );
    }

    // AGENT REVIEWS (probabilistic)
    const reviews = Array.isArray(run.reviews) ? run.reviews : [];
    if (reviews.length) {
      const revTone = reviews.some(
        (r) => r.mode === "blocking" && r.verdict === "fail",
      )
        ? "bad"
        : reviews.some(
              (r) =>
                r.verdict === "warn" ||
                (r.mode === "blocking" && r.status === "pending"),
            )
          ? "open"
          : "good";
      const revNodes = reviews.flatMap((rev) => {
        const status = rev.status || "pending";
        const verdict = rev.verdict || "";
        const outcome =
          status === "skipped"
            ? "skip"
            : status === "pending"
              ? "pending"
              : verdict === "warn" && rev.downgradedFromFail
                ? "unproved"
                : verdict || status;
        const tone =
          verdict === "fail"
            ? "bad"
            : verdict === "pass"
              ? "good"
              : status === "skipped"
                ? "quiet"
                : "open";
        const meta = [
          rev.mode || "advisory",
          rev.source || "",
          rev.summary || "",
        ]
          .filter(Boolean)
          .join(" · ");
        const out = [
          EvidenceItem({
            label: rev.name || rev.id || "Review",
            outcome,
            tone,
            meta,
          }),
        ];
        for (const f of (rev.findings || []).slice(0, 3)) {
          out.push(
            EvidenceItem({
              label: `${f.path}${f.line ? `:${f.line}` : ""}`,
              outcome: "finding",
              tone: verdict === "fail" ? "bad" : "open",
              meta: f.message || "",
              onClick: f.path ? () => onNavigateFile(f.path) : null,
            }),
          );
        }
        if (rev.verifiedProbe?.command) {
          out.push(
            Command(
              `proved (exit ${rev.verifiedProbe.exitCode ?? 1}): ${rev.verifiedProbe.command}`,
            ),
          );
        }
        return out;
      });
      sections.push(
        EvidenceSection(
          {
            title: "Agent reviews (probabilistic)",
            tone: revTone,
            summary: `${reviews.length} layer${reviews.length === 1 ? "" : "s"}`,
          },
          ...revNodes,
        ),
      );
    }

    // BLIND SPOTS
    const spots = [];
    const addedUnres = run.rules?.limits?.addedInternalUnresolved || 0;
    if (addedUnres > 0) spots.push(`+${addedUnres} unresolved in diff`);
    const uncov = run.crap?.supportedUncoveredCount || 0;
    if (uncov > 0)
      spots.push(`CRAP: ${uncov} file${uncov === 1 ? "" : "s"} uncovered`);
    for (const key of ["tests", "ci", "config"]) {
      const files = run.tamper?.[key] || [];
      if (files.length) spots.push(`${key} edited: ${files.join(", ")}`);
    }
    const dyn = run.dynamicImportFiles || [];
    if (dyn.length) spots.push(`dynamic import/eval: ${dyn.join(", ")}`);
    const skippedChecks = checks.filter((c) => c.observed === "skipped");
    if (skippedChecks.length) {
      spots.push(
        `${skippedChecks.length} skipped (${skippedChecks.map((c) => c.name || c.id).join(", ")})`,
      );
    }
    sections.push(
      EvidenceSection(
        {
          title: "Blind spots",
          tone: spots.length ? "open" : "good",
          summary: spots.length ? String(spots.length) : "None",
        },
        ...(spots.length ? spots.map((s) => Note(s)) : [Note("None detected")]),
      ),
    );

    return sections;
  }

  function render(body) {
    const refreshBtn = Button({
      label: loading ? "Refreshing…" : "Refresh receipts",
      variant: "plain",
      disabled: loading,
      onClick: () => refresh(),
    });
    if (loading && !runs.length) {
      body.append(Spinner("Loading verification receipts"));
      return;
    }
    if (errorText && !runs.length) {
      body.append(
        EmptyState({
          title: "Receipts unavailable",
          text: errorText,
          action: refreshBtn,
        }),
      );
      return;
    }
    const run = activeRun();
    if (!run) {
      body.append(
        EmptyState({
          title: "No verification receipts yet",
          text: "Run `peekumi hook` or `peekumi verify` in this repo — CLI and MCP receipts appear here automatically.",
          action: refreshBtn,
        }),
      );
      return;
    }
    const content = [...renderRun(run)];
    if (runs.length > 1) {
      content.push(
        Disclosure(
          {
            summary: `Recent receipts (${runs.length})`,
            key: "recent-receipts",
          },
          List(
            ...runs.slice(0, 15).map((r) => {
              const b = receiptBadge(r);
              return Row({
                title: `${b.pill} · ${r.id}`,
                meta: [
                  r.headIsWorktree
                    ? "working-tree"
                    : (r.head || "").slice(0, 7),
                  r.origin === "cli" ? "CLI" : "PWA",
                  fmtAge(r.finishedAt || r.startedAt),
                ]
                  .filter(Boolean)
                  .join(" · "),
                onClick: () => {
                  selectedId = r.id;
                  redraw();
                },
              });
            }),
          ),
        ),
      );
    }
    content.push(Actions({}, refreshBtn));
    body.append(Stack(...content));
  }

  function latestSummary() {
    const latest = runs[0];
    if (!latest) return null;
    return { run: latest, badge: receiptBadge(latest) };
  }

  return { refresh, render, latestSummary };
}
