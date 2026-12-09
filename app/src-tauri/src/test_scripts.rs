//! Fake executables for tests.

use std::path::Path;

/// Write `contents` to `path` as an executable (mode 755), ready to exec at
/// once from a test.
///
/// Not `fs::write` + `set_permissions`: while this process has the file open
/// for writing, another test thread's fork copies that fd into its child,
/// where it stays until the child execs. Exec'ing the script in that window
/// fails with ETXTBSY ("Text file busy"), which a runner reports as exit 127.
/// So `sh` writes the file instead: the only write fd is in its `cat`, gone
/// by the time this returns, and no thread here ever holds one.
pub(crate) fn write_executable(path: &Path, contents: &str) {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut sh = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    sh.stdin.take().unwrap().write_all(contents.as_bytes()).unwrap();
    let status = sh.wait().unwrap();
    assert!(status.success(), "could not write {}: {status}", path.display());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    /// Other test threads fork all the time. A script must still exec the
    /// moment it is written: no "Text file busy".
    #[test]
    fn a_fresh_script_runs_while_other_threads_fork() {
        let stop = Arc::new(AtomicBool::new(false));
        let forkers: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        let _ = Command::new("/bin/sh")
                            .args(["-c", ":"])
                            .stdout(Stdio::null())
                            .status();
                    }
                })
            })
            .collect();
        let dir = tempfile::tempdir().unwrap();
        let mut failures = Vec::new();
        for i in 0..300 {
            let path = dir.path().join(format!("s{i}"));
            write_executable(&path, "#!/bin/sh\nexit 3\n");
            match Command::new(&path).status() {
                Ok(status) if status.code() == Some(3) => {}
                other => failures.push(format!("{i}: {other:?}")),
            }
        }
        stop.store(true, Ordering::Relaxed);
        for f in forkers {
            f.join().unwrap();
        }
        assert!(
            failures.is_empty(),
            "{} of 300 failed: {:?}",
            failures.len(),
            &failures[..failures.len().min(3)]
        );
    }
}
