// @vitest-environment node
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { beforeEach, describe, expect, it } from "vitest";
import { refusal } from "./home-guard.js";

let real;
let scratch;

beforeEach(() => {
  const root = mkdtempSync(join(tmpdir(), "home-guard-"));
  real = join(root, "real");
  scratch = join(root, "scratch");
  mkdirSync(real);
  mkdirSync(scratch);
});

describe("refusal", () => {
  it("refuses the real home and says how to run safely", () => {
    const reason = refusal({ HOME: real }, real);
    expect(reason).toContain("npm run test:safe");
    expect(reason).toContain("SESSION_VIEWER_TEST_REAL_HOME=1");
  });

  it("allows a scratch home", () => {
    expect(refusal({ HOME: scratch }, real)).toBeNull();
  });

  it("refuses the real home written another way", () => {
    const link = join(scratch, "link");
    symlinkSync(real, link);
    expect(refusal({ HOME: `${real}/` }, real)).not.toBeNull();
    expect(refusal({ HOME: link }, real)).not.toBeNull();
  });

  it("refuses when HOME is unset or empty, which means the real home", () => {
    expect(refusal({}, real)).not.toBeNull();
    expect(refusal({ HOME: "" }, real)).not.toBeNull();
  });

  it("allows the real home only when the override is exactly 1", () => {
    expect(refusal({ HOME: real, SESSION_VIEWER_TEST_REAL_HOME: "1" }, real)).toBeNull();
    expect(refusal({ HOME: real, SESSION_VIEWER_TEST_REAL_HOME: "0" }, real)).not.toBeNull();
  });

  it("still protects the real home when an extra folder is protected", () => {
    const env = { SESSION_VIEWER_TEST_PROTECTED_HOME: scratch };
    expect(refusal({ ...env, HOME: scratch }, real)).not.toBeNull();
    expect(refusal({ ...env, HOME: real }, real)).not.toBeNull();
  });
});

describe("vitest run", () => {
  // Runs one real test file, with the project's config, in a protected home.
  function runVitest(extraEnv) {
    const env = { ...process.env };
    delete env.SESSION_VIEWER_TEST_REAL_HOME;
    const { status, stdout, stderr } = spawnSync(
      process.execPath,
      ["node_modules/vitest/vitest.mjs", "run", "src/format.test.ts"],
      {
        encoding: "utf8",
        env: { ...env, HOME: scratch, SESSION_VIEWER_TEST_PROTECTED_HOME: scratch, ...extraEnv },
      },
    );
    return { status, output: stdout + stderr };
  }

  it("stops before any test in a protected home", () => {
    const { status, output } = runVitest({});
    expect(output).toContain("Tests refused: HOME is your real home folder");
    expect(output).not.toContain("passed");
    expect(status).not.toBe(0);
  }, 30_000);

  it("runs with the override", () => {
    const { status, output } = runVitest({ SESSION_VIEWER_TEST_REAL_HOME: "1" });
    expect(output).not.toContain("Tests refused");
    expect(output).toContain("passed");
    expect(status).toBe(0);
  }, 30_000);
});
