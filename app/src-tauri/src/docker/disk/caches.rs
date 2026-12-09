//! "Clear caches" for a running project (triple-c#89, gap 2).
//!
//! A home volume is persistent, so every package cache a tool keeps under
//! `$HOME` grows without limit; one project in #89 held 258 GB of
//! `~/.cache/go-build`. This runs the tools' own cleanups, as `claude`, inside
//! the running container, and reports what each freed.
//!
//! Each entry is a cache — never user data — but "refills itself" has limits,
//! and the UI says what they are:
//!
//! * Refilling costs a download or a rebuild, and Cargo's registry sources are
//!   re-fetched only with network access.
//! * **Not `~/.npm/_npx`.** It looks like a cache, but `claude mcp add … npx
//!   @playwright/mcp` installs *into* it (see `browser_view/detect.rs`).
//! * **Not `~/.cargo/bin` or `~/.rustup`.** The image installs cargo and rustup
//!   into the home volume; only cargo's registry download cache and its
//!   extracted sources go, both of which cargo re-fetches.
//! * **Playwright keeps only the newest revision of each browser.** Older
//!   revisions are what accumulate as Playwright updates. But a project pinned
//!   to an older Playwright *uses* an older revision, and after this its launch
//!   fails until `npx playwright install` downloads it again. Working out which
//!   revisions installed copies still reference was judged unreliable — they
//!   live in `/workspace`, `~/.npm/_npx`, the global prefix and any project's
//!   `node_modules`, at versions whose browser tables differ — so the UI and
//!   docs say so instead. Grouped per browser, because
//!   `chromium_headless_shell-1155` sorts after `chromium-1155` and a single
//!   "newest chromium*" would keep the wrong one.
//! * **Runs from `$HOME` with `GOTOOLCHAIN=local`.** Started in `/workspace`, a
//!   project's `go.mod` with a newer `go`/`toolchain` line would make
//!   `go clean` download a whole Go release before cleaning anything.
//!
//! A tool that is absent is not an error: its cache directory is removed
//! directly when present (each is a plain cache), and skipped when not.

use serde::{Deserialize, Serialize};

/// How long the exec may run. The cleanups themselves are quick; sizing a
/// huge cache before and after is what takes time, and the 258 GB case is the
/// one this exists for.
pub const CACHE_CLEAR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);

const ROW: &str = "TCCLEAN";
const DONE: &str = "TCCLEAN-DONE";

/// The script, run with `sh` as `claude`. Prints one `TCCLEAN` row per cache
/// (`name`, KiB before, KiB after, `cleared|absent|failed`) and `TCCLEAN-DONE`
/// last, so a run killed part way is told apart from one that freed nothing.
pub const CACHE_CLEAR_SCRIPT: &str = r#"set -u
H="${HOME:-/home/claude}"
# Out of any project's go.mod, and no toolchain downloads either way.
cd "$H" 2>/dev/null || cd /
export GOTOOLCHAIN=local
kb() {
  t=0
  for p in "$@"; do
    [ -e "$p" ] || continue
    s=$(du -sk -- "$p" 2>/dev/null | tail -n 1 | cut -f1)
    case "$s" in ''|*[!0-9]*) s=0 ;; esac
    t=$((t + s))
  done
  echo "$t"
}
rm_paths() { rm -rf -- "$@"; }
# clean NAME COMMAND PATH...: size PATHs, run COMMAND PATH..., size again.
clean() {
  name=$1; cmd=$2; shift 2
  any=0
  for p in "$@"; do [ -e "$p" ] && any=1; done
  if [ "$any" = 0 ]; then printf 'TCCLEAN\t%s\t0\t0\tabsent\n' "$name"; return; fi
  before=$(kb "$@")
  if "$cmd" "$@" >/dev/null 2>&1; then st=cleared; else st=failed; fi
  after=$(kb "$@")
  printf 'TCCLEAN\t%s\t%s\t%s\t%s\n' "$name" "$before" "$after" "$st"
}

# Go build cache: `go clean -cache` when Go is installed, else the default dir.
GOC="$H/.cache/go-build"
if command -v go >/dev/null 2>&1; then
  g=$(go env GOCACHE 2>/dev/null) && [ -n "$g" ] && [ "$g" != off ] && GOC="$g"
