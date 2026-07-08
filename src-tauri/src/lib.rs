use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;
use tauri::menu::{MenuBuilder, MenuItemBuilder, PredefinedMenuItem};
use tauri::tray::TrayIcon;
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

/// One Claude Code session, distilled from a single `.jsonl` file.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
struct Session {
    /// UUID taken from the filename.
    id: String,
    /// Absolute path to the `.jsonl` file (used for rename writes).
    file_path: String,
    /// The raw `~/.claude/projects` subdirectory name this session lives in.
    project_dir: String,
    /// Friendly project label (basename of the cwd, falling back to the dir).
    project_label: String,
    /// Last-seen `ai-title`, if any.
    name: Option<String>,
    /// Working directory from user messages.
    cwd: Option<String>,
    /// Timestamp of the first user message (ISO string).
    created: Option<String>,
    /// Timestamp of the last entry (ISO string).
    last_active: Option<String>,
    /// Message count from the last `turn_duration` system entry.
    message_count: Option<u64>,
    /// Sum of input + output tokens across assistant messages.
    total_tokens: u64,
    /// Last-seen assistant model id.
    model: Option<String>,
    /// First real user message text.
    first_message: Option<String>,
    /// Last-seen `last-prompt`.
    last_message: Option<String>,
}

/// Live status of a session, written by the installed Claude Code hooks to
/// `~/.claude/session-status/<session_id>.json`.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "camelCase")]
struct SessionStatus {
    session_id: String,
    /// `"running"` or `"waiting"`.
    status: String,
    cwd: Option<String>,
    transcript_path: Option<String>,
    /// Epoch seconds, as written by the hook script (`date +%s`).
    updated_at: i64,
}

/// Pull a plain-text representation out of a message `content` field, which may
/// be either a string or an array of content blocks.
fn extract_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        }
        Value::Array(blocks) => {
            let mut parts: Vec<String> = Vec::new();
            for b in blocks {
                if b.get("type").and_then(|v| v.as_str()) == Some("text") {
                    if let Some(t) = b.get("text").and_then(|v| v.as_str()) {
                        if !t.trim().is_empty() {
                            parts.push(t.trim().to_string());
                        }
                    }
                }
            }
            if parts.is_empty() {
                None
            } else {
                Some(parts.join("\n"))
            }
        }
        _ => None,
    }
}

/// Parse a single session file into a `Session`. Returns `None` if the file is
/// empty or unreadable.
fn parse_session(path: &Path, project_dir: &str) -> Option<Session> {
    let file = fs::File::open(path).ok()?;
    let reader = BufReader::new(file);

    let id = path.file_stem()?.to_string_lossy().to_string();

    let mut name: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut created: Option<String> = None;
    let mut last_active: Option<String> = None;
    let mut message_count: Option<u64> = None;
    let mut total_tokens: u64 = 0;
    let mut model: Option<String> = None;
    let mut first_message: Option<String> = None;
    let mut last_message: Option<String> = None;

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => continue,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let obj: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => continue,
        };

        // Track the last timestamp seen anywhere in the file.
        if let Some(ts) = obj.get("timestamp").and_then(|v| v.as_str()) {
            last_active = Some(ts.to_string());
        }

        let entry_type = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");

        match entry_type {
            "ai-title" => {
                if let Some(t) = obj.get("aiTitle").and_then(|v| v.as_str()) {
                    name = Some(t.to_string());
                }
            }
            "last-prompt" => {
                if let Some(p) = obj.get("lastPrompt").and_then(|v| v.as_str()) {
                    last_message = Some(p.to_string());
                }
            }
            "user" => {
                if cwd.is_none() {
                    if let Some(c) = obj.get("cwd").and_then(|v| v.as_str()) {
                        cwd = Some(c.to_string());
                    }
                }
                if let Some(content) = obj.get("message").and_then(|m| m.get("content")) {
                    if let Some(text) = extract_text(content) {
                        if first_message.is_none() {
                            first_message = Some(text);
                            // First user message also fixes the created time.
                            if let Some(ts) = obj.get("timestamp").and_then(|v| v.as_str()) {
                                created = Some(ts.to_string());
                            }
                        }
                    }
                }
            }
            "assistant" => {
                if let Some(message) = obj.get("message") {
                    if let Some(m) = message.get("model").and_then(|v| v.as_str()) {
                        model = Some(m.to_string());
                    }
                    if let Some(usage) = message.get("usage") {
                        let input = usage
                            .get("input_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        let output = usage
                            .get("output_tokens")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        total_tokens += input + output;
                    }
                }
            }
            "system" => {
                if obj.get("subtype").and_then(|v| v.as_str()) == Some("turn_duration") {
                    if let Some(mc) = obj.get("messageCount").and_then(|v| v.as_u64()) {
                        message_count = Some(mc);
                    }
                }
            }
            _ => {}
        }
    }

    // Friendly label: basename of cwd, else last segment of the dir name.
    let project_label = cwd
        .as_ref()
        .and_then(|c| c.rsplit('/').next())
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            project_dir
                .rsplit('-')
                .next()
                .unwrap_or(project_dir)
                .to_string()
        });

    Some(Session {
        id,
        file_path: path.to_string_lossy().to_string(),
        project_dir: project_dir.to_string(),
        project_label,
        name,
        cwd,
        created,
        last_active,
        message_count,
        total_tokens,
        model,
        first_message,
        last_message,
    })
}

/// Scan a `~/.claude/projects/`-shaped directory and return every parsed session.
fn scan_sessions(projects: &Path) -> Vec<Session> {
    if !projects.exists() {
        return Vec::new();
    }

    let mut sessions = Vec::new();
    let dirs = match fs::read_dir(projects) {
        Ok(d) => d,
        Err(_) => return Vec::new(),
    };
    for dir_entry in dirs.flatten() {
        let dir_path = dir_entry.path();
        if !dir_path.is_dir() {
            continue;
        }
        let project_dir = dir_entry.file_name().to_string_lossy().to_string();
        let files = match fs::read_dir(&dir_path) {
            Ok(f) => f,
            Err(_) => continue,
        };
        for file_entry in files.flatten() {
            let file_path = file_entry.path();
            if file_path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            if let Some(session) = parse_session(&file_path, &project_dir) {
                sessions.push(session);
            }
        }
    }

    sessions
}

