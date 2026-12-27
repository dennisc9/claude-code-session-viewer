//! Decides which project a session belongs to. The rules work on path text, plus
//! a disk check for folders named `app`; see "Project grouping" in
//! `docs/ARCHITECTURE.md`.

use crate::Session;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

/// Old path -> current path, from `project_aliases.json`.
pub type Aliases = BTreeMap<String, String>;

const WORKTREES: &str = "/.claude/worktrees";
/// `WORKTREES` as it appears in a `~/.claude/projects` subdirectory name.
const WORKTREES_ENCODED: &str = "--claude-worktrees-";

/// Read the alias file. A missing file means no aliases; anything other than a
/// JSON object of absolute (or `~/`) paths is an error.
pub fn load_aliases(path: &Path, home: &str) -> Result<Aliases, String> {
    let broken = |e: String| format!("Project aliases ignored: {} {e}", path.display());
    let data = match fs::read_to_string(path) {
        Ok(d) => d,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Aliases::new()),
        Err(e) => return Err(broken(format!("could not be read: {e}"))),
    };
    let raw: Aliases = serde_json::from_str(&data)
        .map_err(|e| broken(format!("is not a JSON object of old path to new path: {e}")))?;

    let absolute = |p: &str| {
        let full = match p.strip_prefix("~/") {
            Some(rest) => format!("{home}/{rest}"),
            None => p.to_string(),
        };
        let trimmed = full.trim_end_matches('/');
        if trimmed.starts_with('/') {
            Ok(trimmed.to_string())
        } else {
            Err(broken(format!("has a path that is not absolute: \"{p}\"")))
        }
    };
    raw.iter()
        .map(|(from, to)| Ok((absolute(from)?, absolute(to)?)))
        .collect()
}

/// Replace the longest aliased folder that contains `path`. Applied once: the
/// result is not looked up again.
fn apply_aliases(path: &str, aliases: &Aliases) -> String {
    aliases
        .iter()
        .filter_map(|(from, to)| {
            let rest = path.strip_prefix(from.as_str())?;
            (rest.is_empty() || rest.starts_with('/')).then_some((from.len(), to, rest))
        })
        .max_by_key(|(len, _, _)| *len)
        .map(|(_, to, rest)| format!("{to}{rest}"))
        .unwrap_or_else(|| path.to_string())
}

/// Split a path inside `<repo>/.claude/worktrees/<name>` into repo and name.
fn split_worktree(path: &str) -> (&str, Option<&str>) {
    for (i, _) in path.match_indices(WORKTREES) {
        let rest = &path[i + WORKTREES.len()..];
        if rest.is_empty() || rest.starts_with('/') {
            let name = rest.split('/').find(|s| !s.is_empty());
            return (&path[..i], name);
        }
    }
    (path, None)
}

/// Add the project roots that `path` (aliases already applied) establishes:
/// - `X` for every `X/app` on the path that is a repo, or is gone from disk and
///   so can't be checked;
/// - the repo of a worktree, unless that repo is such an `app` folder.
///
/// Home and the folders above it are never roots: they would swallow everything.
fn add_roots(path: &str, home: &str, roots: &mut BTreeSet<String>) {
    let can_be_root = |p: &str| !Path::new(home).starts_with(p) && !p.is_empty();
    let (repo, _) = split_worktree(path);

    let mut outer_app = None;
    for (i, name) in repo.match_indices("/app") {
        let (parent, app) = (&repo[..i], &repo[..i + name.len()]);
        let whole_name = repo[app.len()..].is_empty() || repo[app.len()..].starts_with('/');
        // An `app` directly in an `app` repo is part of the same project.
        if !whole_name || !can_be_root(parent) || outer_app == Some(parent) {
            continue;
        }
        // Inside an `app` repo, a missing `app` is more likely a deleted source
        // folder than a project of its own.
        let is_repo = Path::new(app).join(".git").exists();
        if is_repo || (outer_app.is_none() && !Path::new(app).exists()) {
            roots.insert(parent.to_string());
            outer_app = Some(app);
        }
    }

    if repo != path && outer_app != Some(repo) && can_be_root(repo) {
        roots.insert(repo.to_string());
    }
}