fi
go_clean() { if command -v go >/dev/null 2>&1; then go clean -cache; else rm_paths "$@"; fi; }
clean go go_clean "$GOC"

# npm's download cache only — never ~/.npm/_npx (installed MCP servers).
npm_clean() { if command -v npm >/dev/null 2>&1; then npm cache clean --force; else rm_paths "$@"; fi; }
clean npm npm_clean "$H/.npm/_cacache"

clean pip rm_paths "$H/.cache/pip"

uv_clean() { if command -v uv >/dev/null 2>&1; then uv cache clean; else rm_paths "$@"; fi; }
clean uv uv_clean "$H/.cache/uv"

clean yarn rm_paths "$H/.cache/yarn"

# Playwright: every revision but the newest of each browser.
PW="$H/.cache/ms-playwright"
old=$(ls -1 "$PW" 2>/dev/null | grep -E '^[A-Za-z0-9_]+-[0-9]+$' \
  | sed -E 's/^(.*)-([0-9]+)$/\1 \2 &/' | sort -k1,1 -k2,2nr | awk 'seen[$1]++ { print $3 }')
set --
for d in $old; do set -- "$@" "$PW/$d"; done
if [ "$#" -gt 0 ]; then clean playwright rm_paths "$@"; else printf 'TCCLEAN\tplaywright\t0\t0\tabsent\n'; fi

# Cargo's registry downloads and extracted sources — never ~/.cargo/bin.
clean cargo rm_paths "$H/.cargo/registry/cache" "$H/.cargo/registry/src"

echo TCCLEAN-DONE
"#;

/// One cache's outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheClearItem {
    pub name: String,
    /// `cleared`, `absent` (nothing there) or `failed`.
    pub status: String,
    pub freed_bytes: u64,
}

/// What "Clear caches" did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CacheClearReport {
    pub items: Vec<CacheClearItem>,
    pub freed_bytes: u64,
}

/// Read the script's rows back. `None` when the completion marker is missing.
pub fn parse_report(output: &str) -> Option<CacheClearReport> {
    if !output.lines().any(|l| l.trim() == DONE) {
        return None;
    }
    let items: Vec<CacheClearItem> = output
        .lines()
        .filter_map(|line| {
            let mut f = line.trim_end_matches('\r').split('\t');
            if f.next()? != ROW {
                return None;
            }
            let name = f.next()?.to_string();
            let before: u64 = f.next()?.parse().ok()?;
            let after: u64 = f.next()?.parse().ok()?;
            let status = f.next()?.to_string();
            Some(CacheClearItem {
                name,
                status,
                freed_bytes: before.saturating_sub(after) * 1024,
            })
        })
        .collect();
    let freed_bytes = items.iter().map(|i| i.freed_bytes).sum();
    Some(CacheClearReport { items, freed_bytes })
}

/// Projects with a clear in progress in this process.
static CLEARING: std::sync::OnceLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::OnceLock::new();

fn clearing() -> &'static std::sync::Mutex<std::collections::HashSet<String>> {
    CLEARING.get_or_init(Default::default)
}

/// Releases a [`claim`] on drop.
#[must_use = "the claim is released as soon as this guard is dropped"]
pub struct ClearGuard(String);

impl Drop for ClearGuard {
    fn drop(&mut self) {
        clearing().lock().unwrap_or_else(|e| e.into_inner()).remove(&self.0);
    }
}

/// One clear per project at a time. Deliberately not `project_lock`: that
/// claim is exclusive across every operation, and Stop must not wait for a
/// cache clear.
pub fn claim(project_id: &str) -> Result<ClearGuard, String> {
    let mut set = clearing().lock().unwrap_or_else(|e| e.into_inner());
    if !set.insert(project_id.to_string()) {
        return Err("This project's caches are already being cleared.".to_string());
    }
    Ok(ClearGuard(project_id.to_string()))
}

