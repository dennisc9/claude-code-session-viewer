//! Stops `cargo test` before any test when HOME is the user's real home folder.
//! Compiled only into the test binary, so the app and `tauri dev` / `tauri build` never have it.
//! The Vitest twin is scripts/home-guard.js. Keep the variables and the message the same.

use std::ffi::{CStr, OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const OVERRIDE: &str = "SESSION_VIEWER_TEST_REAL_HOME";
/// An extra folder to protect, so the guard can be tested without the real home.
/// It can only add a refusal.
const ALSO_PROTECT: &str = "SESSION_VIEWER_TEST_PROTECTED_HOME";

const REFUSED: &str = "\
Tests refused: HOME is your real home folder, so a test could change your Claude sessions.
Run them with a scratch home instead: npm run test:safe
To use your real home anyway, set SESSION_VIEWER_TEST_REAL_HOME=1.";

/// macOS runs the functions listed in this section before `main`, so before the test harness.
#[used]
#[link_section = "__DATA,__mod_init_func"]
static BEFORE_MAIN: extern "C" fn() = stop_in_real_home;

extern "C" fn stop_in_real_home() {
    if is_refused_here(|name| std::env::var_os(name)) {
        eprintln!("{REFUSED}");
        std::process::exit(1);
    }
}

fn is_refused_here(var: impl Fn(&str) -> Option<OsString>) -> bool {
    is_refused(var, system_home().as_deref())
}

/// The home folder in the system's user record, which ignores HOME.
fn system_home() -> Option<PathBuf> {
    // SAFETY: called before `main`, on the only thread. The record is copied before returning.
    unsafe {
        let user = libc::getpwuid(libc::getuid());
        if user.is_null() || (*user).pw_dir.is_null() {
            return None;
        }
        let dir = CStr::from_ptr((*user).pw_dir);
        Some(PathBuf::from(OsStr::from_bytes(dir.to_bytes())))
    }
}

fn is_refused(var: impl Fn(&str) -> Option<OsString>, system_home: Option<&Path>) -> bool {
    if var(OVERRIDE).is_some_and(|value| value == "1") {
        return false;
    }
    // Without a user record there is no telling which home is real.
    let Some(system_home) = system_home else {
        return true;
    };
    // With HOME unset or empty, programs fall back to the system's home folder.
    let home = var("HOME")
        .filter(|home| !home.is_empty())
        .map_or_else(|| system_home.to_path_buf(), PathBuf::from);
    is_same_folder(&home, system_home)
        || var(ALSO_PROTECT).is_some_and(|extra| is_same_folder(&home, Path::new(&extra)))
}

/// Same folder, also through a symlink, different letter case or a trailing slash.
fn is_same_folder(a: &Path, b: &Path) -> bool {
    match (a.metadata(), b.metadata()) {
        (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::TempDir;

    fn refused(vars: &[(&str, &Path)], system_home: Option<&Path>) -> bool {
        let var = |name: &str| {
            let (_, value) = vars.iter().find(|(key, _)| *key == name)?;
            Some(value.as_os_str().to_owned())
        };
        is_refused(var, system_home)
    }

    #[test]
    fn refuses_the_real_home_and_allows_a_scratch_one() {
        let (real, scratch) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        assert!(refused(&[("HOME", real.path())], Some(real.path())));
        assert!(!refused(&[("HOME", scratch.path())], Some(real.path())));
    }

    #[test]
    fn refuses_the_real_home_through_a_symlink() {
        let (real, scratch) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        let link = scratch.path().join("link");
        std::os::unix::fs::symlink(real.path(), &link).unwrap();
        assert!(refused(&[("HOME", &link)], Some(real.path())));
    }

    #[test]
    fn refuses_when_home_is_unset_or_empty() {
        let real = TempDir::new().unwrap();
        assert!(refused(&[], Some(real.path())));
        assert!(refused(&[("HOME", Path::new(""))], Some(real.path())));
    }

    #[test]
    fn refuses_when_the_real_home_is_unknown() {
        let scratch = TempDir::new().unwrap();
        assert!(refused(&[("HOME", scratch.path())], None));
    }

    #[test]
    fn allows_the_real_home_only_when_the_override_is_1() {
        let real = TempDir::new().unwrap();
        let with = |value: &str| {
            let vars = [("HOME", real.path()), (OVERRIDE, Path::new(value))];
            refused(&vars, Some(real.path()))
        };
        assert!(!with("1"));
        assert!(with("0"));
    }

    #[test]
    fn an_extra_protected_folder_does_not_unprotect_the_real_home() {
        let (real, extra) = (TempDir::new().unwrap(), TempDir::new().unwrap());
        for home in [real.path(), extra.path()] {
            let vars = [("HOME", home), (ALSO_PROTECT, extra.path())];
            assert!(refused(&vars, Some(real.path())));
        }
    }

    #[test]
    fn protects_the_home_folder_in_the_user_record() {
        let scratch = TempDir::new().unwrap();
        // The shell looks the user up by name, so neither side of this check depends on HOME.
        let output = Command::new("/bin/sh")
            .args(["-c", r#"eval "echo ~$(id -un)""#])
            .env("HOME", scratch.path())
            .output()
            .unwrap();
        let real_home = String::from_utf8(output.stdout).unwrap();
        // Only a value passed to the check. Nothing runs in that folder.
        let refused_in = |home: &Path| {
            is_refused_here(|name| (name == "HOME").then(|| home.as_os_str().to_owned()))
        };
        assert!(refused_in(Path::new(real_home.trim_end())));
        assert!(!refused_in(scratch.path()));
    }

    /// Starts this test binary again in a protected home. `--list` runs no test even if the guard fails.
    fn list_tests(override_value: &str) -> (bool, String, String) {
        let home = TempDir::new().unwrap();
        let output = Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .env("HOME", home.path())
            .env(ALSO_PROTECT, home.path())
            .env(OVERRIDE, override_value)
            .output()
            .unwrap();
        (
            output.status.success(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    }

    #[test]
    fn the_test_binary_stops_before_the_harness_starts() {
        let (success, stdout, stderr) = list_tests("");
        assert!(!success);
        assert_eq!(stdout, "");
        assert!(stderr.contains(REFUSED));
    }

    #[test]
    fn the_test_binary_starts_with_the_override() {
        let (success, stdout, _) = list_tests("1");
        assert!(success);
        assert!(stdout.contains("the_test_binary_starts_with_the_override: test"));
    }
}