/// The project for a path (aliases already applied): the innermost root that
/// contains it, else the folder itself.
fn project_for(path: &str, roots: &BTreeSet<String>) -> String {
    let (repo, _) = split_worktree(path);
    Path::new(repo)
        .ancestors()
        .filter_map(Path::to_str)
        .find(|p| roots.contains(*p))
        .unwrap_or(repo)
        .to_string()
}

/// How Claude Code names a session folder: every character of the path that is
/// not an ASCII letter or digit becomes `-`.
fn encode(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Set `project_key`, `project_label` and `worktree` on every session.
pub fn assign_projects(sessions: &mut [Session], aliases: &Aliases, home: &str) {
    // A session folder is named after the path its sessions started in, so a cwd
    // that encodes to that name speaks for the whole folder, including sessions
    // that recorded no cwd or a different one. Otherwise any cwd does; take the
    // smallest so the result doesn't depend on read order.
    let mut folder_paths: HashMap<String, String> = HashMap::new();
    for s in sessions.iter() {
        let Some(cwd) = &s.cwd else { continue };
        let rank = |p: &str| (encode(p) != s.project_dir, p.to_string());
        folder_paths
            .entry(s.project_dir.clone())
            .and_modify(|p| {
                if rank(cwd) < rank(p) {
                    p.clone_from(cwd);
                }
            })
            .or_insert_with(|| cwd.clone());
    }

    // The path that decides a session's project; None when its folder has no cwd.
    let deciding_path = |s: &Session| {
        let own = s.cwd.as_ref().filter(|c| encode(c) == s.project_dir);
        own.or_else(|| folder_paths.get(&s.project_dir)).cloned()
    };
    let paths: BTreeSet<String> = sessions.iter().filter_map(deciding_path).collect();

    let current = |p: &str| apply_aliases(p.trim_end_matches('/'), aliases);
    let mut roots = BTreeSet::new();
    for p in &paths {
        add_roots(&current(p), home, &mut roots);
    }

    // Lets a worktree folder with no cwd at all find its repo by encoded name.
    // None when repos of different projects share the name.
    let mut repos: BTreeMap<String, Option<String>> = BTreeMap::new();
    for p in &paths {
        let key = project_for(&current(p), &roots);
        repos
            .entry(encode(split_worktree(p).0))
            .and_modify(|known| {
                if known.as_ref() != Some(&key) {
                    *known = None;
                }
            })
            .or_insert(Some(key));
    }

    for s in sessions.iter_mut() {
        let folder_path = folder_paths.get(&s.project_dir);
        s.worktree = [s.cwd.as_ref(), folder_path]
            .into_iter()
            .flatten()
            .find_map(|p| split_worktree(p).1)
            .map(str::to_string);

        if let Some(path) = deciding_path(s) {
            s.project_key = project_for(&current(&path), &roots);
        } else {
            let (repo, worktree) = match s.project_dir.split_once(WORKTREES_ENCODED) {
                Some((repo, name)) => (repo, Some(name.to_string())),
                None => (s.project_dir.as_str(), None),
            };
            s.project_key = repos
                .get(repo)
                .cloned()
                .flatten()
                .unwrap_or_else(|| repo.to_string());
            s.worktree = worktree;
        }

        // A key is a path, or a bare session folder name when no path is known.
        let separator = if s.project_key.starts_with('/') { '/' } else { '-' };
        s.project_label = match s.project_key.rsplit(separator).next() {
            Some(name) if !name.is_empty() => name.to_string(),
            _ => "/".to_string(),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan_sessions;
    use tempfile::TempDir;

    const HOME: &str = "/Users/me";

    fn aliases(pairs: &[(&str, &str)]) -> Aliases {
        pairs
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect()
    }

    /// Write one fake session per `(folder, cwd)` and scan them for real.
    /// Returned in input order.
    fn scan(input: &[(&str, Option<&str>)], aliases: &Aliases) -> Vec<Session> {
        let projects = TempDir::new().unwrap();
        for (i, (folder, cwd)) in input.iter().enumerate() {
            let dir = projects.path().join(folder);
            fs::create_dir_all(&dir).unwrap();
            let line = match cwd {
                Some(c) => serde_json::json!({
                    "type": "user", "cwd": c, "message": { "content": "hi" }
                }),
                None => serde_json::json!({ "type": "ai-title", "aiTitle": "x" }),
            };
            fs::write(dir.join(format!("{i:03}.jsonl")), line.to_string()).unwrap();
        }
        let mut sessions = scan_sessions(projects.path()).unwrap();
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        assign_projects(&mut sessions, aliases, HOME);
        sessions
    }

    /// Scan sessions stored in the folder Claude Code would use for their cwd.
    fn scan_cwds(cwds: &[&str], aliases: &Aliases) -> Vec<Session> {
        let folders: Vec<String> = cwds.iter().map(|c| encode(c)).collect();
        let input: Vec<_> = folders
            .iter()
            .zip(cwds)
            .map(|(f, c)| (f.as_str(), Some(*c)))
            .collect();
        scan(&input, aliases)
    }

    fn keys(sessions: &[Session]) -> Vec<&str> {
        sessions.iter().map(|s| s.project_key.as_str()).collect()
    }

    #[test]
    fn worktree_and_folders_inside_it_belong_to_the_repo() {
        let s = scan_cwds(
            &[
                "/Users/me/code/shop",
                "/Users/me/code/shop/.claude/worktrees/shop-01-builder",
                "/Users/me/code/shop/.claude/worktrees/shop-01-qa/src/pages",
            ],
            &Aliases::new(),
        );
        assert_eq!(keys(&s), ["/Users/me/code/shop"; 3]);
        assert!(s.iter().all(|s| s.project_label == "shop"));
        assert_eq!(s[0].worktree, None);
        assert_eq!(s[1].worktree.as_deref(), Some("shop-01-builder"));
        assert_eq!(s[2].worktree.as_deref(), Some("shop-01-qa"));
        // Open Finder / VS Code still use the session's own folder.
        assert_eq!(
            s[2].cwd.as_deref(),
            Some("/Users/me/code/shop/.claude/worktrees/shop-01-qa/src/pages")
        );
    }

    #[test]
    fn similar_folder_names_are_not_worktrees() {
        assert_eq!(
            split_worktree("/a/shop/.claude/worktrees-old/x"),
            ("/a/shop/.claude/worktrees-old/x", None)
        );
        assert_eq!(split_worktree("/a/shop/.claude/worktrees"), ("/a/shop", None));
    }

    #[test]
    fn app_repo_takes_its_parents_name_and_joins_the_parent() {
        let s = scan_cwds(
            &[
                "/Users/me/Projects/Shop",
                "/Users/me/Projects/Shop/app",
                "/Users/me/Projects/Shop/app/.claude/worktrees/shop-02-qa",
            ],
            &Aliases::new(),
        );
        assert_eq!(keys(&s), ["/Users/me/Projects/Shop"; 3]);
        assert!(s.iter().all(|s| s.project_label == "Shop"));
    }

    #[test]
    fn only_a_folder_named_exactly_app_folds_and_never_into_home() {
        let s = scan_cwds(
            &["/Users/me/my-app", "/Users/me/app", "/Users/me", "/app"],
            &Aliases::new(),
        );
        assert_eq!(
            keys(&s),
            ["/Users/me/my-app", "/Users/me/app", "/Users/me", "/app"]
        );
    }

    #[test]
    fn different_projects_with_the_same_folder_name_stay_separate() {
        let s = scan_cwds(
            &["/Users/me/work/site", "/Users/me/play/site", "/Users/me/play/site/app"],
            &Aliases::new(),
        );
        assert_eq!(
            keys(&s),
            ["/Users/me/work/site", "/Users/me/play/site", "/Users/me/play/site"]
        );
        assert!(s.iter().all(|s| s.project_label == "site"));
    }

    #[test]
    fn paths_that_share_a_session_folder_stay_separate() {
        // Both encode to -Users-me-a-b.
        let s = scan_cwds(&["/Users/me/a/b", "/Users/me/a-b"], &Aliases::new());
        assert_eq!(s[0].project_dir, s[1].project_dir);
        assert_eq!(keys(&s), ["/Users/me/a/b", "/Users/me/a-b"]);
    }

    #[test]
    fn alias_merges_a_renamed_project_and_a_moved_parent() {
        let a = aliases(&[
            ("/Users/me/old/shop-site", "/Users/me/Projects/Shop"),
            ("/Users/me/Documents/Work", "/Users/me/Work"),
        ]);
        let s = scan_cwds(
            &[
                "/Users/me/Projects/Shop/app",
                "/Users/me/old/shop-site",
                "/Users/me/old/shop-site/.claude/worktrees/fix",
                "/Users/me/old/shop-site-2",
                "/Users/me/Documents/Work/Blog/app",
            ],
            &a,
        );
        assert_eq!(
            keys(&s),
            [
                "/Users/me/Projects/Shop",
                "/Users/me/Projects/Shop",
                "/Users/me/Projects/Shop",
                "/Users/me/old/shop-site-2", // only whole folder names match
                "/Users/me/Work/Blog",
            ]
        );
        assert_eq!(s[2].worktree.as_deref(), Some("fix"));
    }

    #[test]
    fn longest_alias_wins_and_is_applied_once() {
        let a = aliases(&[
            ("/old", "/new"),
            ("/old/shop", "/Projects/Shop"),
            ("/new", "/newest"),
        ]);
        assert_eq!(apply_aliases("/old/shop", &a), "/Projects/Shop");
        assert_eq!(apply_aliases("/old/blog", &a), "/new/blog");
    }

    #[test]
    fn a_session_folder_is_never_split_by_a_missing_or_different_cwd() {
        let s = scan(
            &[
                ("-Users-me-shop", Some("/Users/me/another")),
                ("-Users-me-shop", Some("/Users/me/shop")),
                ("-Users-me-shop", None),
            ],
            &Aliases::new(),
        );
        assert_eq!(keys(&s), ["/Users/me/shop"; 3]);
    }

    #[test]
    fn a_worktree_folder_without_any_cwd_finds_its_repo() {
        let s = scan(
            &[
                ("-Users-me-Shop-app", Some("/Users/me/Shop/app")),
                ("-Users-me-Shop-app--claude-worktrees-shop-qa", None),
                ("-Users-me-gone--claude-worktrees-fix", None),
                (
                    "-Users-me-Shop--claude-worktrees-a-b",
                    Some("/Users/me/Shop/.claude/worktrees/a.b"),
                ),
                ("-Users-me-Shop--claude-worktrees-a-b", None),
            ],
            &Aliases::new(),
        );
        assert_eq!(
            keys(&s),
            [
                "/Users/me/Shop",
                "/Users/me/Shop",
                "-Users-me-gone",
                "/Users/me/Shop",
                "/Users/me/Shop",
            ]
        );
        assert_eq!(s[4].worktree.as_deref(), Some("a.b"));
        assert_eq!(s[1].worktree.as_deref(), Some("shop-qa"));
        assert_eq!(s[2].project_label, "gone");
    }

    #[test]
    fn folders_inside_a_project_belong_to_it() {
        let shop = scan_cwds(
            &[
                "/Users/me/Projects/Shop",
                "/Users/me/Projects/Shop/app",
                "/Users/me/Projects/Shop/app/src-tauri",
                "/Users/me/Projects/Shop/app/src/components",
                "/Users/me/Projects/Shop/reports",
                "/Users/me/Projects/Shop-2",
            ],
            &Aliases::new(),
        );
        assert_eq!(keys(&shop[..5]), ["/Users/me/Projects/Shop"; 5]);
        assert_eq!(shop[5].project_key, "/Users/me/Projects/Shop-2");

        // A session inside `app` is enough; none has to run in `app` itself.
        let inside = scan_cwds(
            &["/Users/me/Shop/app/src-tauri", "/Users/me/Shop/reports"],
            &Aliases::new(),
        );
        assert_eq!(keys(&inside), ["/Users/me/Shop"; 2]);

        let repo = scan_cwds(
            &[
                "/Users/me/code/blog/.claude/worktrees/fix/src",
                "/Users/me/code/blog/docs",
            ],
            &Aliases::new(),
        );
        assert_eq!(keys(&repo), ["/Users/me/code/blog"; 2]);
    }

    #[test]
    fn a_nested_project_wins_over_the_one_around_it() {
        let s = scan_cwds(
            &[
                "/Users/me/Work/.claude/worktrees/tidy",
                "/Users/me/Work/notes",
                "/Users/me/Work/Shop/app",
                "/Users/me/Work/Shop/reports",
            ],
            &Aliases::new(),
        );
        assert_eq!(
            keys(&s),
            [
                "/Users/me/Work",
                "/Users/me/Work",
                "/Users/me/Work/Shop",
                "/Users/me/Work/Shop",
            ]
        );
    }

    #[test]
    fn a_plain_session_folder_does_not_swallow_the_folders_inside_it() {
        let cwds = ["/Users/me/code", "/Users/me/code/shop", "/Users/me/code/shop/src"];
        assert_eq!(keys(&scan_cwds(&cwds, &Aliases::new())), cwds);
    }

    #[test]
    fn home_and_the_folders_above_it_are_never_a_project_root() {
        let s = scan_cwds(
            &[
                "/Users/me/.claude/worktrees/x",
                "/Users/.claude/worktrees/x",
                "/.claude/worktrees/x",
                "/Users/me/app",
                "/Users/app",
                "/app",
                "/Users/me/notes",
                "/Users/other",
                "/srv/site",
            ],
            &Aliases::new(),
        );
        assert_eq!(
            keys(&s),
            [
                "/Users/me",
                "/Users",
                "",
                "/Users/me/app",
                "/Users/app",
                "/app",
                "/Users/me/notes",
                "/Users/other",
                "/srv/site",
            ]
        );
    }

    #[test]
    fn an_existing_app_folder_folds_only_if_it_is_a_repo() {
        let disk = TempDir::new().unwrap();
        let path = |p: &str| format!("{}/{p}", disk.path().display());
        fs::create_dir_all(path("site/src/app/pages")).unwrap();
        fs::create_dir_all(path("Shop/app/.git")).unwrap();
        fs::create_dir_all(path("Shop/app/src/app")).unwrap();
        // `.git` is a file in a submodule or linked worktree.
        fs::create_dir_all(path("Blog/app")).unwrap();
        fs::write(path("Blog/app/.git"), "gitdir: elsewhere").unwrap();

        let cwds = [
            "site/src/app",
            "site/src/app/pages",
            "site/src",
            "Shop/app",
            "Shop/app/src/app",
            "Blog/app",
            "Gone/app",
        ]
        .map(path);
        let s = scan_cwds(&cwds.each_ref().map(String::as_str), &Aliases::new());
        let expected = [
            "site/src/app",
            "site/src/app/pages",
            "site/src",
            "Shop",
            "Shop",
            "Blog",
            "Gone",
        ]
        .map(path);
        assert_eq!(keys(&s), expected);
    }

    #[test]
    fn a_deleted_app_folder_inside_an_app_repo_does_not_split_it() {
        let s = scan_cwds(
            &[
                "/Users/me/Shop/app",
                "/Users/me/Shop/app/app/pages",
                "/Users/me/Shop/app/src/app",
                "/Users/me/Shop/app/src",
            ],
            &Aliases::new(),
        );
        assert_eq!(keys(&s), ["/Users/me/Shop"; 4]);
    }

    #[test]
    fn an_app_repo_inside_an_app_repo_is_its_own_project() {
        let disk = TempDir::new().unwrap();
        let path = |p: &str| format!("{}/{p}", disk.path().display());
        fs::create_dir_all(path("Shop/app/.git")).unwrap();
        fs::create_dir_all(path("Shop/app/app/.git")).unwrap();
        fs::create_dir_all(path("Shop/app/tools/app/.git")).unwrap();

        let cwds = ["Shop/app", "Shop/app/app", "Shop/app/tools/app"].map(path);
        let s = scan_cwds(&cwds.each_ref().map(String::as_str), &Aliases::new());
        // `Shop/app` stays part of Shop, so a repo directly in it does too.
        assert_eq!(keys(&s), ["Shop", "Shop", "Shop/app/tools"].map(path));
    }

    #[test]
    fn an_encoded_name_shared_by_two_repos_is_not_guessed() {
        // Both repos encode to -Users-me-a-b. Repeated because the order of a
        // HashMap differs between runs.
        for _ in 0..50 {
            let s = scan(
                &[
                    ("-Users-me-a-b", Some("/Users/me/a-b")),
                    (
                        "-Users-me-a-b--claude-worktrees-x",
                        Some("/Users/me/a/b/.claude/worktrees/x"),
                    ),
                    ("-Users-me-a-b--claude-worktrees-y", None),
                ],
                &Aliases::new(),
            );
            assert_eq!(keys(&s), ["/Users/me/a-b", "/Users/me/a/b", "-Users-me-a-b"]);
        }

        // Two sessions sharing one folder are both candidates.
        let s = scan(
            &[
                ("-Users-me-a-b", Some("/Users/me/a-b")),
                ("-Users-me-a-b", Some("/Users/me/a/b")),
                ("-Users-me-a-b--claude-worktrees-y", None),
            ],
            &Aliases::new(),
        );
        assert_eq!(s[2].project_key, "-Users-me-a-b");
    }

    #[test]
    fn an_encoded_name_is_used_when_every_candidate_is_the_same_project() {
        let s = scan(
            &[
                ("-Users-me-a-b", Some("/Users/me/a-b")),
                ("-Users-me-a-b", Some("/Users/me/a/b")),
                ("-Users-me-a-b--claude-worktrees-y", None),
            ],
            &aliases(&[("/Users/me/a/b", "/Users/me/a-b")]),
        );
        assert_eq!(keys(&s), ["/Users/me/a-b"; 3]);
    }

    #[test]
    fn alias_file_missing_is_no_aliases() {
        let dir = TempDir::new().unwrap();
        let loaded = load_aliases(&dir.path().join("project_aliases.json"), HOME);
        assert_eq!(loaded, Ok(Aliases::new()));
    }

    #[test]
    fn alias_file_expands_home_and_drops_trailing_slashes() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("project_aliases.json");
        fs::write(&path, r#"{ "~/old/shop/": "/Users/me/Shop" }"#).unwrap();
        assert_eq!(
            load_aliases(&path, HOME),
            Ok(aliases(&[("/Users/me/old/shop", "/Users/me/Shop")]))
        );
    }

    #[test]
    fn broken_alias_file_is_reported() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("project_aliases.json");
        for bad in [
            "",
            "{ not json",
            r#"["/a", "/b"]"#,
            r#"{ "/a": 1 }"#,
            r#"{ "shop": "/b" }"#,
            r#"{ "/a": "" }"#,
            r#"{ "/": "/b" }"#,
        ] {
            fs::write(&path, bad).unwrap();
            let err = load_aliases(&path, HOME).expect_err(bad);
            assert!(err.contains("project_aliases.json"), "{bad}: {err}");
        }
    }
}
