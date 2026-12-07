import assert from "node:assert/strict";
import { mkdir, writeFile, rm } from "node:fs/promises";
import path from "node:path";
import { chromium } from "@playwright/test";
import { fixture, waitFor } from "./workflow-support.mjs";
let browser;
try {
  browser = await chromium.launch({ headless: true });
  await mkdir("test-results", { recursive: true });
  for (const viewport of [
    { width: 390, height: 844 },
    { width: 1366, height: 768 },
  ]) {
    const f = await fixture();
    // Each viewport starts with no saved conversation from the previous one.
    await f.req("/api/ask/history", { messages: [] }, "PUT");
    const page = await browser.newPage({ viewport, reducedMotion: "reduce" });
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    try {
      await page.goto(f.server.url + "/#token=" + f.server.token);
      await page
        .locator('.sheet[data-front="true"] .pk-card')
        .first()
        .waitFor();
      assert.ok(await page.locator("#timeRail").isHidden());
      assert.equal(await page.locator(".sheet.peek").count(), 0);
      if (viewport.width < 900) {
        assert.equal(
          await page.locator("#panel").getAttribute("data-height"),
          "peek",
        );
        const map = await page.locator("#stage").boundingBox();
        assert.ok(
          map.height > viewport.height * 0.5,
          "Peek leaves most of the phone for the map",
        );
        await page.screenshot({ path: "test-results/sheet-peek.png" });
        await page
          .getByLabel("Ask, or describe a change")
          .fill("Keep my question while resizing");
        const anchor = await page.locator("#dockContext").textContent();
        const handle = page.locator("#sheetHandle");
        const bounds = await handle.boundingBox();
        await page.mouse.move(
          bounds.x + bounds.width / 2,
          bounds.y + bounds.height / 2,
        );
        const startHeight = (await page.locator("#panel").boundingBox()).height;
        await page
          .locator(".pk-map-viewport")
          .evaluate((el) => (el.dataset.dragIdentity = "preserved"));
        const originalTransform = await page
          .locator(".pk-map-viewport > .pk-map-layer")
          .evaluate((el) => el.style.transform);
        await page.mouse.down();
        await page.mouse.move(
          bounds.x + bounds.width / 2,
          bounds.y + bounds.height / 2 - 30,
          { steps: 3 },
        );
        assert.equal(
          await page.locator("#helperTools").isVisible(),
          false,
          "Inspection controls remain hidden during a small drag out of peek",
        );
        const midHeight = (await page.locator("#panel").boundingBox()).height;
        assert.ok(
          Math.abs(midHeight - startHeight - 30) < 3,
          "Sheet follows the pointer before release",
        );
        assert.equal(
          await page
            .locator(".pk-map-viewport")
            .getAttribute("data-drag-identity"),
          "preserved",
        );
        assert.equal(
          await page
            .locator(".pk-map-viewport > .pk-map-layer")
            .evaluate((el) => el.style.transform),
          originalTransform,
        );

        await page.mouse.move(bounds.x + bounds.width / 2, bounds.y - 70, {
          steps: 6,
        });
        await page.mouse.up();
        assert.equal(
          await page.locator("#panel").getAttribute("data-height"),
          "half",
        );
        await page.screenshot({ path: "test-results/sheet-half.png" });
        await handle.focus();
        await page.keyboard.press("End");
        assert.equal(
          await page.locator("#panel").getAttribute("data-height"),
          "full",
        );
        await page.screenshot({ path: "test-results/sheet-full.png" });
        assert.equal(
          await page.getByLabel("Ask, or describe a change").inputValue(),
          "Keep my question while resizing",
        );
        assert.equal(await page.locator("#dockContext").textContent(), anchor);
        await page.keyboard.press("Home");
        // Losing pointer capture restores the original snap point without a stuck drag.
        const cancelBounds = await handle.boundingBox();
        await page.mouse.move(
          cancelBounds.x + cancelBounds.width / 2,
          cancelBounds.y + cancelBounds.height / 2,
        );
        await page.mouse.down();
        await page.mouse.move(
          cancelBounds.x + cancelBounds.width / 2,
          cancelBounds.y - 60,
          { steps: 3 },
        );
        await handle.evaluate((el) => el.releasePointerCapture(1));
        await page.mouse.up();
        await page.waitForFunction(
          () => !document.querySelector("#panel").dataset.dragging,
        );
        assert.equal(
          await page.locator("#panel").getAttribute("data-height"),
          "peek",
        );
        await page.emulateMedia({ reducedMotion: "no-preference" });
        await handle.focus();
        await page.keyboard.press("End");
        assert.ok(
          await page
            .locator("#panel")
            .evaluate((el) =>
              el.getAnimations().some((a) => a.playState === "running"),
            ),
          "Release and keyboard transitions animate",
        );
        await page.waitForFunction(
          () => !document.querySelector("#panel").dataset.settling,
        );
        await page.emulateMedia({ reducedMotion: "reduce" });
        await page.keyboard.press("Home");
        assert.equal(
          await page
            .locator("#panel")
            .evaluate((el) => el.getAnimations().length),
          0,
          "Reduced motion skips settling animation",
        );
        await page.getByLabel("Ask, or describe a change").fill("");
      }
      // The map's composer has no modes: one field, then Add as a change or Ask.
      assert.ok(await page.locator("#tabs").isHidden(), "No mode tabs");
      const save = page
        .locator("#composerHost")
        .getByRole("button", { name: "Add as a change", exact: true });
      assert.equal(
        await save.isDisabled(),
        true,
        "An empty change cannot be added",
      );
      assert.equal(
        await page
          .locator("#composerHost")
          .getByRole("button", { name: "Ask", exact: true })
          .isDisabled(),
        true,
        "An empty question cannot be asked",
      );
      const box = page.getByLabel("Ask, or describe a change");
      const oneLine = await box.evaluate((t) => t.offsetHeight);
      await box.fill("One\nTwo\nThree\nFour\nFive\nSix");
      const grown = await box.evaluate((t) => t.offsetHeight);
      assert.ok(grown > oneLine * 1.8, "The box grows with its text");
      assert.ok(grown < oneLine * 3.2, "and stops at about four lines");
      await box.fill("Make the implementation easier to review.");
      assert.equal(await save.isDisabled(), false);
      await save.click();
      // Adding keeps the map; Details counts the instruction, and leads to it.
      assert.equal(
        await page.locator("#panel").getAttribute("data-view"),
        "details",
        "An added change stays with its selection instead of jumping to Tasks",
      );
      // The tray in the sheet's title row counts the change and opens the send sheet.
      const tray = page.locator("#reviewActions .pk-tray");
      await tray.waitFor();
      // The tray is an icon with the count; its name says what it does.
      assert.equal(await tray.getAttribute("aria-label"), "1 change · Send");
      assert.equal((await tray.innerText()).trim(), "1");
      assert.equal(
        await page.locator("#runBar .runbar").count(),
        0,
        "The old drafts line under Details is gone",
      );
      if (
        viewport.width < 900 &&
        (await page.locator("#panel").getAttribute("data-height")) === "peek"
      )
        await page.locator("#sheetHandle").click();
      await page
        .locator(".instructions-here", { hasText: "1 instruction here" })
        .click();
      await page.locator(".workflow-card[data-comment-id]").waitFor();
      assert.equal(
        await page.locator(".workflow-card[data-comment-id]").count(),
        1,
      );
      await page.screenshot({
        path: `test-results/workflow-comments-${viewport.width}.png`,
      });
      await page.locator("#openTasks").click();
      assert.equal(await page.locator("#helperTools").isVisible(), false);
      // Tasks sends the same changes, through the same send sheet.
      await page
        .getByRole("button", { name: "Send 1 change", exact: true })
        .click();
      await page.locator('#panel[data-view="prepare"]').waitFor();
      await page.locator("#viewHead", { hasText: "Send 1 change" }).waitFor();
      assert.equal(await page.locator("label.pk-pick").count(), 1);
      assert.equal(
        await page.locator("label.pk-pick input").isChecked(),
        true,
        "Every waiting change is picked at first",
      );
      assert.match(
        await page.locator("label.pk-pick").innerText(),
        /Make the implementation easier to review/,
      );
      // The sheet makes the exact task by itself; Start task waits for it.
      const startTask = page.locator("#dispatchRun");
      assert.equal(await startTask.innerText(), "Start task");
      await page
        .locator(".pk-disclosure > summary", { hasText: "The exact task" })
        .waitFor();
      assert.equal(await startTask.isDisabled(), false);
      assert.equal(
        await page.getByRole("button", { name: "Preview task" }).count(),
        0,
        "There is no separate preview step",
      );
      // The extra instructions go into the exact task: leaving the field makes it again.
      await page
        .getByLabel("Extra instructions (optional)")
        .fill("Keep the current behavior. Explain your checks.");
      await page.getByLabel("Extra instructions (optional)").blur();
      await page.waitForFunction(() =>
        document
          .querySelector(".pk-disclosure .pk-command")
          ?.textContent.includes("Keep the current behavior"),
      );
      assert.match(
        await page.locator(".pk-disclosure .pk-command").textContent(),
        /Make the implementation easier to review/,
      );
      assert.equal(
        await page.locator(".pk-disclosure .pk-command").isVisible(),
        false,
        "The exact task is closed by default",
      );
      await page.screenshot({
        path: `test-results/workflow-preview-${viewport.width}.png`,
      });
      // The fixture agent keeps running while this file exists.
      await writeFile(f.state + "/hold", "");
      await page
        .getByRole("button", { name: "Start task", exact: true })
        .click();
      // While the agent works, Peek works in the Tasks button, visible from every view, and
      // tapping it opens that task.
      const tasks = page.locator("#openTasks");
      await page
        .locator(
          '#openTasks[data-cue="working"] .peek-mark[data-state="working"]',
        )
        .waitFor({ timeout: 15000 });
      assert.equal(
        await tasks.getAttribute("aria-label"),
        "Codex is working on a task",
      );
      await page
        .locator('#viewHead .task-peek[data-state="working"]')
        .waitFor({ timeout: 15000 });
      assert.equal(
        await page
          .locator('#viewHead .task-peek[data-state="working"]')
          .count(),
        1,
        "The running task shows Peek working too",
      );
      // Starting left the task open: the Tasks button opens the list over it, and pressed
      // again it goes back to the task.
      await tasks.click();
      await page
        .locator("#viewHead .view-title", { hasText: "Tasks" })
        .waitFor();
      await tasks.click();
      await page
        .locator('#viewHead .task-peek[data-state="working"]')
        .waitFor();
      await page.screenshot({
        path: `test-results/tasks-working-${viewport.width}.png`,
      });
      await rm(f.state + "/hold", { force: true });
      // When it finishes, Peek hops once and the usual icon returns in the accent colour.
      await page
        .locator('#openTasks[data-cue="ready"]')
        .waitFor({ timeout: 20000 });
      await page.waitForFunction(
        () =>
          !document.querySelector("#openTasks .peek-mark") &&
          document.querySelector("#openTasks svg"),
        null,
        { timeout: 5000 },
      );
      // A task's dock has no modes: it is the box for changes to this task.
      assert.ok(await page.locator("#tabs").isHidden());
      assert.ok(
        await page
          .locator("#viewHead")
          .getByRole("button", { name: "Back", exact: true })
          .isVisible(),
      );
      // Keeping diagnostics open must not freeze the terminal state or review actions.
      // Main has not moved, so the merge would go through: one button approves and merges.
      await page.locator(".diagnostics > summary").click();
      await page.locator("#approveMerge").waitFor({ timeout: 20000 });
      assert.equal(
        await page.locator("#approveMerge").innerText(),
        "Approve and merge",
      );
      assert.equal(
        await page.locator(".diagnostics").evaluate((d) => d.open),
        true,
      );
      assert.equal(
        await page.locator(".diagnostics .taskpre").first().isVisible(),
        false,
      );
      await page.locator(".diagnostics > summary").click();
      assert.equal(
        await page.locator("#openTasks").getAttribute("data-ready"),
        "true",
      );
      const completed = (await f.req("/api/workflow")).runs.find(
        (r) => r.status === "completed",
      );
      // Explore changes shows the agent's whole branch on the map, compared with where the
      // task started, and a chip leads back to the task and the previous view.
      const explore = async () => {
        await page
          .getByRole("button", { name: "Explore changes", exact: true })
          .click();
        await page.waitForFunction(
          () =>
            !document.querySelector("#branchPicker").disabled &&
            document
              .querySelector("#branchPicker")
              .value.startsWith("refs/heads/peekumi/"),
        );
      };
      await explore();
      assert.equal(
        await page.locator("#branchPicker").inputValue(),
        "refs/heads/" + completed.branch,
      );
      // The long run branch name shortens; it never runs under the header buttons, and
      // the compared commits stay fully visible.
      const header = await page.evaluate(() => {
        const box = (s) => document.querySelector(s).getBoundingClientRect();
        const line = box("#revisionDetails > summary"),
          actions = box(".top-actions"),
          compare = box("#revisionSummary .rev-compare"),
          summary = box("#revisionSummary");
        // Beside the buttons (desktop) or on its own row under them (phone), never under them.
        return {
          clear:
            line.right <= actions.left + 1 || line.top >= actions.bottom - 1,
          whole: compare.right <= summary.right + 1,
        };
      });
      assert.deepEqual(header, { clear: true, whole: true });
      assert.equal((await f.git("rev-parse", "HEAD")).toString().trim(), f.sha);
      await page.locator("#taskReturn").waitFor();
      assert.ok(
        (await page
          .locator(
            '.sheet[data-front="true"] .pk-card:not([data-status="unchanged"])',
          )
          .count()) > 0,
        "The agent's changes are coloured on the map",
      );
      await page.screenshot({
        path: `test-results/agent-branch-${viewport.width}.png`,
      });
      // While exploring, changes are collected for this task's next round, not new drafts
      // from main, and exploring carries on.
      await page
        .getByLabel("Ask, or describe a change")
        .fill("What would improve this change?");
      await page
        .locator("#composerHost")
        .getByRole("button", { name: "Ask", exact: true })
        .click();
      await page
        .getByRole("button", { name: "Add to requested changes", exact: true })
        .click();
      await page
        .getByText("Added to requested changes", { exact: true })
        .waitFor();
      // Back from the answer to the agent's work on the map, where the chip counts the change.
      await page
        .locator("#viewHead")
        .getByRole("button", { name: "Back", exact: true })
        .click();
      assert.equal(
        await page.locator("#taskReturn").innerText(),
        "‹ Back to task · 1 to send",
      );
      // The map's composer adds to the explored task too: Add as a change joins its list.
      await page
        .getByLabel("Ask, or describe a change")
        .fill("Keep the result file short.");
      await page
        .locator("#composerHost")
        .getByRole("button", { name: "Add as a change", exact: true })
        .click();
      await page.locator("#taskReturn", { hasText: "2 to send" }).waitFor();
      assert.equal(
        await page.locator("#branchPicker").inputValue(),
        "refs/heads/" + completed.branch,
        "Collecting a change does not leave the agent's work",
      );
      await page.locator("#taskReturn").click();
      await page.getByText("Requested changes", { exact: true }).waitFor();
      assert.equal(
        (await page
          .locator(".workflow-card.requested, [data-comment-id]")
          .filter({ hasText: /Keep the result file short|What would improve/ })
          .count()) >= 1,
        true,
      );
      await page.locator("#approveMerge").waitFor();
      // The task shows at once; the map goes back to the branch it left as it loads.
      await page.waitForFunction(
        () =>
          document.querySelector("#branchPicker").value === "refs/heads/main",
      );
      assert.equal(await page.locator("#taskReturn").isVisible(), false);
      await explore();
      await page.reload();
      await page
        .locator('.sheet[data-front="true"] .pk-card')
        .first()
        .waitFor();
      assert.equal(
        await page.locator("#branchPicker").inputValue(),
        "refs/heads/" + completed.branch,
      );
      await page.locator("#revisionDetails > summary").click();
      await page.locator("#branchPicker").selectOption("refs/heads/main");
      await page.locator("#notice").waitFor({ state: "hidden" });
      await page.locator("#openTasks").click();
      await page.locator(".task-link").first().click();
      // The note is optional: the phone run approves without one.
      if (viewport.width > 600) {
        await page
          .getByRole("button", { name: "Add note", exact: true })
          .click();
        await page
          .getByLabel("Review note")
          .fill("Inspected the result commit and the agent's reported checks.");
      }
      await page.locator("#approveMerge").waitFor();
      await page.screenshot({
        path: `test-results/workflow-task-${viewport.width}.png`,
      });
      // The Tasks button opens the list over the task; pressed again, it returns to the task.
      await page.locator("#openTasks").click();
      assert.equal(
        await page.locator("#openTasks").getAttribute("aria-pressed"),
        "true",
      );
      await page.locator("#openTasks").click();
      assert.equal(
        await page.locator("#openTasks").getAttribute("aria-pressed"),
        "false",
      );
      assert.equal(
        await page.locator("#panel").getAttribute("data-view"),
        "run",
      );
      // On the task, the bottom box adds to its list too, and one button sends the list to
      // the agent as round 2; there is no second box to fill in.
      assert.equal(
        await page.getByLabel("Anything else? (optional)").count(),
        0,
      );
      await page
        .getByLabel("What should change, and why")
        .fill("Also say which round made the change.");
      await page
        .locator("#composerHost")
        .getByRole("button", { name: "Add to requested changes", exact: true })
        .click();
      const send = page.getByRole("button", {
        name: "Send 3 changes to Codex",
        exact: true,
      });
      await send.waitFor();
      await page.screenshot({
        path: `test-results/workflow-request-${viewport.width}.png`,
      });
      await send.click();
      await page
        .locator("#viewHead .view-meta", { hasText: /round 2$/ })
        .waitFor();
      assert.equal(
        await page.getByText(/^Requested changes/).count(),
        0,
        "The list went with round 2",
      );
      await page.locator("#approveMerge").waitFor({ timeout: 20000 });
      await page.locator("#openTasks").click();
      assert.equal(
        await page.locator(".task-link").count(),
        1,
        "Earlier rounds are part of the task, not separate tasks",
      );
      await page.locator(".task-link").first().click();
      // Approve and merge asks once, with the commits and the files. Cancel changes nothing.
      const mergeSheet = page.locator("dialog.merge-dialog");
      await page.locator("#approveMerge").click();
      await mergeSheet.waitFor();
      assert.match(
        await mergeSheet.innerText(),
        /Approve and merge 2 commits into main\?[^]*agent-result\.txt[^]*Nothing is pushed/,
      );
      for (const name of ["Cancel", "Approve only", "Approve and merge"])
        assert.equal(
          await mergeSheet.getByRole("button", { name, exact: true }).count(),
          1,
          `The merge dialog offers ${name}`,
        );
      await page.screenshot({
        path: `test-results/workflow-approve-merge-${viewport.width}.png`,
      });
      await mergeSheet
        .getByRole("button", { name: "Cancel", exact: true })
        .click();
      await mergeSheet.waitFor({ state: "hidden" });
      assert.equal(
        await page.getByText("Approved by you", { exact: false }).count(),
        0,
        "Cancel records no approval",
      );
      // Approve only records the approval and leaves the merge for later.
      await page.locator("#approveMerge").click();
      await mergeSheet
        .getByRole("button", { name: "Approve only", exact: true })
        .click();
      await page
        .getByText("Approved by you", { exact: false })
        .first()
        .waitFor();
      await page
        .getByText("Approved · ready to merge", { exact: true })
        .waitFor();
      assert.equal((await f.git("rev-parse", "HEAD")).toString().trim(), f.sha);
      // A mistaken approval can be undone while the work is not on main.
      await page
        .getByRole("button", { name: "Reopen review", exact: true })
        .click();
      await page.locator("#approveMerge").click();
      await mergeSheet
        .getByRole("button", { name: "Approve only", exact: true })
        .click();
      await page
        .getByText("Approved · ready to merge", { exact: true })
        .waitFor();
      // After approval the task offers the merge itself, fast-forward only.
      await page.locator('.merge-step[data-state="ready"]').waitFor();
      assert.ok(await page.locator("#mergeTask").isVisible());
      assert.equal(
        await page.locator("#mergeTask").innerText(),
        "Merge into main",
      );
      await page.waitForFunction(
        () => {
          const step = document
              .querySelector(".apply-step")
              .getBoundingClientRect(),
            view = document
              .querySelector("#reviewScroll")
              .getBoundingClientRect();
          return step.top >= view.top - 1 && step.top < view.bottom - 40;
        },
        null,
        { timeout: 3000 },
      );
      await page.screenshot({
        path: `test-results/workflow-verified-${viewport.width}.png`,
      });
      // Approve covered the finished instruction only: the agent flagged the other one, so the
      // task stays under Needs you until the owner decides it.
      await page.locator("#openTasks").click();
      if (
        (await page.locator("#openTasks").getAttribute("aria-pressed")) !==
        "true"
      )
        await page.locator("#openTasks").click();
      await page.getByText("Needs you", { exact: true }).waitFor();
      assert.equal(
        await page
          .getByText("Done · waiting to merge", { exact: true })
          .count(),
        0,
      );
      assert.equal(await page.locator(".task-link:not(.quiet)").count(), 1);
      if (viewport.width < 900) {
        await page.locator("#sheetHandle").focus();
        await page.keyboard.press("Home");
      }
      const front = page.locator('.sheet[data-front="true"]');
      await front.locator(".pk-card").first().focus();
      await front.locator(".pk-card").first().click();
      await front.locator(".pk-card").first().click();
      await front.locator('.pk-card[data-path="module.py"]').click();
      await front.locator('.pk-card[data-path="module.py"]').click();
      await front.locator('.pk-card[data-kind="symbol"]').first().click();
      if (!(await page.locator("#helperTools").isVisible()))
        await page.locator("#sheetHandle").click();
      await page.locator('[data-tab="source"]').click();
      await page.locator('[data-source-view="before"]').click();
      await page
        .getByLabel("Ask, or describe a change")
        .fill("Check this earlier declaration");
      await page
        .locator("#composerHost")
        .getByRole("button", { name: "Add as a change", exact: true })
        .click();
      const anchored = await waitFor(async () => {
        const state = await f.req("/api/workflow");
        return state.comments.find(
          (c) => c.text === "Check this earlier declaration",
        );
      });
      assert.equal(anchored.sha, f.sha);
      assert.equal(anchored.anchor.kind, "symbol");
      assert.equal(anchored.anchor.path, "module.py");
      assert.equal(anchored.anchor.symbol, "run");
      // Ask on the map's composer asks about the selection, and the answer opens by itself.
      await page
        .getByLabel("Ask, or describe a change")
        .fill("What would improve this function?");
      await page
        .locator("#composerHost")
        .getByRole("button", { name: "Ask", exact: true })
        .click();
      const suggestion = page.locator(".pk-suggestion").last();
      await suggestion
        .getByRole("button", { name: "Add as a change", exact: true })
        .waitFor();
      assert.match(await suggestion.innerText(), /^Suggested change/i);
      const countBefore = (await f.req("/api/workflow")).comments.length;
      await page.screenshot({ path: `test-results/ask-${viewport.width}.png` });
      await suggestion
        .getByRole("button", { name: "Add as a change", exact: true })
        .click();
      await waitFor(
        async () =>
          (await f.req("/api/workflow")).comments.length === countBefore + 1,
      );
      await suggestion
        .getByText("Added as a change", { exact: true })
        .waitFor();
      // The change is added where the question was asked; the conversation stays on screen.
      assert.equal(
        await page.locator("#panel").getAttribute("data-view"),
        "ask",
      );
      // Back on the map, the composer and its two buttons stay inside the visible panel.
      await page
        .locator("#viewHead")
        .getByRole("button", { name: "Back", exact: true })
        .click();
      await page
        .locator("#reviewScroll")
        .evaluate((el) => (el.scrollTop = el.scrollHeight));
      const composer = page.locator("#composerHost");
      for (const target of [
        composer.getByLabel("Ask, or describe a change"),
        composer.getByRole("button", { name: "Add as a change", exact: true }),
        composer.getByRole("button", { name: "Ask", exact: true }),
      ]) {
        const bounds = await target.boundingBox();
        const panel = await page.locator("#panel").boundingBox();
        assert.ok(
          bounds.y >= panel.y &&
            bounds.y + bounds.height <= panel.y + panel.height,
          "Primary action stays inside visible panel",
        );
      }
      assert.ok(
        await page.locator("#tabs").isHidden(),
        "The composer has no mode tabs",
      );
      // A name in an answer links to the map; following it keeps the conversation in view.
      const home = page.locator(".crumbs .crumb-home");
      if (await home.isEnabled()) await home.click();
      await page
        .getByLabel("Ask, or describe a change")
        .fill("Name references.");
      await page
        .locator("#composerHost")
        .getByRole("button", { name: "Ask", exact: true })
        .click();
      const runLink = page.locator(".pk-message .pk-code-link", {
        hasText: /^run$/,
      });
      await runLink.waitFor();
      assert.equal(
        await page
          .locator(".pk-message .pk-code-link", { hasText: "nowhere_at_all" })
          .count(),
        0,
        "Unknown names stay plain text",
      );
      await page.screenshot({
        path: `test-results/ask-links-${viewport.width}.png`,
      });
      await runLink.click();
      await page.waitForFunction(
        () =>
          document.querySelector("#reviewScope .review-name")?.textContent ===
          "run",
      );
      assert.equal(
        await page
          .locator('.sheet[data-front="true"] .pk-card.is-selected')
          .getAttribute("data-key"),
        "symbol:run",
        "The linked declaration is selected on the map",
      );
      assert.ok(
        await page
          .locator(".pk-message.is-user", { hasText: "Name references." })
          .isVisible(),
        "The conversation stays in view after following a link",
      );
      assert.equal(
        await page.getByLabel("Your question").getAttribute("placeholder"),
        "Ask about run",
        "The next question is about the new selection",
      );
      // Moving around the map keeps the one conversation in view, at the same reading position.
      const review = page.locator("#reviewScroll");
      await review.evaluate((el) => (el.scrollTop = el.scrollHeight));
      const reading = await review.evaluate((el) => el.scrollTop);
      if (await home.isEnabled()) await home.click();
      await page
        .locator(".pk-message.is-user", { hasText: "Name references." })
        .waitFor();
      assert.equal(
        await page.locator("#panel").getAttribute("data-view"),
        "ask",
      );
      assert.ok(
        await review.evaluate(
          (el) => el.scrollTop + el.clientHeight >= el.scrollHeight - 2,
        ),
        "A reader at the end of the chat stays at the end after navigating",
      );
      assert.ok(
        reading > 0 ||
          (await review.evaluate(
            (el) => el.scrollHeight <= el.clientHeight + 2,
          )),
        "The chat was read from its end",
      );
      // Coming back to the conversation (Back, then Conversations) resumes at its end.
      await review.evaluate((el) => (el.scrollTop = 0));
      await page
        .locator("#viewHead")
        .getByRole("button", { name: "Back", exact: true })
        .click();
      await page.locator("#openConversations").click();
      await page.locator(".conversation-row", { hasText: "Ask" }).click();
      await page.waitForFunction(() => {
        const el = document.querySelector("#reviewScroll");
        return el.scrollTop + el.clientHeight >= el.scrollHeight - 2;
      });
      await page.screenshot({
        path: `test-results/ask-link-followed-${viewport.width}.png`,
      });
      await page.screenshot({
        path: `test-results/persistent-review-${viewport.width}.png`,
      });
      // Reloading (as an app update does) brings the conversation back.
      await page.reload();
      await page
        .locator('.sheet[data-front="true"] .pk-card')
        .first()
        .waitFor();
      await page.locator("#openConversations").click();
      await page.locator(".conversation-row", { hasText: "Ask" }).click();
      await page
        .locator(".pk-message.is-user", { hasText: "Name references." })
        .waitFor();
      assert.ok(
        await page
          .locator(".pk-message.is-user", {
            hasText: "What would improve this function?",
          })
          .isVisible(),
        "The whole conversation is restored after a reload",
      );
      assert.equal(
        await page
          .locator(".pk-message", {
            hasText: "What would improve this change?",
          })
          .count(),
        0,
        "A question asked on the agent's branch stays in that branch's conversation",
      );
      // Inputs must remain reachable at the viewport edge, not merely inside a panel.
      const assertDockVisible = async () => {
        const dock = await page.locator("#conversationDock").boundingBox();
        const size = page.viewportSize();
        assert.ok(dock.y >= 0 && dock.y + dock.height <= size.height + 1);
        assert.ok(
          size.height - (dock.y + dock.height) < 24,
          "Dock stays at the bottom edge",
        );
        // A poll can redraw the composer between finding the box and measuring it: measure
        // the current one again.
        let input = null;
        for (let tries = 0; !input && tries < 10; tries++) {
          await page
            .locator("#composerHost textarea")
            .waitFor({ state: "visible" });
          input = await page.locator("#composerHost textarea").boundingBox();
        }
        assert.ok(input.y >= dock.y && input.y + input.height <= size.height);
      };
      // In the conversation the dock is its question box.
      await page
        .locator("#reviewScroll")
        .evaluate((el) => (el.scrollTop = el.scrollHeight));
      await assertDockVisible();
      await page.screenshot({
        path: `test-results/bottom-ask-${viewport.width}.png`,
      });
      // On the map, an unfinished instruction stays in the dock across a visit to Tasks.
      await page
        .locator("#viewHead")
        .getByRole("button", { name: "Back", exact: true })
        .click();
      await page
        .locator("#viewHead")
        .getByRole("button", { name: "Back", exact: true })
        .click();
      await page
        .getByLabel("Ask, or describe a change")
        .fill("Keep this unfinished comment anchored.");
      await assertDockVisible();
      await page.screenshot({
        path: `test-results/bottom-comment-${viewport.width}.png`,
      });
      await page.locator("#openTasks").click();
      assert.ok(
        await page.locator("#conversationDock").isHidden(),
        "A list has no dock",
      );
      await page.locator("#openTasks").click();
      assert.equal(
        await page.getByLabel("Ask, or describe a change").inputValue(),
        "Keep this unfinished comment anchored.",
      );
      if (viewport.width < 900) {
        await page.setViewportSize({ width: viewport.width, height: 460 });
        await page.waitForFunction(
          () =>
            Math.abs(
              parseFloat(
                document.documentElement.style.getPropertyValue(
                  "--viewer-height",
                ),
              ) - window.visualViewport.height,
            ) < 1,
        );
        await page.screenshot({ path: "test-results/bottom-short-debug.png" });
        await assertDockVisible();
        await page.screenshot({
          path: "test-results/bottom-short-viewport.png",
        });
        await page.setViewportSize(viewport);
      }
      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth > innerWidth,
      );
      assert.equal(overflow, false);
      // Once merged, the task leaves the Tasks list for History, where it is a settled record:
      // no review actions, and Follow up starts a new instruction at the same place.
      let latest = (await f.req("/api/workflow")).runs.find(
        (r) => r.status === "completed" && !r.revisedBy,
      );
      if (
        (await page.locator("#openTasks").getAttribute("aria-pressed")) !==
        "true"
      )
        await page.locator("#openTasks").click();
      await page.locator(".task-link").first().click();
      // The merge asks first, with the files it changes; it can be undone, then done again.
      await page.locator("#mergeTask").click();
      const sheet = page.locator("dialog.merge-dialog");
      await sheet.waitFor();
      assert.match(
        await sheet.innerText(),
        /Merge 2 commits into main\?[^]*agent-result\.txt[^]*Nothing is pushed/,
      );
      await page.screenshot({
        path: `test-results/workflow-merge-confirm-${viewport.width}.png`,
      });
      await page.locator("#confirmMerge").click();
      await page.locator('.merge-step[data-state="merged"]').waitFor();
      assert.equal(
        (await f.git("rev-parse", "main")).toString().trim(),
        (await f.git("rev-parse", latest.branch)).toString().trim(),
      );
      await page.screenshot({
        path: `test-results/workflow-merged-${viewport.width}.png`,
      });
      await page.locator("#undoMerge").click();
      await page.locator('.merge-step[data-state="ready"]').waitFor();
      assert.equal((await f.git("rev-parse", "main")).toString().trim(), f.sha);
      // The owner's uncommitted file is in the way: the refused merge shows it, the owner
      // commits it with the agent's message, and the conflict goes to the agent as a round.
      await writeFile(
        path.join(f.dir, "agent-result.txt"),
        "The owner's own notes.\n",
      );
      await page.locator("#mergeTask").click();
      await page.locator("#confirmMerge").click();
      await page.locator('.merge-step[data-state="blocked"]').waitFor();
      assert.match(
        await page.locator(".merge-step").innerText(),
        /1 of your files is in the way[^]*agent-result\.txt/,
      );
      await page.screenshot({
        path: `test-results/workflow-blocked-${viewport.width}.png`,
      });
      await page.locator("#commitFirst").click();
      const message = page.getByLabel(
        "Commit message · written by the agent, you can edit it",
      );
      await message.waitFor();
      assert.equal(
        await message.inputValue(),
        "Record the owner's own result notes",
      );
      await page.screenshot({
        path: `test-results/workflow-commit-mine-${viewport.width}.png`,
      });
      await page.locator("#commitMine").click();
      await page
        .locator(".workflow-card.requested", { hasText: "Update with main" })
        .waitFor({ timeout: 30000 });
      assert.equal(
        (await f.git("log", "-1", "--format=%s", "main")).toString().trim(),
        "Record the owner's own result notes",
      );
      // Up to date with main again, the merge would go through: Approve and merge does both
      // after one confirmation.
      await page.locator("#approveMerge").waitFor({ timeout: 30000 });
      await page.locator("#approveMerge").click();
      await page.locator("dialog.merge-dialog").waitFor();
      assert.match(
        await page.locator("dialog.merge-dialog h2").innerText(),
        /^Approve and merge \d+ commits? into main\?$/,
      );
      await page.locator("#confirmMerge").click();
      await page.locator('.merge-step[data-state="merged"]').waitFor();
      assert.equal(
        (await f.git("rev-parse", "main")).toString().trim(),
        (
          await f.git(
            "rev-parse",
            (await f.req("/api/workflow")).runs.find(
              (r) => r.status === "completed" && !r.revisedBy,
            ).branch,
          )
        )
          .toString()
          .trim(),
        "Approve and merge moved main to the task's work",
      );
      await page.locator("#openTasks").click();
      if (
        (await page.locator("#openTasks").getAttribute("aria-pressed")) !==
        "true"
      )
        await page.locator("#openTasks").click();
      const historyLink = page.locator(".history-link");
      await historyLink.waitFor();
      assert.match(await historyLink.innerText(), /^History · \d+$/);
      assert.equal(
        await page
          .getByText("Done · waiting to merge", { exact: true })
          .count(),
        0,
      );
      await historyLink.click();
      await page.locator(".task-link.quiet").first().click();
      await page
        .getByText("Merged into main", { exact: true })
        .first()
        .waitFor();
      for (const name of ["Approve", "Request changes", "Reopen review"])
        assert.equal(
          await page.getByRole("button", { name, exact: true }).count(),
          0,
        );
      await page
        .getByRole("button", { name: "Follow up", exact: true })
        .click();
      assert.match(await page.locator("#dockContext").innerText(), /main$/);
      // Agents: two jobs, each one short list from the server, kept on this device.
      await page.reload();
      await page
        .locator('.sheet[data-front="true"] .pk-card')
        .first()
        .waitFor();
      await page.locator("#openTasks").click();
      await page
        .locator(".tasks-uses", { hasText: "New tasks use Codex · Default" })
        .waitFor();
      // The bell beside Agents: notifications are off until the owner turns them on.
      const bell = page.locator("#notifications");
      assert.equal(await bell.getAttribute("aria-pressed"), "false");
      // Headless Chromium always reports notifications as blocked.
      assert.match(
        await bell.getAttribute("aria-label"),
        /^(Turn on notifications|Notifications are blocked in the browser settings)$/,
      );
      await page.screenshot({
        path: `test-results/tasks-bell-${viewport.width}.png`,
      });
      await page.locator("#openAgents").click();
      const agentsSheet = page.locator('dialog[aria-label="Agents"]');
      await agentsSheet.locator(".pk-row", { hasText: /^Ask/ }).waitFor();
      assert.match(
        await agentsSheet.innerText(),
        /Ask[^]*Claude · Sonnet · low[^]*Tasks[^]*Codex · Default/,
      );
      await agentsSheet.locator(".pk-row", { hasText: /^Tasks/ }).click();
      // Provider, then its models as the provider reports them, then that model's efforts.
      assert.match(
        await agentsSheet.innerText(),
        /Provider[^]*Model[^]*Default[^]*Fixture Large[^]*Fixture Small[^]*Other model[^]*Effort/i,
      );
      await agentsSheet
        .getByRole("button", { name: "Claude Code", exact: true })
        .click();
      await agentsSheet.getByText("Opus", { exact: true }).click();
      assert.deepEqual(
        await agentsSheet
          .getByRole("radiogroup", { name: "Effort" })
          .locator(".pk-row-title")
          .allInnerTexts(),
        ["Auto", "Low", "Medium", "High", "Max"],
      );
      await agentsSheet.getByRole("radio", { name: /^High/ }).click();
      await agentsSheet.getByText("Other model", { exact: true }).click();
      await agentsSheet.getByLabel("Model name").fill("--bad");
      await agentsSheet
        .getByRole("button", { name: "Use", exact: true })
        .click();
      await agentsSheet
        .getByText("Use only letters", { exact: false })
        .waitFor();
      await page.screenshot({
        path: `test-results/agents-${viewport.width}.png`,
      });
      await agentsSheet.getByRole("button", { name: "Back to Agents" }).click();
      assert.match(
        await agentsSheet.innerText(),
        /Tasks[^]*Claude · Opus · high/,
      );
      await agentsSheet.getByRole("button", { name: "Close" }).click();
      await page
        .locator(".tasks-uses", {
          hasText: "New tasks use Claude · Opus · high",
        })
        .waitFor();
      await page.reload();
      await page
        .locator('.sheet[data-front="true"] .pk-card')
        .first()
        .waitFor();
      assert.deepEqual(
        await page.evaluate(
          () => JSON.parse(localStorage.getItem("peekumi.agents.default")).task,
        ),
        { agent: "claude", model: "opus", effort: "high" },
        "The choice stays on this device",
      );
      // The chip beside the dock names what its box uses and opens that list: on the map,
      // the agent for new tasks; in an Ask conversation, the agent for Ask.
      await page
        .locator("#dockAgent", { hasText: "Claude · Opus · high" })
        .waitFor();
      await page.locator("#openConversations").click();
      await page.locator(".conversation-row", { hasText: "Ask" }).click();
      await page
        .locator("#dockAgent", { hasText: "Claude · Sonnet · low" })
        .waitFor();
      await page.locator("#dockAgent").click();
      await page
        .locator('dialog[aria-label="Agents"] h2', { hasText: "Ask uses" })
        .waitFor();
      await page.screenshot({
        path: `test-results/agents-ask-${viewport.width}.png`,
      });
      await page.keyboard.press("Escape");
      assert.deepEqual(errors, []);
      console.log(
        `Workflow browser ${viewport.width}: change → send sheet → task → MCP report → inspect → approve and merge passed`,
      );
    } finally {
      await page.close();
      await f.close();
    }
  }
} finally {
  await browser?.close();
}