/// Scan `~/.claude/projects/` and return every parsed session.
#[tauri::command]
fn list_sessions() -> Result<Vec<Session>, String> {
    let home = dirs::home_dir().ok_or("Could not resolve home directory")?;
    Ok(scan_sessions(&home.join(".claude").join("projects")))
}

/// Append a new `ai-title` entry to the session file. The viewer reads the
/// last-seen title, so appending renames without destroying history — the same
/// approach `claude /rename` uses.
#[tauri::command]
fn rename_session(file_path: String, session_id: String, new_title: String) -> Result<(), String> {
    let path = PathBuf::from(&file_path);
    if !path.exists() {
        return Err(format!("Session file not found: {file_path}"));
    }

    let entry = serde_json::json!({
        "type": "ai-title",
        "aiTitle": new_title,
        "sessionId": session_id,
    });

    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
    writeln!(file, "{}", entry).map_err(|e| e.to_string())?;
    Ok(())
}

/// Open a directory in Finder.
#[tauri::command]
fn open_in_finder(path: String) -> Result<(), String> {
    Command::new("open")
        .arg(&path)
        .spawn()
        .map_err(|e| format!("Could not open Finder: {e}"))?;
    Ok(())
}

/// Open a directory in VS Code. Uses the `code` CLI when available, otherwise
/// falls back to macOS `open -a`.
#[tauri::command]
fn open_in_vscode(path: String) -> Result<(), String> {
    // Try the `code` CLI first (handles common install locations since a
    // Finder-launched app has a minimal PATH).
    let candidates = [
        "code",
        "/usr/local/bin/code",
        "/opt/homebrew/bin/code",
    ];
    for c in candidates {
        if Command::new(c).arg(&path).spawn().is_ok() {
            return Ok(());
        }
    }
    // Fallback: open the folder with the VS Code application bundle.
    Command::new("open")
        .args(["-a", "Visual Studio Code", &path])
        .spawn()
        .map_err(|e| format!("Could not open VS Code: {e}"))?;
    Ok(())
}

fn favorites_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("favorites.json"))
}

fn favorite_projects_path(app: &tauri::AppHandle) -> Result<PathBuf, String> {
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir.join("favorite_projects.json"))
}

/// Read favorited session ids from a `favorites.json` at `path`. Missing or
/// malformed files yield an empty set rather than an error.
fn read_favorites(path: &Path) -> Result<Vec<String>, String> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let data = fs::read_to_string(path).map_err(|e| e.to_string())?;
    Ok(serde_json::from_str(&data).unwrap_or_default())
}

/// Toggle a session id in the `favorites.json` at `path` and persist the full,
/// sorted set. Returns the updated set.
fn write_favorite(path: &Path, session_id: &str, favorite: bool) -> Result<Vec<String>, String> {
    let mut ids: BTreeSet<String> = read_favorites(path)?.into_iter().collect();

    if favorite {
        ids.insert(session_id.to_string());
    } else {
        ids.remove(session_id);
    }

    let out: Vec<String> = ids.into_iter().collect();
    fs::write(path, serde_json::to_string(&out).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Read the set of favorited session ids from app data.
#[tauri::command]
fn get_favorites(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    read_favorites(&favorites_path(&app)?)
}

/// Toggle a session's favorite state and persist the full set.
#[tauri::command]
fn set_favorite(
    app: tauri::AppHandle,
    session_id: String,
    favorite: bool,
) -> Result<Vec<String>, String> {
    write_favorite(&favorites_path(&app)?, &session_id, favorite)
}

/// Read the set of favorited project dirs from app data.
#[tauri::command]
fn get_favorite_projects(app: tauri::AppHandle) -> Result<Vec<String>, String> {
    read_favorites(&favorite_projects_path(&app)?)
}

/// Toggle a project's favorite state and persist the full set. The id is the
/// raw `~/.claude/projects` subdirectory name (`Session.project_dir`).
#[tauri::command]
fn set_favorite_project(
    app: tauri::AppHandle,
    project_dir: String,
    favorite: bool,
) -> Result<Vec<String>, String> {
    write_favorite(&favorite_projects_path(&app)?, &project_dir, favorite)
}

// ---------------------------------------------------------------------------
// Live session status: hook install/uninstall, status-file reads, tray data.
// ---------------------------------------------------------------------------

const HOOK_EVENTS: [&str; 5] = [
    "SessionStart",
    "UserPromptSubmit",
    "Stop",
    "Notification",
    "SessionEnd",
];

/// POSIX `sh`, no `jq` dependency. Reads the hook JSON payload from stdin,
/// flattens it to one line, and pulls `session_id` / `cwd` / `transcript_path`
/// out with `sed` (all three are present on every event we subscribe to).
const HOOK_SCRIPT: &str = r#"#!/bin/sh
# Managed by Claude Session Viewer. Do not edit by hand — reinstalling from
# the app will overwrite this file.
event="$1"
status_dir="$HOME/.claude/session-status"
mkdir -p "$status_dir"

input=$(cat)
flat=$(printf '%s' "$input" | tr -d '\n')

session_id=$(printf '%s' "$flat" | sed -n 's/.*"session_id"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
cwd=$(printf '%s' "$flat" | sed -n 's/.*"cwd"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')
transcript_path=$(printf '%s' "$flat" | sed -n 's/.*"transcript_path"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p')

if [ -z "$session_id" ]; then
    exit 0
fi

status_file="$status_dir/$session_id.json"

case "$event" in
    SessionEnd)
        rm -f "$status_file"
        exit 0
        ;;
    SessionStart|UserPromptSubmit)
        status="running"
        ;;
    Stop|Notification)
        status="waiting"
        ;;
    *)
        exit 0
        ;;
