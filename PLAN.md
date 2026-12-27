# Plan: macOS Menu-Bar for Live Claude Code Sessions

## Context

The Claude Session Viewer is window-only today: `list_sessions` (in `src-tauri/src/lib.rs`)
scans `~/.claude/projects/` on launch/Refresh and `App.tsx` filters the in-memory list. There
is **no live awareness** — no tray, no watcher — and the `.jsonl` files carry no status field.

The user runs many concurrent Claude Code sessions (sometimes for days) and wants an at-a-glance
macOS **menu-bar** item listing the live ones, flagging which are **waiting on their input** so
they can jump back in without babysitting terminals. Their existing global `Stop` "ding" hook
fires repeatedly because sub-agents trip it, so the new signal must be **deduped and quiet** —
one alert per real transition into `waiting`, never per sub-process.

### Locked decisions (from the user)
- **Status source:** the app installs & manages Claude Code hooks (with consent) that write
  per-session status files the app reads. (Timestamp inference was rejected as too fuzzy.)
- **Two states only — `running` vs `waiting`.** No "complete" state; on session end the status
  file is removed and the session drops off the live list (may still appear as a neutral recent
  row). `waiting` is what triggers the notification.
- **List scope:** live sessions first, then most-recently-active fill to a **cap of 10**, sorted
  by `lastActive` desc. No time-window cutoff.
- **Row click →** open that session's project in VS Code (reuse `open_in_vscode`).
- **Presence:** tray **and** window (dock icon stays).
- **Attention:** macOS notification **+** tray attention icon when a session flips to `waiting`.

### Refinements settled during planning
- **Watcher = a lightweight 1 s poll thread**, not the `notify` crate (no new dependency, portable,
  testable, meets the ~1–2 s target; the status dir holds <10 tiny files).
- **Tray rows keep relative time**, done dependency-free: the hook writes `updatedAt` as an epoch
  integer (`date +%s`), and a small hand-rolled Rust ISO→epoch parser handles scan-derived rows —
  no `chrono`.

### Why sub-agents won't cause repeat dings
Claude Code fires a separate `SubagentStop` for sub-agents; top-level `Stop`/`Notification` are the
main agent. Our hooks subscribe to `Stop` / `Notification` / `UserPromptSubmit` / `SessionStart` /
`SessionEnd` **only — never `SubagentStop`**. On top of that the alert decision lives in the app,
which remembers each session's prior state (keyed by `session_id`) and notifies **only on a real
transition into `waiting`**. Strictly quieter than today's global ding.

---

## Architecture — status flow

```
Claude Code process
   │  fires lifecycle hook (Stop / UserPromptSubmit / Notification / SessionStart / SessionEnd)
   ▼
~/.claude/session-status/hook.sh <event>          (POSIX sh, written & chmod+x by the app)
   │  reads hook JSON on stdin → extract session_id + cwd + transcript_path (sed), updatedAt=$(date +%s)
   ▼
~/.claude/session-status/<session_id>.json   { sessionId, status, cwd, transcriptPath, updatedAt }
   │            (SessionEnd → rm -f)
   ▼
poll thread in lib.rs (every ~1 s)  ──►  read status dir (cheap)  ──► diff vs prev_status map
   │                                                                     │
   │  merge with cached recent-scan → rebuild tray menu + icon           │  running/absent → waiting?
   │  (on main thread via run_on_main_thread)                            ▼
   ▼                                                          OS notification + attention icon
Tray menu (native, ≤10 rows)  ───────────────────────────►  emit "session-status-changed"
                                                                         │
                                                                         ▼
                                                        App.tsx listener → readSessionStatuses()
                                                                     → SessionCard status badge
```

- **Live set = the status files** (only running/waiting sessions have one → small & cheap to poll).
- **Recent fill + nice titles = the existing full scan**, cached in memory, refreshed on app start
  and on Refresh only — never on every poll tick (avoid re-parsing hundreds of files repeatedly).

