import assert from "node:assert/strict";
import { mkdir, writeFile } from "node:fs/promises";
import { spawnSync } from "node:child_process";
import path from "node:path";
import { chromium } from "@playwright/test";
import { fixture, waitFor } from "./workflow-support.mjs";

// Verifies repository onboarding: quiet Details setup card, check-kind selector with
// recommended kinds preselected, and sandboxed trial runs for tasks introducing checks.
let browser;
try {
  browser = await chromium.launch({ headless: true });
  await mkdir("test-results", { recursive: true });
  for (const viewport of [
    { width: 390, height: 844 },
    { width: 1366, height: 768 },
  ]) {
    const f = await fixture({
      files: {
        "api/pyproject.toml": '[project]\nname = "visalytics-demo"\n',
        "api/app.py": "def score(x):\n    return x * 2\n",
        "api/tests/test_app.py": "assert 2 * 2 == 4\n",
        ".github/workflows/ci.yml": "name: CI\non: [push]\n",
        ".peekumi.json": JSON.stringify({
          version: 1,
          groups: { api: ["api/**"] },
          rules: [
            {
              id: "api-flat",
              from: "api",
              to: ["api"],
              kinds: ["inherits"],
              message: "Keep API flat.",
            },
          ],
        }),
      },
    });
    const page = await browser.newPage({ viewport, reducedMotion: "reduce" });
    const errors = [];
    page.on("pageerror", (e) => errors.push(e.message));
    try {
      await page.goto(`${f.server.url}/#token=${f.server.token}`);
      const front = page.locator('.sheet[data-front="true"]');
      await front.locator(".pk-card").first().waitFor({ timeout: 20000 });

      // 1. Details tab shows the quiet setup card (rules configured, checks missing).
      if (viewport.width < 900) {
        const handle = page.locator("#sheetHandle");
        if (await handle.isVisible()) await handle.click();
      }
      await page
        .getByText("Set up this repository")
        .waitFor({ timeout: 20000 });
      const cardText = await page.locator("#tabBody").innerText();
      assert.match(cardText, /Dependency rules/);
      assert.match(cardText, /Configured/);
      assert.match(cardText, /Sandboxed checks/);
      assert.match(cardText, /Not set up/);
      await page.screenshot({
        path: `test-results/onboard-entry-${viewport.width}.png`,
      });

      // 2. Tap Set up checks -> check-kind picker with recommended kinds preselected.
      await page.getByRole("button", { name: "Set up checks" }).click();
      await page
        .getByRole("heading", { name: "Set up checks" })
        .waitFor({ timeout: 20000 });
      await page
        .getByText("Unit tests · Recommended")
        .waitFor({ timeout: 20000 });
      const checkedBefore = await page
        .locator("#tabBody label.pk-pick input:checked")
        .count();
      assert.ok(
        checkedBefore >= 2,
        `expected recommended checks preselected, got ${checkedBefore}`,
      );
      assert.match(
        await page.locator("#tabBody .pk-actions .is-primary").innerText(),
        new RegExp(`Propose ${checkedBefore} checks`),
      );
      await page.screenshot({
        path: `test-results/onboard-kinds-${viewport.width}.png`,
      });

      // Toggle one optional check kind on and verify button count increments live.
      await page.getByText("Production build").click();
      assert.match(
        await page.locator("#tabBody .pk-actions .is-primary").innerText(),
        new RegExp(`Propose ${checkedBefore + 1} checks`),
      );

      // 3. Create a completed task whose branch adds checks to .peekumi.json, then trial-run in sandbox.
      const c = await f.req("/api/comments", {
        text: "Write the result file",
        sha: f.sha,
        anchor: { kind: "repo", path: "" },
      });
      const p = await f.req("/api/runs/preview", {
        agent: "codex",
        commentIds: [c.id],
      });
      await f.req("/api/runs", { previewId: p.id });
      const doneTask = await waitFor(async () => {
        const r = await f.req("/api/runs/" + p.id);
        return r.status === "completed" && r;
      });
      // Add valid checks inside the task's own worktree so headHasChecks is true while startHasChecks is false.
      const wt = doneTask.worktree;
      await writeFile(
        path.join(wt, ".peekumi.json"),
        JSON.stringify({
          version: 1,
          groups: { api: ["api/**"] },
          rules: [
            {
              id: "api-flat",
              from: "api",
              to: ["api"],
              kinds: ["inherits"],
              message: "Keep API flat.",
            },
          ],
          checks: {
            items: [
              {
                id: "api-unit",
                name: "API unit tests",
                command: ["python3", "api/tests/test_app.py"],
              },
            ],
          },
        }),
      );
      for (const args of [
        ["-C", wt, "add", ".peekumi.json"],
        ["-C", wt, "commit", "-qm", "Add sandboxed checks"],
      ]) {
        const res = spawnSync("git", args, { encoding: "utf8" });
        assert.equal(res.status, 0, res.stderr);
      }

      await page.locator("#openTasks").click();
      await page.locator(".task-link").first().click();
      const trialBtn = page.getByRole("button", {
        name: "Trial-run new checks in sandbox",
      });
      await trialBtn.waitFor({ timeout: 20000 });
      await trialBtn.click();

      // Wait for trial run to pass and show amber trial provenance chip.
      await page
        .getByText(/trial checks from [0-9a-f]{7}/)
        .waitFor({ timeout: 30000 });
      await page.getByText("API unit tests").waitFor({ timeout: 30000 });
      assert.match(await page.locator("#panel").innerText(), /passed/i);
      await page.screenshot({
        path: `test-results/onboard-trial-${viewport.width}.png`,
      });

      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth > window.innerWidth,
      );
      assert.equal(overflow, false);
      assert.deepEqual(errors, []);
      console.log(`Onboard browser ${viewport.width}: passed`);
    } finally {
      await page.close();
      await f.close();
    }
  }
} finally {
  await browser?.close();
}