esac

updated_at=$(date +%s)

cat > "$status_file" <<STATUSEOF
{"sessionId":"$session_id","status":"$status","cwd":"$cwd","transcriptPath":"$transcript_path","updatedAt":$updated_at}
STATUSEOF
"#;

fn status_dir(home: &Path) -> PathBuf {
    home.join(".claude").join("session-status")
}

fn script_path(home: &Path) -> PathBuf {
    status_dir(home).join("hook.sh")
}

fn settings_path(home: &Path) -> PathBuf {
    home.join(".claude").join("settings.json")
}

/// Read every `<session_id>.json` file in the status dir, skipping malformed
/// or unreadable ones. Mirrors `parse_session`'s robustness.
fn read_session_statuses_from(dir: &Path) -> Vec<SessionStatus> {
    if !dir.exists() {
        return Vec::new();
    }
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return Vec::new(),
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let raw = match fs::read_to_string(&path) {
            Ok(r) => r,
            Err(_) => continue,
        };
        if let Ok(status) = serde_json::from_str::<SessionStatus>(&raw) {
            out.push(status);
        }
    }
    out
}

/// Read the live session statuses from `~/.claude/session-status/`.
#[tauri::command]
fn read_session_statuses() -> Result<Vec<SessionStatus>, String> {
    let home = dirs::home_dir().ok_or("Could not resolve home directory")?;
    Ok(read_session_statuses_from(&status_dir(&home)))
}

/// True if `group` (one entry of a `hooks["<Event>"]` array) already runs our
/// script — i.e. has a command starting with `script_path`.
fn group_has_script(group: &Value, script_path: &str) -> bool {
    group
        .get("hooks")
        .and_then(|h| h.as_array())
        .map(|hooks| {
            hooks.iter().any(|h| {
                h.get("command")
                    .and_then(|c| c.as_str())
                    .map(|c| c.starts_with(script_path))
                    .unwrap_or(false)
            })
        })
        .unwrap_or(false)
}

/// True only if every event we manage already has our hook group installed.
fn has_status_hooks(settings: &Value, script_path: &str) -> bool {
    HOOK_EVENTS.iter().all(|event| {
        settings
            .get("hooks")
            .and_then(|h| h.get(event))
            .and_then(|a| a.as_array())
            .map(|groups| groups.iter().any(|g| group_has_script(g, script_path)))
            .unwrap_or(false)
    })
}

/// Additively merge one hook command group per managed event into
/// `settings["hooks"]`. Creates `hooks` / each event array if missing,
/// preserves unrelated keys and the user's own hook groups, and is
/// idempotent (skips events that already have our entry).
fn merge_status_hooks(settings: &mut Value, script_path: &str) {
    if !settings.is_object() {
        *settings = serde_json::json!({});
    }
    let root = settings.as_object_mut().unwrap();
    let hooks = root.entry("hooks").or_insert_with(|| serde_json::json!({}));
    if !hooks.is_object() {
        *hooks = serde_json::json!({});
    }
    let hooks_obj = hooks.as_object_mut().unwrap();

    for event in HOOK_EVENTS {
        let arr = hooks_obj
            .entry(event)
            .or_insert_with(|| serde_json::json!([]));
        if !arr.is_array() {
            *arr = serde_json::json!([]);
        }
        let arr_mut = arr.as_array_mut().unwrap();
        if !arr_mut.iter().any(|g| group_has_script(g, script_path)) {
            arr_mut.push(serde_json::json!({
                "hooks": [
                    { "type": "command", "command": format!("{script_path} {event}") }
                ]
            }));
        }
    }
}

/// Remove exactly our hook command groups from `settings["hooks"]`, leaving
/// any other groups (including the user's own hooks) untouched.
fn remove_status_hooks(settings: &mut Value, script_path: &str) {
    let Some(hooks_obj) = settings.get_mut("hooks").and_then(|h| h.as_object_mut()) else {
        return;
    };
    for event in HOOK_EVENTS {
        if let Some(arr) = hooks_obj.get_mut(event).and_then(|a| a.as_array_mut()) {
            arr.retain(|g| !group_has_script(g, script_path));
        }
    }
}

/// Write `hook.sh` (executable) and merge our hook groups into
/// `~/.claude/settings.json`, creating either if missing.
#[tauri::command]
fn install_status_hooks() -> Result<(), String> {
    let home = dirs::home_dir().ok_or("Could not resolve home directory")?;

    fs::create_dir_all(status_dir(&home)).map_err(|e| e.to_string())?;
    let script = script_path(&home);
    fs::write(&script, HOOK_SCRIPT).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&script)
            .map_err(|e| e.to_string())?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&script, perms).map_err(|e| e.to_string())?;
    }

    let settings_file = settings_path(&home);
    let mut settings: Value = if settings_file.exists() {
        let raw = fs::read_to_string(&settings_file).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).map_err(|e| e.to_string())?
    } else {
        serde_json::json!({})
    };

    merge_status_hooks(&mut settings, &script.to_string_lossy());

    if let Some(parent) = settings_file.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let serialized = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
    fs::write(&settings_file, serialized).map_err(|e| e.to_string())?;
    Ok(())
}

/// Reverse of `install_status_hooks`: remove our hook groups from
/// `settings.json` (leaving the user's own hooks intact) and delete `hook.sh`.
#[tauri::command]
fn uninstall_status_hooks() -> Result<(), String> {
    let home = dirs::home_dir().ok_or("Could not resolve home directory")?;
    let script = script_path(&home);

    let settings_file = settings_path(&home);
    if settings_file.exists() {
        let raw = fs::read_to_string(&settings_file).map_err(|e| e.to_string())?;
        let mut settings: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        remove_status_hooks(&mut settings, &script.to_string_lossy());
        let serialized = serde_json::to_string_pretty(&settings).map_err(|e| e.to_string())?;
        fs::write(&settings_file, serialized).map_err(|e| e.to_string())?;
    }

    let _ = fs::remove_file(&script);
    Ok(())
}