---

## Work items (dependency order)

### 1. Hook capture — script + settings.json merge (Rust, `lib.rs`)
- **Status dir:** `~/.claude/session-status/`. Files `<session_id>.json` =
  `{ "sessionId", "status": "running"|"waiting", "cwd", "transcriptPath", "updatedAt": <epoch secs> }`.
- **`hook.sh`** — dependency-free POSIX `sh` (no `jq`). Reads stdin, flattens newlines
  (`tr -d '\n'`), extracts `session_id` / `cwd` / `transcript_path` with `sed` (session_id is a
  fixed-format UUID, so regex extraction is reliable), sets `updatedAt=$(date +%s)`, then by `$1`:
  - `SessionStart`, `UserPromptSubmit` → write `status:"running"`
  - `Stop`, `Notification` → write `status:"waiting"`
  - `SessionEnd` → `rm -f` the session's file
  The exact `session_id`/`cwd`/`transcript_path` stdin field names and event names must be
  confirmed against the installed Claude Code first (dump one real payload) before finalizing `sed`.
- **`settings.json` merge** into `~/.claude/settings.json`, **additive & idempotent**. Parse the
  existing JSON, append one command group per event array, each command tagged with the recognizable
  `hook.sh` path so re-install/uninstall find exactly our entries. Create-if-missing; preserve all
  unknown keys and the user's own hooks. Group shape per event:
  `{ "hooks": [ { "type": "command", "command": "<home>/.claude/session-status/hook.sh Stop" } ] }`.
- Factor the merge into **pure helpers** taking `&mut serde_json::Value` (mirror the
  `read_favorites`/`write_favorite` split) so install/idempotency/uninstall are unit-testable
  without touching real `~/.claude`: `merge_status_hooks(&mut Value, script_path)`,
  `remove_status_hooks(&mut Value, script_path)`, `has_status_hooks(&Value, script_path) -> bool`.

### 2. Rust backend — struct, commands, poll thread (`src-tauri/src/lib.rs`)
Follow the three-edit contract (fn + `generate_handler!` + `api.ts` wrapper); mirror structs in `types.ts`.
- **`SessionStatus`** serde struct, `#[serde(rename_all = "camelCase")]`:
  `session_id, status, cwd: Option<String>, transcript_path: Option<String>, updated_at: i64`.
- **`read_session_statuses() -> Result<Vec<SessionStatus>, String>`** — read/parse
  `~/.claude/session-status/*.json`, skipping malformed files (mirror `parse_session` robustness).
- **`install_status_hooks() / uninstall_status_hooks() -> Result<(), String>`** — create the dir,
  write+`chmod +x` `hook.sh`, and apply/reverse the settings merge from item 1.
- **`hooks_installed() -> Result<bool, String>`** — `has_status_hooks` over settings.json AND the
  script exists.
- **Relative-time helpers (dependency-free, unit-tested):** `parse_iso_to_epoch(&str) -> Option<i64>`
  for the fixed `YYYY-MM-DDTHH:MM:SS…Z` format Claude writes, and `format_relative_secs(now, then)`
  mirroring `format.ts::formatRelative` ("just now" / "Nm ago" / "Nh ago" / "Nd ago"). Live rows use
  `updatedAt` directly; recent rows parse `lastActive`.
- **Menu-data builder** `build_menu_rows(statuses, recent, now) -> Vec<Row>`: enrich each live status
  with title/lastActive from the cached scan when present; append recent-scan rows; dedup by `id`;
  order live-first then `lastActive` desc; truncate to **10**. `Row` carries `id, session_id, label,
  cwd`. Pure → unit-testable.
- **Managed state** `struct StatusState { prev_status: Mutex<HashMap<String,String>>,
  recent: Mutex<Vec<Session>>, tray: Mutex<Option<TrayIcon>> }`. Populate `recent` at setup by
  running the same scan as `list_sessions` (factor the scan body into a reusable `scan_sessions()`
  so both the command and setup call it).
