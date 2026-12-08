/**
 * Runs a single standalone test file for Peekumi's `checks.newTests` fail-to-pass verification.
 * Supports both pure `node --test` unit tests (`*.test.mjs`) and offline localhost Playwright E2E
 * browser suites (`*-browser.mjs`, building the Rust binary into `$CARGO_TARGET_DIR` and linking
 * cached `node_modules`).
 * @module scripts/run-new-test
 */
import { spawnSync } from "node:child_process";
import { existsSync, symlinkSync, unlinkSync, lstatSync } from "node:fs";
import path from "node:path";

const file = process.argv[2];
if (!file) {
  console.error("Usage: node scripts/run-new-test.mjs <test-file>");
  process.exit(2);
}

const baseName = path.basename(file);
const isBrowser =
  baseName.endsWith("-browser.mjs") || baseName.startsWith("e2e-");
if (!isBrowser) {
  const res = spawnSync(process.execPath, ["--test", file], {
    stdio: "inherit",
  });
  process.exit(res.status ?? 1);
}

const cache = process.env.PEEKUMI_VERIFY_CACHE;
const cargoCfg = cache ? path.join(cache, "cargo-config.toml") : null;
const cachedModules = cache ? path.join(cache, "node_modules") : null;

if (cachedModules && existsSync(cachedModules)) {
  const linkPath = path.resolve("node_modules");
  try {
    lstatSync(linkPath);
    unlinkSync(linkPath);
  } catch {
    // No existing node_modules entry in throwaway sandbox copy.
  }
  if (!existsSync(linkPath)) {
    symlinkSync(cachedModules, linkPath, "dir");
  }
}

const buildArgs = ["build", "--release", "--locked"];
if (cargoCfg && existsSync(cargoCfg)) {
  buildArgs.push("--offline", "--config", cargoCfg);
}
const build = spawnSync("cargo", buildArgs, { stdio: "inherit" });
if (build.status !== 0) {
  process.exit(build.status ?? 1);
}

const targetDir = process.env.CARGO_TARGET_DIR || path.resolve("target");
const bin = path.join(targetDir, "release", "peekumi");
const run = spawnSync(process.execPath, [file], {
  stdio: "inherit",
  env: { ...process.env, PEEKUMI_BIN: bin },
});
process.exit(run.status ?? 1);
