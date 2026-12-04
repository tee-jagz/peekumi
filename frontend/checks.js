/**
 * @module Proposed checks: onboarding a repository with sandboxed verification checks.
 *
 * Opening the page reads an instant deterministic scan (`GET /api/checks/proposal?head=`) of
 * manifests, CI workflows, test folders, and locally installed runners, and presents a
 * `PickRow` checklist of check kinds with recommended kinds preselected. Confirming sends the
 * selected kinds to the Ask agent (`POST /api/checks/propose`) in the background, validates
 * every proposed check against `parse_checks()` on the server, and lets the owner edit or
 * deselect items before adding them to `.peekumi.json` through the normal task send sheet.
 */
import {
  Actions,
  Button,
  Disclosure,
  EmptyState,
  EvidenceItem,
  Group,
  InlineError,
  List,
  Note,
  PickRow,
  ProposalRow,
  Spinner,
  Stack,
  TextArea,
} from "./ui.js";

/** Creates the Proposed checks controller. */
export function createChecks({
  api,
  write,
  head,
  revision,
  using,
  agentName,
  send,
  saved,
  redraw,
  showing,
}) {
  const plural = (n, word) => `${n} ${word}${n === 1 ? "" : "s"}`;
  let shown = null;
  let polling = false;
  let timer = null;
  /** Lightweight scan cache per commit for the Details onboarding card. */
  const scanCache = new Map();

  function clearPoll() {
    if (timer) clearTimeout(timer);
    timer = null;
    polling = false;
  }

  function initKinds(scan, savedKinds) {
    if (Array.isArray(savedKinds) && savedKinds.length) {
      return new Set(savedKinds);
    }
    return new Set(
      (scan?.kinds || []).filter((k) => k.recommended).map((k) => k.id),
    );
  }

  function hydrateItems(state) {
    const map = new Map();
    for (const item of state.items || []) {
      map.set(item.id, {
        selected: !item.problem,
        text: JSON.stringify(item.check, null, 2),
        error: item.problem || "",
      });
    }
    return map;
  }

  function applyState(commit, data) {
    if (!shown || shown.commit !== commit) return;
    shown.scan = data.scan || shown.scan;
    if (shown.scan) scanCache.set(commit, { loading: false, scan: shown.scan });
    if (!shown.selectedKinds && shown.scan) {
      shown.selectedKinds = initKinds(shown.scan, data.selectedKinds);
    }
    shown.running = Boolean(data.running);
    shown.error = data.error || "";
    shown.provider = data.provider || "";
    shown.prepare = data.prepare || null;
    shown.prepareSummary = data.prepareSummary || "";
    shown.prepareProblem = data.prepareProblem || "";
    shown.prepareText = data.prepare
      ? JSON.stringify(data.prepare, null, 2)
      : "";
    shown.newTests = data.newTests || null;
    shown.newTestsProblem = data.newTestsProblem || "";
    shown.items = data.items || [];
    shown.excluded = data.excluded || [];
    if (shown.items.length || shown.excluded.length) {
      if (!shown.choices || shown.choices.size === 0) {
        shown.choices = hydrateItems(data);
      }
      if (shown.stage !== "pick" || shown.running) shown.stage = "proposals";
    } else if (shown.running) {
      shown.stage = "proposals";
    } else if (!shown.stage) {
      shown.stage = "pick";
    }
  }

  async function load(commit) {
    clearPoll();
    const cachedScan = scanCache.get(commit)?.scan || null;
    shown = {
      commit,
      scan: cachedScan,
      selectedKinds: cachedScan ? initKinds(cachedScan, null) : null,
      stage: "pick",
      running: false,
      busy: "",
      error: "",
      provider: "",
      prepare: null,
      prepareSummary: "",
      prepareProblem: "",
      prepareText: "",
      newTests: null,
      newTestsProblem: "",
      items: [],
      excluded: [],
      choices: new Map(),
      drafted: false,
      loading: true,
    };
    try {
      const data = await api(
        `/api/checks/proposal?${new URLSearchParams({ head: commit })}`,
      );
      if (shown?.commit !== commit) return;
      shown.loading = false;
      applyState(commit, data);
      if (data.items?.length || data.excluded?.length || data.running) {
        shown.stage = "proposals";
      }
      redraw();
      if (shown.running) follow(commit);
    } catch (e) {
      if (shown?.commit !== commit) return;
      shown.loading = false;
      shown.error = e.message;
      redraw();
    }
  }

  async function startPropose(commit) {
    if (!shown || shown.commit !== commit) return;
    const kinds = [...(shown.selectedKinds || [])];
    if (!kinds.length) return;
    clearPoll();
    shown.stage = "proposals";
    shown.running = true;
    shown.busy = "";
    shown.error = "";
    shown.items = [];
    shown.excluded = [];
    shown.choices = new Map();
    shown.drafted = false;
    redraw();
    try {
      const out = await write("/api/checks/propose", {
        head: commit,
        kinds,
        using: using(),
      });
      if (shown?.commit !== commit) return;
      if (out.busy) {
        shown.busy = out.busy;
        shown.running = false;
        redraw();
        timer = setTimeout(() => {
          if (showing() && shown?.commit === commit) startPropose(commit);
        }, 4000);
        return;
      }
      follow(commit);
    } catch (e) {
      if (shown?.commit !== commit) return;
      shown.running = false;
      shown.error = e.message;
      redraw();
    }
  }

  function follow(commit) {
    if (polling) return;
    polling = true;
    const tick = async () => {
      if (!showing() || shown?.commit !== commit) {
        polling = false;
        return;
      }
      try {
        const data = await api(
          `/api/checks/proposal?${new URLSearchParams({ head: commit })}`,
        );
        if (shown?.commit !== commit) {
          polling = false;
          return;
        }
        applyState(commit, data);
        redraw();
        if (shown.running) {
          timer = setTimeout(tick, 2500);
        } else {
          polling = false;
        }
      } catch (e) {
        if (shown?.commit === commit) {
          shown.running = false;
          shown.error = e.message;
          redraw();
        }
        polling = false;
      }
    };
    timer = setTimeout(tick, 2000);
  }

  async function validateItem(id) {
    const entry = shown?.choices?.get(id);
    if (!entry) return;
    let parsed;
    try {
      parsed = JSON.parse(entry.text);
    } catch (e) {
      entry.error = `Invalid JSON: ${e.message}`;
      entry.selected = false;
      redraw();
      return;
    }
    try {
      const out = await write("/api/checks/validate", { item: parsed });
      entry.error = out.valid ? "" : out.error || "Invalid check";
      if (entry.error) entry.selected = false;
    } catch (e) {
      entry.error = e.message;
      entry.selected = false;
    }
    redraw();
  }

  function pickedItems() {
    if (!shown?.items?.length) return [];
    const out = [];
    for (const item of shown.items) {
      const entry = shown.choices.get(item.id);
      if (!entry?.selected || entry.error) continue;
      try {
        out.push(JSON.parse(entry.text));
      } catch {
        // Ignored until valid JSON.
      }
    }
    return out;
  }

  function buildChecksConfig() {
    const items = pickedItems();
    const config = {};
    if (shown.prepare && !shown.prepareProblem) {
      try {
        config.prepare = JSON.parse(shown.prepareText || "null");
      } catch {
        config.prepare = shown.prepare;
      }
    }
    if (shown.newTests && !shown.newTestsProblem) {
      config.newTests = shown.newTests;
    }
    config.items = items;
    return config;
  }

  async function saveDraft() {
    const config = buildChecksConfig();
    if (!config.items.length) return [];
    const configFile = shown.scan?.configFile || ".peekumi.json";
    const text = [
      `Add this "checks" section to ${configFile} (keep any existing "version", "groups", and "rules" unchanged, or create ${configFile} with "version": 1, "groups": {}, "rules": [] if it does not exist yet). Do not change application code unless a small fix is needed for the check config itself.`,
      "",
      "```json",
      JSON.stringify({ checks: config }, null, 2),
      "```",
    ].join("\n");
    const comment = await write("/api/comments", {
      anchor: { kind: "file", path: configFile },
      sha: shown.commit,
      text,
    });
    shown.drafted = true;
    redraw();
    return [comment.id];
  }

  /** Reads or starts the lightweight scan for `commit`, returning `{loading, scan}`. */
  function scanFor(commit) {
    if (!commit || commit === "uncommitted") return null;
    if (!scanCache.has(commit)) {
      scanCache.set(commit, { loading: true, scan: null });
      api(`/api/checks/proposal?${new URLSearchParams({ head: commit })}`)
        .then((data) => {
          scanCache.set(commit, { loading: false, scan: data.scan || null });
          redraw();
        })
        .catch(() => scanCache.set(commit, { loading: false, scan: null }));
    }
    return scanCache.get(commit);
  }

  /** Invalidates cached scan (e.g. after a merge adds `.peekumi.json` checks). */
  function clearScan() {
    scanCache.clear();
  }

  function render(body) {
    const commit = revision();
    if (!commit || commit === "uncommitted") {
      head("Set up checks");
      body.append(
        EmptyState({
          title: "Commit changes or pick a branch commit first",
          text: "Check setup inspects a committed snapshot of the repository.",
        }),
      );
      return;
    }
    if (!shown || shown.commit !== commit) {
      load(commit);
    } else if (shown.running && !polling) {
      follow(commit);
    }

    if (shown.loading && !shown.scan) {
      head("Set up checks", { meta: "Scanning repository…" });
      body.append(Spinner("Scanning manifests and CI workflows"));
      return;
    }

    const scan = shown.scan;

    if (shown.stage === "pick") {
      const kinds = scan?.kinds || [];
      const recCount = kinds.filter((k) => k.recommended).length;
      const chosenCount = shown.selectedKinds?.size || 0;
      head("Set up checks", {
        meta: recCount
          ? `Choose what to check · ${recCount} recommended`
          : "Choose what to check",
      });
      if (shown.error) {
        body.append(
          InlineError({
            title: "Could not scan repository",
            text: shown.error,
          }),
        );
      }
      if (scan?.summary) {
        body.append(
          Note(`${scan.summary} Recommended checks are preselected.`),
        );
      }
      if (kinds.length) {
        body.append(
          List(
            ...kinds.map((k) =>
              PickRow({
                title: k.recommended ? `${k.label} · Recommended` : k.label,
                meta: k.detail,
                checked: shown.selectedKinds?.has(k.id) ?? false,
                onChange: (on) => {
                  if (!shown.selectedKinds) shown.selectedKinds = new Set();
                  if (on) shown.selectedKinds.add(k.id);
                  else shown.selectedKinds.delete(k.id);
                  redraw();
                },
              }),
            ),
          ),
        );
      }
      body.append(
        Actions(
          {},
          Button({
            label: chosenCount
              ? `Propose ${plural(chosenCount, "check")}`
              : "Choose at least one check",
            variant: "primary",
            block: true,
            disabled: !chosenCount,
            onClick: () => startPropose(commit),
          }),
        ),
      );
      if (shown.items.length || shown.excluded.length) {
        body.append(
          Actions(
            {},
            Button({
              label: "View previous proposals",
              variant: "plain",
              onClick: () => {
                shown.stage = "proposals";
                redraw();
              },
            }),
          ),
        );
      }
      return;
    }

    if (shown.running || shown.busy) {
      head("Proposed checks", {
        meta: "Reading manifests and CI…",
        mood: "working",
      });
      if (scan?.summary) body.append(Note(scan.summary));
      body.append(
        Spinner(
          shown.busy ||
            `${agentName() || "The agent"} is designing sandboxed checks…`,
        ),
        Note(
          "You can leave this page. Peekumi notifies you when the checks are ready.",
        ),
      );
      return;
    }

    if (shown.error) {
      head("Proposed checks", { mood: "stopped" });
      body.append(
        InlineError({
          title: "Check proposal stopped",
          text: shown.error,
        }),
        Actions(
          {},
          Button({
            label: "Try again",
            variant: "primary",
            onClick: () => startPropose(commit),
          }),
          Button({
            label: "Change check kinds",
            variant: "secondary",
            onClick: () => {
              shown.stage = "pick";
              shown.error = "";
              redraw();
            },
          }),
        ),
      );
      return;
    }

    const validCount = shown.items.filter(
      (i) => !shown.choices.get(i.id)?.error,
    ).length;
    const picked = pickedItems();
    head("Proposed checks", {
      meta: `${plural(validCount, "check")} found · validated`,
      mood: validCount ? "ready" : "",
    });
    if (scan?.summary) body.append(Note(scan.summary));
    if (shown.prepare) {
      body.append(
        Disclosure(
          {
            summary:
              shown.prepareSummary ||
              "One-time dependency cache (runs before offline checks)",
            key: "checks-prepare",
          },
          Note(
            "Downloads dependencies once into a private cache. Check runs themselves have no network access.",
          ),
          shown.prepareProblem &&
            InlineError({
              title: "Setup command needs a fix",
              text: shown.prepareProblem,
            }),
          TextArea({
            label: "Prepare configuration",
            value: shown.prepareText,
            rows: 6,
            code: true,
            onInput: (e) => {
              shown.prepareText = e.target.value;
            },
          }),
        ),
      );
    }

    if (shown.items.length) {
      body.append(
        Group(
          { title: "Ready to add" },
          Stack(
            ...shown.items.map((item) => {
              const entry = shown.choices.get(item.id) || {
                selected: false,
                text: JSON.stringify(item.check, null, 2),
                error: item.problem || "",
              };
              const disabled = Boolean(entry.error) || shown.drafted;
              return ProposalRow(
                {
                  sentence: item.name,
                  meta: item.meta || "",
                  breaks: null,
                  checked: Boolean(entry.selected) && !entry.error,
                  disabled,
                  done: shown.drafted,
                  name: `Select check ${item.name}`,
                  editLabel: "Edit check",
                  editOpen: Boolean(entry.error),
                  editor: TextArea({
                    label: `Check ${item.id}`,
                    value: entry.text,
                    rows: 8,
                    code: true,
                    onInput: (e) => {
                      entry.text = e.target.value;
                    },
                    onChange: () => validateItem(item.id),
                  }),
                  onToggle: (e) => {
                    entry.selected = e.target.checked;
                    redraw();
                  },
                },
                item.why && Note(item.why),
                entry.error &&
                  InlineError({ title: "Refused", text: entry.error }),
              );
            }),
          ),
        ),
      );
    } else {
      body.append(
        EmptyState({
          title: "No offline sandbox checks proposed",
          text: "Everything detected required external services. You can still adjust check kinds and try again.",
        }),
      );
    }

    body.append(
      Actions(
        {},
        Button({
          label: shown.drafted
            ? "Added as draft"
            : `Add ${plural(picked.length, "check")} with an agent`,
          variant: "primary",
          disabled: !picked.length || shown.drafted,
          onClick: async () => {
            const ids = await saveDraft();
            if (ids.length) send(ids);
          },
        }),
        Button({
          label: "Save as draft",
          variant: "secondary",
          disabled: !picked.length || shown.drafted,
          onClick: async () => {
            const ids = await saveDraft();
            if (ids.length) saved(ids.length);
          },
        }),
        Button({
          label: "Change check kinds",
          variant: "plain",
          onClick: () => {
            shown.stage = "pick";
            redraw();
          },
        }),
      ),
    );

    if (shown.excluded.length) {
      body.append(
        Disclosure(
          {
            summary: `Left out — needs external services (${shown.excluded.length})`,
            key: "checks-excluded",
          },
          ...shown.excluded.map((e) =>
            EvidenceItem({
              label: e.name,
              outcome: "Skipped",
              tone: "quiet",
              meta: e.reason,
            }),
          ),
        ),
      );
    }
  }

  return { render, scanFor, clearScan };
}