- **Poll thread** spawned in `.setup()`: clone `AppHandle`, loop `{ sleep 1s; read statuses; if the
  set/statuses changed vs prev: rebuild rows, and via app.run_on_main_thread rebuild+set the tray
  menu and icon; diff prev→waiting for notifications; emit "session-status-changed"; update
  prev_status }`. Do tray menu/icon mutations on the main thread (macOS-safe).

### 3. Tray + native menu (Tauri 2)
- `Cargo.toml`: `tauri = { version = "2", features = ["tray-icon"] }`.
- Build in `.setup()` with `tauri::tray::TrayIconBuilder` +
  `tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem}`; store the `TrayIcon` in
  `StatusState.tray`; rebuild whenever the poll thread sees a change.
- **Layout:** disabled header (`2 waiting · 3 running`); ≤10 rows, label = status glyph + title +
  project + relative time (🟠 waiting / 🟢 running / ⚪ idle-recent — status encoded as a leading
  emoji since per-row custom icons aren't reliably themable in Tauri menus on macOS); separator;
  `Open Session Viewer`, `Refresh`, `Quit`.
- **`on_menu_event`:** ids `open:<session_id>` → look up the row's `cwd` in the current merged
  rows (from `StatusState`) and call the existing `open_in_vscode` fn directly; `open_viewer` →
  `get_webview_window("main")` then `.show()` + `.set_focus()`; `refresh` → rebuild `recent` via
  `scan_sessions()`, rebuild menu, emit "session-status-changed"; `quit` → `app.exit(0)`.

### 4. Notifications + attention icon (dedup state machine)
- Add `tauri-plugin-notification` (Rust) + `@tauri-apps/plugin-notification` (npm); register the
  plugin in the builder; allowlist `notification:default`.
- In the poll diff: any session going to `waiting` from `running`/absent fires **one** notification
  (`"<project> needs you"`) and switches the tray to the **attention** icon. When nothing is
  `waiting`, restore the normal icon. Update `prev_status` after diffing so each transition alerts once.
- Two tray assets under `src-tauri/icons/`: reuse `icons/32x32.png` as normal; add
  `icons/tray-attention.png` (colored) for attention. Use `set_icon_as_template(false)` for the
  colored variant.

### 5. Window lifecycle (keep the tray alive)
- In `.setup()` (or via `on_window_event`), intercept the `main` window `WindowEvent::CloseRequested`
  → `api.prevent_close()` + `window.hide()` so the tray + poll thread persist (menu-bar-utility
  behavior). Real exit only via the tray `Quit`. Re-show/focus on tray `Open Session Viewer`.

### 6. Config / capabilities / deps
- `Cargo.toml`: `tray-icon` feature on `tauri`; add `tauri-plugin-notification`. (No `notify`, no `chrono`.)
- `capabilities/default.json`: add `notification:default`, plus any tray/menu permission the build
  demands (`core:tray` / `core:menu` if `core:default` doesn't cover them — verify against the build
  denial message).
- `tauri.conf.json`: no window removal (dock stays); tray built in code. Add tray asset to
  `bundle.icon` only if the build needs it.
- `package.json`: add `@tauri-apps/plugin-notification`.

### 7. Frontend (`src/`)
- `src/types.ts`: add `SessionStatus` mirroring the Rust struct.
- `src/api.ts`: typed wrappers (camelCase invoke args) — `readSessionStatuses()`,
  `installStatusHooks()`, `uninstallStatusHooks()`, `hooksInstalled()`.
- `src/App.tsx`: **onboarding control** — when `hooksInstalled()` is false, a banner "Enable live
  session tracking" → `installStatusHooks()` (one-line note that it edits `~/.claude/settings.json`
  additively), plus an uninstall toggle when installed. Also `listen("session-status-changed", …)`
  via `@tauri-apps/api/event` → `readSessionStatuses()` → hold a `Map<sessionId, status>` in state.