/// Run the cleanup in a project's running container.
pub async fn clear_caches(target: &crate::host::ContainerTarget) -> Result<CacheClearReport, String> {
    if !target.is_running().await.unwrap_or(false) {
        return Err("The container is not running. Start the project to clear its caches.".to_string());
    }
    let cmd = vec!["sh".to_string(), "-c".to_string(), CACHE_CLEAR_SCRIPT.to_string()];
    let env = vec!["HOME=/home/claude".to_string()];
    let run = target.exec_oneshot_streams_as("claude", cmd, env);
    let (stdout, stderr, _code) = tokio::time::timeout(CACHE_CLEAR_TIMEOUT, run)
        .await
        .map_err(|_| {
            "Clearing caches is still running after 30 minutes; it carries on in the container. \
             Measure again later to see the result."
                .to_string()
        })??;
    parse_report(&stdout).ok_or_else(|| {
        // Most often the container was stopped, removed or recreated mid-run,
        // which ends the exec with it.
        format!(
            "Clearing caches did not finish (was the container stopped?): {}",
            stderr.lines().last().unwrap_or("no output").trim()
        )
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tctest-caches-{}-{}", tag, uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    /// A `PATH` holding only the utilities the script uses, plus `extra`
    /// scripts — so "the tool is absent" is true whatever this machine has.
    fn bin_dir(root: &Path, extra: &[(&str, &str)]) -> PathBuf {
        let bin = root.join("bin");
        fs::create_dir_all(&bin).unwrap();
        for tool in ["du", "rm", "ls", "grep", "sed", "sort", "awk", "cut", "tail", "cat", "mkdir"] {
            let found = ["/usr/bin", "/bin"]
                .iter()
                .map(|d| Path::new(d).join(tool))
                .find(|p| p.exists())
                .unwrap_or_else(|| panic!("{} not found", tool));
            std::os::unix::fs::symlink(found, bin.join(tool)).unwrap();
        }
        for (name, body) in extra {
            let p = bin.join(name);
            fs::write(&p, body).unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        bin
    }

    fn run(home: &Path, bin: &Path) -> String {
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(CACHE_CLEAR_SCRIPT)
            // Started somewhere else, as the exec would be in /workspace.
            .current_dir(std::env::temp_dir())
            .env_clear()
            .env("HOME", home)
            .env("PATH", bin)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    #[test]
    fn only_one_clear_per_project_at_a_time() {
        let a = claim("tctest-claim-a").unwrap();
        assert!(claim("tctest-claim-a").is_err());
        let _b = claim("tctest-claim-b").unwrap();
        drop(a);
        assert!(claim("tctest-claim-a").is_ok());
    }

    #[test]
    fn the_script_parses() {
        let status = Command::new("/bin/sh").arg("-n").arg("-c").arg(CACHE_CLEAR_SCRIPT).status().unwrap();
        assert!(status.success());
    }

    #[test]
    fn with_no_tools_installed_caches_are_removed_and_everything_else_kept() {
        let root = temp_dir("notools");
        let home = root.join("home");
        write(&home.join(".cache/go-build/aa/obj"), 50_000);
        write(&home.join(".npm/_cacache/content/x"), 40_000);
        write(&home.join(".npm/_npx/abc/node_modules/@playwright/mcp/index.js"), 10);
        write(&home.join(".cache/pip/http/x"), 30_000);
        write(&home.join(".cargo/registry/cache/index/a.crate"), 20_000);
        write(&home.join(".cargo/registry/src/index/a/lib.rs"), 20_000);
        write(&home.join(".cargo/bin/cargo"), 10);
        write(&home.join(".cache/ms-playwright/chromium-999/chrome"), 10_000);
        write(&home.join(".cache/ms-playwright/chromium-1140/chrome"), 10_000);
        write(&home.join(".cache/ms-playwright/chromium-1155/chrome"), 10);
        write(&home.join(".cache/ms-playwright/chromium_headless_shell-1140/x"), 10_000);
        write(&home.join(".cache/ms-playwright/chromium_headless_shell-1155/x"), 10);
        write(&home.join(".cache/ms-playwright/ffmpeg-1010/ffmpeg"), 10);
        write(&home.join("project/notes.txt"), 10);
        let bin = bin_dir(&root, &[]);

        let report = parse_report(&run(&home, &bin)).expect("script finished");

        for gone in [".cache/go-build", ".npm/_cacache", ".cache/pip", ".cargo/registry/cache", ".cargo/registry/src"] {
            assert!(!home.join(gone).exists(), "{} should be gone", gone);
        }
        for kept in [
            ".npm/_npx/abc/node_modules/@playwright/mcp/index.js",
            ".cargo/bin/cargo",
            ".cache/ms-playwright/chromium-1155",
            ".cache/ms-playwright/chromium_headless_shell-1155",
            ".cache/ms-playwright/ffmpeg-1010",
            "project/notes.txt",
        ] {
            assert!(home.join(kept).exists(), "{} should be kept", kept);
        }
        // Numeric, not lexical: 999 is older than 1140.
        for gone in ["chromium-999", "chromium-1140", "chromium_headless_shell-1140"] {
            assert!(!home.join(".cache/ms-playwright").join(gone).exists(), "{} should be gone", gone);
        }

        let by_name = |n: &str| report.items.iter().find(|i| i.name == n).unwrap().clone();
        assert_eq!(by_name("go").status, "cleared");
        assert!(by_name("go").freed_bytes >= 50_000, "{:?}", by_name("go"));
        assert_eq!(by_name("uv").status, "absent");
        assert_eq!(by_name("yarn").status, "absent");
        assert_eq!(by_name("playwright").status, "cleared");
        assert!(report.freed_bytes >= 170_000, "{:?}", report);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_installed_tool_does_its_own_cleanup() {
        let root = temp_dir("tools");
        let home = root.join("home");
        let gocache = root.join("elsewhere/gocache");
        write(&gocache.join("aa/obj"), 30_000);
        write(&home.join(".npm/_cacache/content/x"), 30_000);
        let log = root.join("calls");
        let go = format!(
            "#!/bin/sh\necho \"go $* in $(pwd) toolchain=$GOTOOLCHAIN\" >> {log}\nif [ \"$1\" = env ]; then echo {gc}; exit 0; fi\nrm -rf {gc}\n",
            log = log.display(),
            gc = gocache.display()
        );
        // An npm whose cleanup fails is reported, not fatal.
        let npm = format!("#!/bin/sh\necho \"npm $*\" >> {}\nexit 1\n", log.display());
        let bin = bin_dir(&root, &[("go", &go), ("npm", &npm)]);

        let report = parse_report(&run(&home, &bin)).expect("script finished");
        let calls = fs::read_to_string(&log).unwrap();
        assert!(calls.contains("go clean -cache"), "{}", calls);
        // From $HOME, never a project's go.mod, and never fetching a toolchain.
        assert!(
            calls.contains(&format!("go clean -cache in {} toolchain=local", home.display())),
            "{}",
            calls
        );
        assert!(calls.contains("npm cache clean --force"), "{}", calls);
        assert!(!gocache.exists());
        let go_item = report.items.iter().find(|i| i.name == "go").unwrap();
        assert_eq!(go_item.status, "cleared");
        assert!(go_item.freed_bytes >= 30_000);
        let npm_item = report.items.iter().find(|i| i.name == "npm").unwrap();
        assert_eq!(npm_item.status, "failed");
        assert_eq!(npm_item.freed_bytes, 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_empty_home_reports_every_cache_absent() {
        let root = temp_dir("empty");
        let home = root.join("home");
        fs::create_dir_all(&home).unwrap();
        let bin = bin_dir(&root, &[]);
        let report = parse_report(&run(&home, &bin)).unwrap();
        assert_eq!(report.items.len(), 7);
        assert!(report.items.iter().all(|i| i.status == "absent"), "{:?}", report);
        assert_eq!(report.freed_bytes, 0);
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_run_without_the_done_marker_is_not_a_report() {
        assert_eq!(parse_report("TCCLEAN\tgo\t10\t0\tcleared\n"), None);
        let r = parse_report("noise\nTCCLEAN\tgo\t10\t4\tcleared\r\nTCCLEAN\tbad\tx\t0\tcleared\nTCCLEAN-DONE\n").unwrap();
        assert_eq!(r.items.len(), 1);
        assert_eq!(r.freed_bytes, 6 * 1024);
    }
}