/// True if both `hook.sh` exists and every managed event is wired up in
/// `settings.json`.
#[tauri::command]
fn hooks_installed() -> Result<bool, String> {
    let home = dirs::home_dir().ok_or("Could not resolve home directory")?;
    let script = script_path(&home);
    if !script.exists() {
        return Ok(false);
    }
    let settings_file = settings_path(&home);
    if !settings_file.exists() {
        return Ok(false);
    }
    let raw = fs::read_to_string(&settings_file).map_err(|e| e.to_string())?;
    let settings: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    Ok(has_status_hooks(&settings, &script.to_string_lossy()))
}

/// Days since the Unix epoch for a Gregorian `y-m-d` date. Howard Hinnant's
/// `days_from_civil` algorithm — dependency-free, correct for any date we'll
/// ever see in a session timestamp.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Parse the fixed `YYYY-MM-DDTHH:MM:SS[.ffffff]Z` format Claude Code writes
/// into epoch seconds. Returns `None` for anything else.
fn parse_iso_to_epoch(s: &str) -> Option<i64> {
    let s = s.trim();
    let s = s.strip_suffix('Z').unwrap_or(s);
    let (date_part, time_part) = s.split_once('T')?;

    let mut date_iter = date_part.split('-');
    let year: i64 = date_iter.next()?.parse().ok()?;
    let month: i64 = date_iter.next()?.parse().ok()?;
    let day: i64 = date_iter.next()?.parse().ok()?;

    let time_part = time_part.split('.').next()?;
    let mut time_iter = time_part.split(':');
    let hour: i64 = time_iter.next()?.parse().ok()?;
    let minute: i64 = time_iter.next()?.parse().ok()?;
    let second: i64 = time_iter.next()?.parse().ok()?;

    let days = days_from_civil(year, month, day);
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

/// Mirrors `format.ts::formatRelative`'s boundaries ("just now" / m / h / d),
/// rounding to the nearest unit rather than truncating.
fn format_relative_secs(now: i64, then: i64) -> String {
    let diff = (now - then).max(0);
    let mins = (diff + 30) / 60;
    if mins < 1 {
        return "just now".to_string();
    }
    if mins < 60 {
        return format!("{mins}m ago");
    }
    let hours = (mins + 30) / 60;
    if hours < 24 {
        return format!("{hours}h ago");
    }
    let days = (hours + 12) / 24;
    format!("{days}d ago")
}

fn now_epoch() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// One row in the tray menu / live list.
#[derive(Debug, Clone, PartialEq)]
struct MenuRow {
    id: String,
    session_id: String,
    label: String,
    cwd: Option<String>,
}

/// Build the tray's row list: live sessions first (enriched with title /
/// project from the cached scan when a match exists), then the most
/// recently active non-live sessions, deduped by id, capped at 10 total.
fn build_menu_rows(statuses: &[SessionStatus], recent: &[Session], now: i64) -> Vec<MenuRow> {
    let mut rows = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    for status in statuses {
        let matched = recent.iter().find(|s| s.id == status.session_id);
        let glyph = if status.status == "waiting" {
            "🟠"
        } else {
            "🟢"
        };
        let title = matched
            .and_then(|s| s.name.clone())
            .unwrap_or_else(|| "Untitled session".to_string());
        let project = matched
            .map(|s| s.project_label.clone())
            .or_else(|| {
                status
                    .cwd
                    .as_ref()
                    .and_then(|c| c.rsplit('/').next())
                    .map(|s| s.to_string())
            })
            .unwrap_or_default();
        let rel = format_relative_secs(now, status.updated_at);
        let label = format!("{glyph} {title} — {project} · {rel}");
        let cwd = matched
            .and_then(|s| s.cwd.clone())
            .or_else(|| status.cwd.clone());

        rows.push(MenuRow {
            id: status.session_id.clone(),
            session_id: status.session_id.clone(),
            label,
            cwd,
        });
        seen.insert(status.session_id.clone());
    }

    let mut fill: Vec<&Session> = recent.iter().filter(|s| !seen.contains(&s.id)).collect();
    fill.sort_by(|a, b| {
        let ea = a
            .last_active
            .as_deref()
            .and_then(parse_iso_to_epoch)
            .unwrap_or(0);
        let eb = b
            .last_active
            .as_deref()
            .and_then(parse_iso_to_epoch)
            .unwrap_or(0);
        eb.cmp(&ea)
    });

    for s in fill {
        if rows.len() >= 10 {
            break;
        }
        let title = s.name.clone().unwrap_or_else(|| "Untitled session".to_string());
        let rel = s
            .last_active
            .as_deref()
            .and_then(parse_iso_to_epoch)
            .map(|t| format_relative_secs(now, t))
            .unwrap_or_default();
        let label = format!("⚪ {title} — {} · {rel}", s.project_label);
        rows.push(MenuRow {
            id: s.id.clone(),
            session_id: s.id.clone(),
            label,
            cwd: s.cwd.clone(),
        });
    }

    rows.truncate(10);
    rows
}

fn header_text(statuses: &[SessionStatus]) -> String {
    let waiting = statuses.iter().filter(|s| s.status == "waiting").count();
    let running = statuses.iter().filter(|s| s.status == "running").count();
    if waiting == 0 && running == 0 {
        "No live sessions".to_string()
    } else {
        format!("{waiting} waiting · {running} running")
    }
}

fn default_tray_icon() -> tauri::image::Image<'static> {
    tauri::image::Image::from_bytes(include_bytes!("../icons/32x32.png"))
        .expect("bundled tray icon is valid PNG")
}

fn attention_tray_icon() -> tauri::image::Image<'static> {
    tauri::image::Image::from_bytes(include_bytes!("../icons/tray-attention.png"))
        .expect("bundled tray icon is valid PNG")
}

