// @vitest-environment node
import { refusal, stopInRealHome } from "./home-guard.js";
import { execFileSync, spawnSync } from "node:child_process";
import { globSync, mkdirSync, mkdtempSync, readFileSync, symlinkSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, join, relative } from "node:path";
import { beforeEach, describe, expect, it } from "vitest";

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

describe("stopInRealHome", () => {
  it("protects the home folder in the system's user record", () => {
    // The shell looks the user up by name, so neither side of this check depends on HOME.
    const realHome = execFileSync("/bin/sh", ["-c", 'eval "echo ~$(id -un)"'], {
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: scratch },
    }).trim();
    // Only a value passed to the check. Nothing runs in that folder.
    expect(() => stopInRealHome({ HOME: realHome })).toThrow("Tests refused");
    expect(() => stopInRealHome({ HOME: scratch })).not.toThrow();
  });
});

const repo = join(import.meta.dirname, "..");
const vitestCli = join(repo, "node_modules/vitest/vitest.mjs");

// Starts Vitest again in a protected home.
function runNode(args, { cwd = repo, ...extraEnv } = {}) {
  const env = { ...process.env };
  delete env.SESSION_VIEWER_TEST_REAL_HOME;
  const { status, stdout, stderr } = spawnSync(process.execPath, args, {
    cwd,
    encoding: "utf8",
    env: {
      ...env,
      HOME: scratch,
      SESSION_VIEWER_TEST_PROTECTED_HOME: scratch,
      NO_COLOR: "1",
      ...extraEnv,
    },
  });
  return { status, output: stdout + stderr };
}

/** The "Tests" line that Vitest prints at the end of each run. */
function testCounts(output) {
  return [...output.matchAll(/^ +Tests +(.+)$/gm)].map((match) => match[1]);
}

describe("vitest in a protected home", () => {
  it.each([
    ["one file", ["src/format.test.ts"], "."],
    ["tests filtered by name", ["-t", "renders"], "."],
    ["started in src", ["format.test.ts"], "src"],
    ["--root src", ["--root", "src", "format.test.ts"], "."],
    ["started in src/components", [], "src/components"],
  ])("runs no test: %s", (_name, args, folder) => {
    const { status, output } = runNode([vitestCli, "run", ...args], { cwd: join(repo, folder) });
    expect(output).toContain("Tests refused: HOME is your real home folder");
    expect(testCounts(output)).toEqual(["no tests"]);
    expect(status).not.toBe(0);
  }, 30_000);

  it("runs no test on a later run of the same process, as in watch mode", () => {
    const script = `
      import { createVitest } from "vitest/node";
      const vitest = await createVitest("test", { watch: true });
      await vitest.start(["src/format.test.ts"]);
      await vitest.rerunFiles([process.cwd() + "/src/format.test.ts"]);
      await vitest.close();
      process.exit();
    `;
    const { output } = runNode(["--input-type=module", "-e", script]);
    expect(output).toContain("RERUN");
    expect(testCounts(output)).toEqual(["no tests", "no tests"]);
    expect(output.split("RERUN")[1]).toContain("Tests refused");
  }, 30_000);

  it("runs with the override", () => {
    const { status, output } = runNode([vitestCli, "run", "src/format.test.ts"], {
      SESSION_VIEWER_TEST_REAL_HOME: "1",
    });
    expect(output).not.toContain("Tests refused");
    expect(output).toContain("passed");
    expect(status).toBe(0);
  }, 30_000);
});

// Vitest finds the project's config only when it starts in the repo root, so each file guards itself.
it("every test file imports the guard before anything else", () => {
  const files = globSync("{src,scripts}/**/*.{test,spec}.*", { cwd: repo });
  expect(files).toContain(join("scripts", basename(import.meta.filename)));
  const unguarded = files.filter((file) => {
    const path = relative(dirname(file), "scripts/home-guard.js");
    const firstImport = readFileSync(join(repo, file), "utf8").match(/^import\b[^;]*;/m)?.[0];
    return !firstImport?.endsWith(`"${path.startsWith(".") ? path : `./${path}`}";`);
  });
  expect(unguarded).toEqual([]);
});