- `src/components/SessionCard.tsx`: add optional `status?: "running" | "waiting"` prop and render a
  matching badge, so the window and the tray tell the same story. Pass it from `App.tsx`.

### 8. Contract sync (per CLAUDE.md / ARCHITECTURE.md)
- Each new command: `lib.rs` fn + `generate_handler!` registration + `api.ts` wrapper (camelCase).
- `SessionStatus` kept in sync Rust ↔ `src/types.ts`.
- `notification:default` (and any tray/menu perm) in `capabilities/default.json`.
- Update `docs/ARCHITECTURE.md` IPC table with the four new commands and the status-file
  read/write + hook-management contract.

---

## Testing & verification

**Rust (`cd src-tauri && cargo test`; `. "$HOME/.cargo/env"` first if `cargo` is missing):**
- `read_session_statuses` parses a temp status dir and skips malformed files (mirror existing tests).
- Merge helpers: install adds our entries **without clobbering** a pre-existing unrelated hook;
  install is idempotent; uninstall removes exactly ours and leaves the user's intact; create-if-missing
  and unknown-key preservation. Operate on `serde_json::Value` / `tempfile`; never touch real `~/.claude`.
- `parse_iso_to_epoch` + `format_relative_secs` boundaries ("just now" / m / h / d).
- `build_menu_rows`: live-first ordering, dedup by id, truncation to 10.

**Frontend (`npm test`, then `npm run build` to typecheck):**
- `src/api.test.ts`: the four new commands assert exact command name + camelCase arg shape.
- `SessionCard.test.tsx`: renders the correct badge for `running` / `waiting` / none.
- Onboarding control: enabled/disabled state + callback fired (per the CLAUDE.md UI-test rule).

**Manual end-to-end (`npm run tauri dev`):**
1. Click "Enable live session tracking" → hooks appear in `~/.claude/settings.json` (old user hook
   untouched) and `~/.claude/session-status/hook.sh` exists and is executable.
2. Start a real `claude` session → a 🟢 `running` row appears in the tray within ~1–2 s.
3. Let Claude finish a turn → row flips to 🟠 `waiting`, tray shows the attention icon, **one** OS
   notification fires.
4. Run a task that spawns sub-agents → confirm **no** extra dings/rows from `SubagentStop`.
5. Click a tray row → project opens in VS Code. `Quit` exits; closing the window keeps the tray alive.
6. End the session → its row drops off the live list.

**README:** user-visible feature (tray, notifications, onboarding, new dep) → run `/update-readme` at the end.

---

## Risks to validate during implementation
- **Hook stdin field/event names** — dump one real payload before finalizing the `sed` extraction.
  Fallback if robust JSON parsing is ever needed: a tiny second Rust `[[bin]]` the hook invokes
  (reuses `serde_json`), at the cost of a bundled sidecar.
- **settings.json** may be absent or hand-formatted — merge must create-if-missing and preserve unknown keys.
- **Tauri 2 tray/notification permission strings** — verify against the build denial and add to
  `capabilities/default.json`.
- **macOS thread-safety** — mutate tray menu/icon via `run_on_main_thread`, not the poll thread directly.

## Primary files to modify
- `src-tauri/src/lib.rs` — `SessionStatus`, 4 commands, merge/relative/menu helpers, `scan_sessions()`
  refactor, `StatusState`, poll thread, tray+menu, window-close handling.
- `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`, `src-tauri/capabilities/default.json` — feature,
  dep, permissions.
- `src/api.ts`, `src/types.ts` — wrappers + `SessionStatus`.
- `src/App.tsx`, `src/components/SessionCard.tsx` — onboarding + status badge + event listener.
- New: `src-tauri/icons/tray-attention.png`; `~/.claude/session-status/hook.sh` (written at runtime,
  not committed).
- Docs: `docs/ARCHITECTURE.md`, `README.md` (via `/update-readme`).