/// Managed state for the tray + poll thread: the last-seen status per session
/// (for edge-triggered notifications), the cached recent-scan (refreshed on
/// launch and Refresh only), and the live `TrayIcon` handle.
struct StatusState {
    prev_status: Mutex<HashMap<String, String>>,
    recent: Mutex<Vec<Session>>,
    rows: Mutex<Vec<MenuRow>>,
    tray: Mutex<Option<TrayIcon>>,
}

/// Rebuild the tray's menu from `rows` (header + up to 10 rows + static
/// actions) and set it on `tray`.
fn rebuild_tray_menu(
    app: &AppHandle,
    tray: &TrayIcon,
    statuses: &[SessionStatus],
    rows: &[MenuRow],
) -> Result<(), String> {
    let header = MenuItemBuilder::with_id("header", header_text(statuses))
        .enabled(false)
        .build(app)
        .map_err(|e| e.to_string())?;

    let mut builder = MenuBuilder::new(app).item(&header);

    let row_items: Vec<_> = rows
        .iter()
        .map(|row| {
            MenuItemBuilder::with_id(format!("open:{}", row.session_id), &row.label)
                .enabled(row.cwd.is_some())
                .build(app)
                .map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, String>>()?;
    for item in &row_items {
        builder = builder.item(item);
    }

    let sep = PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?;
    let open_viewer = MenuItemBuilder::with_id("open_viewer", "Open Session Viewer")
        .build(app)
        .map_err(|e| e.to_string())?;
    let refresh = MenuItemBuilder::with_id("refresh", "Refresh")
        .build(app)
        .map_err(|e| e.to_string())?;
    let quit = MenuItemBuilder::with_id("quit", "Quit")
        .build(app)
        .map_err(|e| e.to_string())?;

    let menu = builder
        .item(&sep)
        .item(&open_viewer)
        .item(&refresh)
        .item(&quit)
        .build()
        .map_err(|e| e.to_string())?;

    tray.set_menu(Some(menu)).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            list_sessions,
            rename_session,
            open_in_finder,
            open_in_vscode,
            get_favorites,
            set_favorite,
            get_favorite_projects,
            set_favorite_project,
            read_session_statuses,
            install_status_hooks,
            uninstall_status_hooks,
            hooks_installed
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .setup(|app| {
            let home = dirs::home_dir().expect("Could not resolve home directory");
            let recent = scan_sessions(&home.join(".claude").join("projects"));
            let statuses = read_session_statuses_from(&status_dir(&home));
            let rows = build_menu_rows(&statuses, &recent, now_epoch());

            app.manage(StatusState {
                prev_status: Mutex::new(
                    statuses
                        .iter()
                        .map(|s| (s.session_id.clone(), s.status.clone()))
                        .collect(),
                ),
                recent: Mutex::new(recent),
                rows: Mutex::new(rows.clone()),
                tray: Mutex::new(None),
            });

            let app_handle = app.handle().clone();
            let tray = TrayIconBuilder::new()
                .icon(default_tray_icon())
                .on_menu_event(move |app, event| {
                    let id = event.id().0.as_str();
                    match id {
                        "open_viewer" => {
                            if let Some(window) = app.get_webview_window("main") {
                                let _ = window.show();
                                let _ = window.set_focus();
                            }
                        }
                        "refresh" => {
                            if let Some(home) = dirs::home_dir() {
                                let recent = scan_sessions(&home.join(".claude").join("projects"));
                                let statuses = read_session_statuses_from(&status_dir(&home));
                                let rows = build_menu_rows(&statuses, &recent, now_epoch());
                                let state = app.state::<StatusState>();
                                *state.recent.lock().unwrap() = recent;
                                *state.rows.lock().unwrap() = rows.clone();
                                if let Some(tray) = state.tray.lock().unwrap().as_ref() {
                                    let _ = rebuild_tray_menu(app, tray, &statuses, &rows);
                                }
                                let _ = app.emit("session-status-changed", ());
                            }
                        }
                        "quit" => app.exit(0),
                        other => {
                            if let Some(session_id) = other.strip_prefix("open:") {
                                let state = app.state::<StatusState>();
                                let rows = state.rows.lock().unwrap();
                                if let Some(row) = rows.iter().find(|r| r.session_id == session_id) {
                                    if let Some(cwd) = row.cwd.clone() {
                                        let _ = open_in_vscode(cwd);
                                    }
                                }
                            }
                        }
                    }
                })
                .build(app)?;

            rebuild_tray_menu(&app_handle, &tray, &statuses, &rows)
                .expect("initial tray menu should build");
            *app.state::<StatusState>().tray.lock().unwrap() = Some(tray);

            let poll_handle = app.handle().clone();
            thread::spawn(move || {
                let home = dirs::home_dir().expect("Could not resolve home directory");
                let dir = status_dir(&home);
                loop {
                    thread::sleep(Duration::from_secs(1));

                    let statuses = read_session_statuses_from(&dir);
                    let state = poll_handle.state::<StatusState>();

                    let mut newly_waiting: Vec<SessionStatus> = Vec::new();
                    {
                        let mut prev = state.prev_status.lock().unwrap();
                        for s in &statuses {
                            let was_waiting =
                                prev.get(&s.session_id).map(|v| v == "waiting").unwrap_or(false);
                            if s.status == "waiting" && !was_waiting {
                                newly_waiting.push(s.clone());
                            }
                        }
                        *prev = statuses
                            .iter()
                            .map(|s| (s.session_id.clone(), s.status.clone()))
                            .collect();
                    }

                    let recent = state.recent.lock().unwrap().clone();
                    let rows = build_menu_rows(&statuses, &recent, now_epoch());
                    *state.rows.lock().unwrap() = rows.clone();
                    let any_waiting = statuses.iter().any(|s| s.status == "waiting");

                    let main_thread_handle = poll_handle.clone();
                    let statuses_for_main = statuses.clone();
                    let rows_for_main = rows.clone();
                    let _ = poll_handle.run_on_main_thread(move || {
                        let state = main_thread_handle.state::<StatusState>();
                        let tray_guard = state.tray.lock().unwrap();
                        if let Some(tray) = tray_guard.as_ref() {
                            let _ = rebuild_tray_menu(
                                &main_thread_handle,
                                tray,
                                &statuses_for_main,
                                &rows_for_main,
                            );
                            let icon = if any_waiting {
                                attention_tray_icon()
                            } else {
                                default_tray_icon()
                            };
                            let _ = tray.set_icon_as_template(!any_waiting);
                            let _ = tray.set_icon(Some(icon));
                        }
                    });

                    for s in newly_waiting {
                        let project = recent
                            .iter()
                            .find(|r| r.id == s.session_id)
                            .map(|r| r.project_label.clone())
                            .or_else(|| {
                                s.cwd
                                    .as_ref()
                                    .and_then(|c| c.rsplit('/').next())
                                    .map(|c| c.to_string())
                            })
                            .unwrap_or_else(|| "Session".to_string());
                        let _ = poll_handle
                            .notification()
                            .builder()
                            .title(format!("{project} needs you"))
                            .body("Claude is waiting for your input")
                            .show();
                    }

                    let _ = poll_handle.emit("session-status-changed", ());
                }
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::{NamedTempFile, TempDir};

    // ---- extract_text -------------------------------------------------------

    #[test]
    fn extract_text_plain_string() {
        assert_eq!(
            extract_text(&json!("hello world")),
            Some("hello world".to_string())
        );
    }

    #[test]
    fn extract_text_trims_and_drops_blank_strings() {
        assert_eq!(extract_text(&json!("  spaced  ")), Some("spaced".to_string()));
        assert_eq!(extract_text(&json!("   ")), None);
        assert_eq!(extract_text(&json!("")), None);
    }

    #[test]
    fn extract_text_joins_text_blocks_and_ignores_others() {
        let content = json!([
            { "type": "text", "text": "first" },
            { "type": "tool_use", "name": "Bash", "input": {} },
            { "type": "tool_result", "content": "ignored" },
            { "type": "text", "text": "second" },
        ]);
        assert_eq!(extract_text(&content), Some("first\nsecond".to_string()));
    }

    #[test]
    fn extract_text_array_with_no_text_blocks_is_none() {
        let content = json!([{ "type": "tool_result", "content": "x" }]);
        assert_eq!(extract_text(&content), None);
    }

    #[test]
    fn extract_text_non_string_non_array_is_none() {
        assert_eq!(extract_text(&json!(42)), None);
        assert_eq!(extract_text(&json!(null)), None);
    }

    // ---- parse_session ------------------------------------------------------

    /// Write `lines` (already-serialized JSONL strings) to a temp `.jsonl` file
    /// whose stem is a fixed UUID, then parse it.
    fn parse_lines(lines: &[&str]) -> Session {
        let dir = TempDir::new().unwrap();
        let path = dir
            .path()
            .join("11111111-2222-3333-4444-555555555555.jsonl");
        let mut f = fs::File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        f.flush().unwrap();
        parse_session(&path, "-Users-me-proj").expect("session should parse")
    }

    #[test]
    fn parse_session_id_comes_from_filename() {
        let s = parse_lines(&[]);
        assert_eq!(s.id, "11111111-2222-3333-4444-555555555555");
    }

    #[test]
    fn parse_session_last_ai_title_and_last_prompt_win() {
        let s = parse_lines(&[
            r#"{"type":"ai-title","aiTitle":"first title"}"#,
            r#"{"type":"last-prompt","lastPrompt":"first prompt"}"#,
            r#"{"type":"ai-title","aiTitle":"second title"}"#,
            r#"{"type":"last-prompt","lastPrompt":"final prompt"}"#,
        ]);
        assert_eq!(s.name.as_deref(), Some("second title"));
        assert_eq!(s.last_message.as_deref(), Some("final prompt"));
    }

    #[test]
    fn parse_session_sums_assistant_tokens() {
        let s = parse_lines(&[
            r#"{"type":"assistant","message":{"model":"claude-opus-4-7","usage":{"input_tokens":10,"output_tokens":5}}}"#,
            r#"{"type":"assistant","message":{"model":"claude-sonnet-4-6","usage":{"input_tokens":100,"output_tokens":50}}}"#,
        ]);
        assert_eq!(s.total_tokens, 165);
        // model = last seen assistant model.
        assert_eq!(s.model.as_deref(), Some("claude-sonnet-4-6"));
    }

    #[test]
    fn parse_session_missing_usage_fields_default_to_zero() {
        let s = parse_lines(&[
            r#"{"type":"assistant","message":{"usage":{"input_tokens":7}}}"#,
        ]);
        assert_eq!(s.total_tokens, 7);
    }

    #[test]
    fn parse_session_message_count_takes_last_turn_duration() {
        let s = parse_lines(&[
            r#"{"type":"system","subtype":"turn_duration","messageCount":2}"#,
            r#"{"type":"system","subtype":"other","messageCount":999}"#,
            r#"{"type":"system","subtype":"turn_duration","messageCount":8}"#,
        ]);
        assert_eq!(s.message_count, Some(8));
    }

    #[test]
    fn parse_session_created_and_last_active_timestamps() {
        let s = parse_lines(&[
            r#"{"type":"user","cwd":"/Users/me/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"hi"}}"#,
            r#"{"type":"assistant","timestamp":"2026-01-01T00:00:05Z","message":{"usage":{"input_tokens":1,"output_tokens":1}}}"#,
            r#"{"type":"last-prompt","lastPrompt":"bye","timestamp":"2026-01-02T12:00:00Z"}"#,
        ]);
        // created = first user message with text; last_active = last timestamp anywhere.
        assert_eq!(s.created.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(s.last_active.as_deref(), Some("2026-01-02T12:00:00Z"));
        assert_eq!(s.first_message.as_deref(), Some("hi"));
        assert_eq!(s.cwd.as_deref(), Some("/Users/me/proj"));
    }

    #[test]
    fn parse_session_created_skips_blank_first_user_message() {
        let s = parse_lines(&[
            r#"{"type":"user","cwd":"/Users/me/proj","timestamp":"2026-01-01T00:00:00Z","message":{"content":"   "}}"#,
            r#"{"type":"user","timestamp":"2026-01-01T00:00:09Z","message":{"content":"real first"}}"#,
        ]);
        assert_eq!(s.first_message.as_deref(), Some("real first"));
        assert_eq!(s.created.as_deref(), Some("2026-01-01T00:00:09Z"));
    }

    #[test]
    fn parse_session_project_label_prefers_cwd_basename() {
        let s = parse_lines(&[
            r#"{"type":"user","cwd":"/Users/me/code/my-app","message":{"content":"hi"}}"#,
        ]);
        assert_eq!(s.project_label, "my-app");
    }

    #[test]
    fn parse_session_project_label_falls_back_to_dir_segment() {
        // No cwd anywhere -> fall back to last `-` segment of the project dir.
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("abc.jsonl");
        fs::File::create(&path).unwrap();
        let s = parse_session(&path, "-Users-me-Tess-finance").unwrap();
        assert_eq!(s.project_label, "finance");
        assert_eq!(s.cwd, None);
    }

    #[test]
    fn parse_session_skips_blank_and_malformed_lines() {
        let s = parse_lines(&[
            r#"{"type":"ai-title","aiTitle":"good"}"#,
            "",
            "   ",
            "{ this is not json",
            r#"{"type":"last-prompt","lastPrompt":"still parsed"}"#,
        ]);
        assert_eq!(s.name.as_deref(), Some("good"));
        assert_eq!(s.last_message.as_deref(), Some("still parsed"));
    }

    // ---- rename_session -----------------------------------------------------

    #[test]
    fn rename_session_appends_without_destroying_history() {
        let mut tmp = NamedTempFile::new().unwrap();
        writeln!(tmp, r#"{{"type":"ai-title","aiTitle":"old"}}"#).unwrap();
        writeln!(tmp, r#"{{"type":"user","message":{{"content":"hi"}}}}"#).unwrap();
        tmp.flush().unwrap();
        let path = tmp.path().to_path_buf();

        rename_session(
            path.to_string_lossy().to_string(),
            "sid-123".to_string(),
            "new name".to_string(),
        )
        .unwrap();

        let contents = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = contents.lines().collect();
        // Original two lines preserved, one appended.
        assert_eq!(lines.len(), 3);
        assert!(lines[0].contains("\"old\""));
        let appended: Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(appended["type"], "ai-title");
        assert_eq!(appended["aiTitle"], "new name");
        assert_eq!(appended["sessionId"], "sid-123");

        // Parser now reports the appended (last) title.
        let parsed = parse_session(&path, "-proj").unwrap();
        assert_eq!(parsed.name.as_deref(), Some("new name"));
    }

    #[test]
    fn rename_session_errors_on_missing_file() {
        let err = rename_session(
            "/no/such/file.jsonl".to_string(),
            "sid".to_string(),
            "x".to_string(),
        )
        .unwrap_err();
        assert!(err.contains("not found"));
    }

    // ---- favorites ----------------------------------------------------------

    #[test]
    fn read_favorites_missing_file_is_empty() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("favorites.json");
        assert_eq!(read_favorites(&path).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn write_favorite_round_trips_add_and_remove() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("favorites.json");

        let after_add = write_favorite(&path, "b", true).unwrap();
        assert_eq!(after_add, vec!["b"]);
        // Sorted set: adding "a" puts it ahead of "b".
        let after_second = write_favorite(&path, "a", true).unwrap();
        assert_eq!(after_second, vec!["a", "b"]);
        // Persisted to disk between calls.
        assert_eq!(read_favorites(&path).unwrap(), vec!["a", "b"]);

        let after_remove = write_favorite(&path, "a", false).unwrap();
        assert_eq!(after_remove, vec!["b"]);
    }

    #[test]
    fn write_favorite_is_idempotent() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("favorites.json");
        write_favorite(&path, "x", true).unwrap();
        let twice = write_favorite(&path, "x", true).unwrap();
        assert_eq!(twice, vec!["x"]);
        // Removing something absent is a no-op, not an error.
        let removed = write_favorite(&path, "absent", false).unwrap();
        assert_eq!(removed, vec!["x"]);
    }

    // ---- read_session_statuses_from -----------------------------------------

    #[test]
    fn read_session_statuses_parses_valid_files_and_skips_malformed() {
        let dir = TempDir::new().unwrap();
        fs::write(
            dir.path().join("aaa.json"),
            r#"{"sessionId":"aaa","status":"running","cwd":"/x","transcriptPath":"/y","updatedAt":100}"#,
        )
        .unwrap();
        fs::write(dir.path().join("bbb.json"), "{ not json").unwrap();
        fs::write(dir.path().join("ignored.txt"), "irrelevant").unwrap();

        let statuses = read_session_statuses_from(dir.path());
        assert_eq!(statuses.len(), 1);
        assert_eq!(statuses[0].session_id, "aaa");
        assert_eq!(statuses[0].status, "running");
        assert_eq!(statuses[0].updated_at, 100);
    }

    #[test]
    fn read_session_statuses_missing_dir_is_empty() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("does-not-exist");
        assert_eq!(read_session_statuses_from(&missing), Vec::new());
    }

    // ---- hook merge helpers --------------------------------------------------

    const SCRIPT: &str = "/Users/me/.claude/session-status/hook.sh";

    #[test]
    fn merge_status_hooks_adds_entry_per_event_without_clobbering_existing_hook() {
        let mut settings = json!({
            "hooks": {
                "Stop": [
                    { "hooks": [ { "type": "command", "command": "afplay ding.aiff", "async": true } ] }
                ]
            },
            "model": "sonnet"
        });

        merge_status_hooks(&mut settings, SCRIPT);

        // The user's own Stop hook is still there, alongside ours.
        let stop_group = settings["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop_group.len(), 2);
        assert_eq!(stop_group[0]["hooks"][0]["command"], "afplay ding.aiff");
        assert_eq!(
            stop_group[1]["hooks"][0]["command"],
            format!("{SCRIPT} Stop")
        );

        // Every managed event now has our group.
        assert!(has_status_hooks(&settings, SCRIPT));
        // Unrelated top-level key preserved.
        assert_eq!(settings["model"], "sonnet");
    }

    #[test]
    fn merge_status_hooks_is_idempotent() {
        let mut settings = json!({});
        merge_status_hooks(&mut settings, SCRIPT);
        merge_status_hooks(&mut settings, SCRIPT);

        for event in HOOK_EVENTS {
            assert_eq!(settings["hooks"][event].as_array().unwrap().len(), 1);
        }
    }

    #[test]
    fn merge_status_hooks_creates_missing_structure() {
        let mut settings = json!({});
        merge_status_hooks(&mut settings, SCRIPT);
        assert!(has_status_hooks(&settings, SCRIPT));
    }

    #[test]
    fn remove_status_hooks_removes_only_ours() {
        let mut settings = json!({
            "hooks": {
                "Stop": [
                    { "hooks": [ { "type": "command", "command": "afplay ding.aiff", "async": true } ] }
                ]
            }
        });
        merge_status_hooks(&mut settings, SCRIPT);
        assert!(has_status_hooks(&settings, SCRIPT));

        remove_status_hooks(&mut settings, SCRIPT);

        assert!(!has_status_hooks(&settings, SCRIPT));
        let stop_group = settings["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop_group.len(), 1);
        assert_eq!(stop_group[0]["hooks"][0]["command"], "afplay ding.aiff");
    }

    #[test]
    fn has_status_hooks_false_when_only_some_events_present() {
        let mut settings = json!({
            "hooks": {
                "Stop": [
                    { "hooks": [ { "type": "command", "command": format!("{SCRIPT} Stop") } ] }
                ]
            }
        });
        assert!(!has_status_hooks(&settings, SCRIPT));
        merge_status_hooks(&mut settings, SCRIPT);
        assert!(has_status_hooks(&settings, SCRIPT));
    }

    // ---- relative time --------------------------------------------------------

    #[test]
    fn parse_iso_to_epoch_parses_fixed_format() {
        assert_eq!(parse_iso_to_epoch("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_to_epoch("1970-01-01T00:01:00Z"), Some(60));
        assert_eq!(
            parse_iso_to_epoch("2026-01-01T00:00:00.123Z"),
            parse_iso_to_epoch("2026-01-01T00:00:00Z")
        );
        assert_eq!(parse_iso_to_epoch("not a timestamp"), None);
    }

    #[test]
    fn format_relative_secs_boundaries() {
        assert_eq!(format_relative_secs(100, 100), "just now");
        assert_eq!(format_relative_secs(129, 100), "just now"); // rounds down under 30s
        assert_eq!(format_relative_secs(131, 100), "1m ago"); // rounds up over 30s
        assert_eq!(format_relative_secs(100 + 90 * 60, 100), "2h ago");
        assert_eq!(format_relative_secs(100 + 25 * 3600, 100), "1d ago");
    }

    // ---- build_menu_rows --------------------------------------------------------

    fn session(id: &str, name: &str, last_active: &str) -> Session {
        Session {
            id: id.to_string(),
            file_path: format!("/tmp/{id}.jsonl"),
            project_dir: "-Users-me-proj".to_string(),
            project_label: "proj".to_string(),
            name: Some(name.to_string()),
            cwd: Some(format!("/Users/me/{id}")),
            created: None,
            last_active: Some(last_active.to_string()),
            message_count: None,
            total_tokens: 0,
            model: None,
            first_message: None,
            last_message: None,
        }
    }

    fn status(session_id: &str, status: &str, updated_at: i64) -> SessionStatus {
        SessionStatus {
            session_id: session_id.to_string(),
            status: status.to_string(),
            cwd: Some(format!("/Users/me/{session_id}")),
            transcript_path: None,
            updated_at,
        }
    }

    #[test]
    fn build_menu_rows_puts_live_sessions_first() {
        let recent = vec![
            session("old", "Old", "2026-01-01T00:00:00Z"),
            session("live", "Live", "2025-01-01T00:00:00Z"),
        ];
        let statuses = vec![status("live", "waiting", 0)];
        let rows = build_menu_rows(&statuses, &recent, 100);
        assert_eq!(rows[0].session_id, "live");
        assert_eq!(rows[1].session_id, "old");
    }

    #[test]
    fn build_menu_rows_dedups_live_session_from_recent_fill() {
        let recent = vec![session("live", "Live", "2026-01-01T00:00:00Z")];
        let statuses = vec![status("live", "running", 0)];
        let rows = build_menu_rows(&statuses, &recent, 100);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id, "live");
    }

    #[test]
    fn build_menu_rows_truncates_to_ten() {
        let recent: Vec<Session> = (0..15)
            .map(|i| session(&format!("s{i}"), "Name", "2026-01-01T00:00:00Z"))
            .collect();
        let rows = build_menu_rows(&[], &recent, 100);
        assert_eq!(rows.len(), 10);
    }

    #[test]
    fn build_menu_rows_recent_fill_sorted_by_last_active_desc() {
        let recent = vec![
            session("a", "A", "2026-01-01T00:00:00Z"),
            session("b", "B", "2026-01-03T00:00:00Z"),
            session("c", "C", "2026-01-02T00:00:00Z"),
        ];
        let rows = build_menu_rows(&[], &recent, 100);
        assert_eq!(
            rows.iter().map(|r| r.session_id.clone()).collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );
    }
}
