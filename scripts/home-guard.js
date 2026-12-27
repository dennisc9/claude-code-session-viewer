// Stops Vitest before any test when HOME is the user's real home folder.
// The Rust twin is src-tauri/src/home_guard.rs. Keep the variables and the message the same.
import { statSync } from "node:fs";
import { userInfo } from "node:os";
import { resolve } from "node:path";

/** Same folder, also through a symlink, different letter case or a trailing slash. */
function isSameFolder(a, b) {
  const [x, y] = [a, b].map((path) => statSync(path, { throwIfNoEntry: false }));
  return x && y ? x.dev === y.dev && x.ino === y.ino : resolve(a) === resolve(b);
}

/** Why the tests must not run, or null if they may. `systemHome` is never taken from HOME. */
export function refusal(env, systemHome) {
  if (env.SESSION_VIEWER_TEST_REAL_HOME === "1") return null;
  // With HOME unset or empty, programs fall back to the system's home folder.
  const home = env.HOME || systemHome;
  // The extra folder lets the guard be tested without the real home. It can only add a refusal.
  const isProtected = [systemHome, env.SESSION_VIEWER_TEST_PROTECTED_HOME].some(
    (folder) => folder && isSameFolder(home, folder),
  );
  if (!isProtected) return null;
  return [
    "Tests refused: HOME is your real home folder, so a test could change your Claude sessions.",
    "Run them with a scratch home instead: npm run test:safe",
    "To use your real home anyway, set SESSION_VIEWER_TEST_REAL_HOME=1.",
  ].join("\n");
}

/** Throws if the tests must not run with these variables. */
export function stopInRealHome(env) {
  const reason = refusal(env, userInfo().homedir);
  if (reason) throw new Error(reason);
}

// The check runs on import, not in setup(). Vitest calls setup() once per process, but retries a
// failed import on every rerun in watch mode. Each test file imports this file as well, because
// Vitest finds the project's config, and so its globalSetup, only when it starts in the repo root.
stopInRealHome(process.env);

/** Vitest needs a globalSetup file to export a function. */
export default function setup() {}
