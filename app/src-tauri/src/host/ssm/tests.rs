//! The plugin handling and the supervisor, against a fake plugin (a shell
//! script) instead of AWS. The real thing is in `live_tests.rs`.

use super::*;

#[test]
fn the_ssm_target_names_cluster_task_and_container_runtime() {
    let t = EcsTask {
        cluster: "triple-c".into(),
        task_id: "9fb3a6cf".into(),
        runtime_id: "9fb3a6cf-0791508406".into(),
    };
    assert_eq!(t.ssm_target(), "ecs:triple-c_9fb3a6cf_9fb3a6cf-0791508406");
}

#[test]
fn arns_are_reduced_to_their_names() {
    assert_eq!(
        last_arn_segment("arn:aws:ecs:us-west-2:123456789012:cluster/triple-c", "cluster/"),
        "triple-c"
    );
    assert_eq!(
        last_arn_segment("arn:aws:ecs:us-west-2:123456789012:task/triple-c/9fb3a6cf", "/"),
        "9fb3a6cf"
    );
    assert_eq!(last_arn_segment("triple-c", "cluster/"), "triple-c");
    assert_eq!(last_arn_segment("9fb3a6cf", "/"), "9fb3a6cf");
}

#[test]
fn the_plugin_endpoint_follows_the_partition() {
    assert_eq!(ssm_endpoint("us-west-2"), "https://ssm.us-west-2.amazonaws.com");
    assert_eq!(ssm_endpoint("cn-north-1"), "https://ssm.cn-north-1.amazonaws.com.cn");
}

#[test]
fn a_port_clash_is_recognised_on_every_platform() {
    assert!(is_port_in_use("listen tcp 127.0.0.1:4: bind: address already in use"));
    assert!(is_port_in_use(
        "bind: Only one usage of each socket address (protocol/network address/port) is normally permitted."
    ));
    assert!(!is_port_in_use("TargetNotConnected"));
}

#[test]
fn backoff_grows_then_holds() {
    assert!(reconnect_delay(1) < reconnect_delay(2));
    assert_eq!(reconnect_delay(5), reconnect_delay(500));
}

#[cfg(unix)]
mod with_a_fake_plugin {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fake `session-manager-plugin`: a shell script.
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    /// Runs the script as `/bin/sh <script>`: the script is only ever read,
    /// never exec'd, so a parallel test's fork holding it open for writing
    /// for a moment cannot fail the spawn with ETXTBSY ("Text file busy").
    fn launch(script: PathBuf, secret: &str) -> PluginLaunch {
        PluginLaunch {
            program: "/bin/sh".into(),
            args: vec![
                script.display().to_string(),
                RESPONSE_ENV.into(),
                "us-west-2".into(),
                "StartSession".into(),
            ],
            env: vec![(RESPONSE_ENV.into(), Zeroizing::new(secret.into()))],
            session_id: "s-1".into(),
        }
    }

    const READY: &str = "echo 'Port 1 opened for sessionId s.'; echo 'Waiting for connections...'";

    #[tokio::test]
    async fn the_session_token_travels_in_the_environment_never_on_the_command_line() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("seen");
        // Nothing AWS-shaped from our own environment may reach the plugin.
        // (A name no other test reads, so setting it here is not a race.)
        std::env::set_var("AWS_TRIPLEC_SSM_TEST_LEAK", "leaked");
        let p = script(
            dir.path(),
            "plugin",
            &format!(
                "echo \"argv=$*\" > {o}; echo \"env=${r}\" >> {o}; echo \"leak=$AWS_TRIPLEC_SSM_TEST_LEAK\" >> {o}; {READY}; exec sleep 30",
                o = out.display(),
                r = RESPONSE_ENV
            ),
        );
        let running = spawn_plugin(launch(p, "the-secret-token")).await.expect("ready");
        let seen = std::fs::read_to_string(&out).unwrap();
        std::env::remove_var("AWS_TRIPLEC_SSM_TEST_LEAK");
        assert!(seen.contains("env=the-secret-token"), "{seen}");
        let argv = seen.lines().find(|l| l.starts_with("argv=")).unwrap();
        assert!(!argv.contains("the-secret-token"), "{argv}");
        assert!(argv.contains(RESPONSE_ENV), "the plugin is told which variable to read: {argv}");
        assert!(seen.contains("leak=\n"), "{seen}");
        drop(running); // kill_on_drop
    }

    #[tokio::test]
    async fn a_plugin_that_exits_early_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(
            dir.path(),
            "plugin",
            "echo 'An error occurred (TargetNotConnected) when calling the StartSession operation' >&2; exit 255",
        );
        let err = spawn_plugin(launch(p, "x")).await.err().expect("must fail");
        assert!(err.contains("TargetNotConnected"), "{err}");
    }

    #[tokio::test]
    async fn a_plugin_that_never_gets_ready_is_killed_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", "echo 'Starting session'; exec sleep 30");
        let err = spawn_plugin(launch(p, "x")).await.err().expect("must time out");
        assert!(err.contains("did not come up"), "{err}");
        assert!(err.contains("Starting session"), "{err}");
    }

    /// Opens sessions by running a fake plugin; records what it was asked.
    struct FakeOpener {
        plugin: PathBuf,
        ports: Arc<Mutex<Vec<u16>>>,
        terminated: Arc<Mutex<Vec<String>>>,
        opened: Arc<AtomicU32>,
        /// Fail opens whose 1-based number is in here, with this message.
        fail: Vec<(u32, &'static str)>,
        /// Connections made to the local port (the fake plugin listens on
        /// nothing, so the opener stands in for its listener).
        connections: Arc<AtomicU32>,
        /// Local ports that listener is already on (a reconnect reuses one).
        listening: Mutex<Vec<u16>>,
    }

    impl FakeOpener {
        fn new(plugin: PathBuf) -> Self {
            Self {
                plugin,
                ports: Default::default(),
                terminated: Default::default(),
                opened: Default::default(),
                fail: vec![],
                connections: Default::default(),
                listening: Default::default(),
            }
        }
    }

    impl SessionOpener for FakeOpener {
        async fn open(&self, local_port: u16) -> Result<Running, String> {
            // Another socket can take the port after `free_local_port` let
            // it go (a parallel test's connection, say). The real plugin then
            // fails with "address already in use" and `open_with` tries
            // another port; so does this, before the open is counted, so the
            // scripted `fail` numbers stay what the test wrote. Ignoring the
            // error left nothing listening and no keepalive arriving.
            let listener = if self.listening.lock().unwrap().contains(&local_port) {
                None
            } else {
                Some(
                    tokio::net::TcpListener::bind(("127.0.0.1", local_port))
                        .await
                        .map_err(|e| e.to_string())?,
                )
            };
            let n = self.opened.fetch_add(1, Ordering::SeqCst) + 1;
            self.ports.lock().unwrap().push(local_port);
            if let Some((_, msg)) = self.fail.iter().find(|(i, _)| *i == n) {
                return Err(msg.to_string());
            }
            if let Some(listener) = listener {
                self.listening.lock().unwrap().push(local_port);
                let count = self.connections.clone();
                tokio::spawn(async move {
                    while let Ok((sock, _)) = listener.accept().await {
                        count.fetch_add(1, Ordering::SeqCst);
                        drop(sock);
                    }
                });
            }
            let mut l = launch(self.plugin.clone(), "x");
            l.session_id = format!("s-{n}");
            spawn_plugin(l).await
        }

        async fn terminate(&self, session_id: String) {
            self.terminated.lock().unwrap().push(session_id);
        }
    }

    async fn wait_for(state: &mut watch::Receiver<TunnelState>, want: impl Fn(&TunnelState) -> bool) -> TunnelState {
        let s = tokio::time::timeout(Duration::from_secs(10), state.wait_for(|s| want(s)))
            .await
            .expect("state did not arrive")
            .expect("supervisor gone")
            .clone();
        s
    }

    fn alive(pid: u32) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    fn kill(pid: u32) {
        std::process::Command::new("kill").args(["-9", &pid.to_string()]).status().unwrap();
    }

    #[tokio::test]
    async fn a_dropped_session_is_reopened_on_the_same_local_port() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let opener = FakeOpener::new(p);
        let (ports, terminated) = (opener.ports.clone(), opener.terminated.clone());

        let pf = PortForward::open_with(opener).await.expect("open");
        let mut state = pf.state();
        assert_eq!(*state.borrow(), TunnelState::Up);
        let first = pf.plugin_pid().expect("a plugin runs");

        kill(first);
        wait_for(&mut state, |s| matches!(s, TunnelState::Reconnecting { .. })).await;
        wait_for(&mut state, |s| *s == TunnelState::Up).await;
        let second = pf.plugin_pid().expect("a new plugin runs");
        assert_ne!(first, second);

        let ports = ports.lock().unwrap().clone();
        assert_eq!(ports.len(), 2, "{ports:?}");
        assert_eq!(ports[0], ports[1], "the endpoint must stay valid: same port");
        assert_eq!(pf.local_port(), ports[0]);
        assert_eq!(*terminated.lock().unwrap(), vec!["s-1".to_string()], "the dead session is ended");

        pf.close().await;
        assert!(!alive(second));
    }

    #[tokio::test]
    async fn an_up_tunnel_keeps_itself_busy() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let opener = FakeOpener::new(p);
        let connections = opener.connections.clone();
        let started = tokio::time::Instant::now();
        let pf = PortForward::open_with(opener).await.expect("open");
        // Not a count in a fixed window: a stall (a loaded CI runner) delays
        // every later tick, by design, so fewer fit. Keepalives keep coming,
        // and never faster than one an interval.
        tokio::time::timeout(Duration::from_secs(10), async {
            while connections.load(Ordering::SeqCst) < 3 {
                tokio::time::sleep(KEEPALIVE_INTERVAL / 10).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} keepalives in 10 s", connections.load(Ordering::SeqCst)));
        let took = started.elapsed();
        assert!(took >= KEEPALIVE_INTERVAL * 3, "3 keepalives in {took:?}");
        pf.close().await;
    }

    #[tokio::test]
    async fn close_kills_the_plugin_and_ends_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let opener = FakeOpener::new(p);
        let terminated = opener.terminated.clone();
        let pf = PortForward::open_with(opener).await.expect("open");
        let pid = pf.plugin_pid().unwrap();
        let mut state = pf.state();
        pf.close().await;
        assert_eq!(*state.borrow_and_update(), TunnelState::Closed);
        assert!(!alive(pid), "the plugin outlived close()");
        assert_eq!(*terminated.lock().unwrap(), vec!["s-1".to_string()]);
    }

    #[tokio::test]
    async fn dropping_the_handle_also_ends_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let opener = FakeOpener::new(p);
        let terminated = opener.terminated.clone();
        let pf = PortForward::open_with(opener).await.expect("open");
        let pid = pf.plugin_pid().unwrap();
        let mut state = pf.state();
        drop(pf);
        wait_for(&mut state, |s| *s == TunnelState::Closed).await;
        assert!(!alive(pid));
        assert_eq!(*terminated.lock().unwrap(), vec!["s-1".to_string()]);
    }

    #[tokio::test]
    async fn the_first_open_moves_off_a_port_someone_else_took() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let mut opener = FakeOpener::new(p);
        opener.fail = vec![(1, "listen tcp 127.0.0.1:1: bind: address already in use")];
        let opened = opener.opened.clone();
        let pf = PortForward::open_with(opener).await.expect("second port works");
        assert_eq!(opened.load(Ordering::SeqCst), 2);
        pf.close().await;
    }

    /// The fake fails a taken port as the plugin does, so `open_with` moves
    /// on rather than running a tunnel nothing listens behind.
    #[tokio::test]
    async fn the_fake_reports_a_taken_port_like_the_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let opener = FakeOpener::new(p);
        let taken = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = taken.local_addr().unwrap().port();
        let err = opener.open(port).await.err().expect("a taken port must fail");
        assert!(is_port_in_use(&err), "{err}");
        assert_eq!(opener.opened.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn other_first_open_errors_are_returned_not_retried() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let mut opener = FakeOpener::new(p);
        opener.fail = vec![(1, "AccessDeniedException: not authorized to perform ssm:StartSession")];
        let opened = opener.opened.clone();
        let err = PortForward::open_with(opener).await.err().expect("must fail");
        assert!(err.contains("AccessDenied"), "{err}");
        assert_eq!(opened.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn reconnecting_gives_up_after_the_limit_and_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let p = script(dir.path(), "plugin", &format!("{READY}; exec sleep 30"));
        let mut opener = FakeOpener::new(p);
        // Open 1 works; every reconnect after it fails.
        opener.fail = (2..=MAX_RECONNECT_ATTEMPTS + 1)
            .map(|i| (i, "TargetNotConnected: the task stopped"))
            .collect();
        let pf = PortForward::open_with(opener).await.expect("open");
        let mut state = pf.state();
        kill(pf.plugin_pid().unwrap());
        let s = tokio::time::timeout(
            Duration::from_secs(30),
            state.wait_for(|s| matches!(s, TunnelState::Failed(_))),
        )
        .await
        .expect("gave up")
        .unwrap()
        .clone();
        assert_eq!(s, TunnelState::Failed("TargetNotConnected: the task stopped".into()));
        assert_eq!(pf.plugin_pid(), None);
        pf.close().await;
        assert_eq!(*state.borrow_and_update(), TunnelState::Closed);
    }
}

/// A cancelled open (its future dropped after `StartSession` succeeded) must
/// still end the session: the guard's drop sends `TerminateSession`. Checked
/// against a fake SSM endpoint that records what it is asked.
#[tokio::test]
async fn a_dropped_open_still_ends_its_session() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (seen_tx, mut seen_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
    tokio::spawn(async move {
        loop {
            let (mut sock, _) = listener.accept().await.unwrap();
            let tx = seen_tx.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 64 * 1024];
                let mut req = Vec::new();
                // Headers and the small JSON body arrive together here.
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&req);
                    if text.contains("SessionId") {
                        break;
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&req).into_owned());
                let body = r#"{"SessionId":"s-dropped"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/x-amz-json-1.1\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            });
        }
    });

    let guard = SessionGuard {
        ssm: crate::aws::ssm_api::SsmClient::for_test(
            format!("http://127.0.0.1:{port}"),
            aws_credential_types::Credentials::new("AKIDTEST", "secret", None, None, "test"),
        ),
        session_id: Some("s-dropped".into()),
    };
    drop(guard);
    let req = tokio::time::timeout(Duration::from_secs(10), seen_rx.recv())
        .await
        .expect("no TerminateSession arrived")
        .unwrap();
    assert!(req.contains("AmazonSSM.TerminateSession"), "{req}");
    assert!(req.contains("s-dropped"), "{req}");
}

/// The keepalive is the unauthenticated health probe: some traffic, no token.
#[tokio::test]
async fn the_keepalive_asks_for_health_without_a_token() {
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 4096];
        let n = sock.read(&mut buf).await.unwrap();
        sock.write_all(b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n").await.unwrap();
        String::from_utf8_lossy(&buf[..n]).into_owned()
    });
    keepalive_probe(port).await;
    let req = server.await.unwrap();
    assert!(req.starts_with("GET /v1/health HTTP/1.1\r\n"), "{req}");
    assert!(!req.to_ascii_lowercase().contains("authorization"), "{req}");
}

// ── Finding the plugin ───────────────────────────────────────────────────────

mod plugin_resolution {
    use super::super::{resolve_plugin, PluginSearch, PLUGIN_FILE, PLUGIN_INSTALL_HINT};
    use std::path::{Path, PathBuf};

    /// A directory holding a fake plugin (contents are never run).
    fn dir_with_plugin(root: &Path, name: &str) -> PathBuf {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(PLUGIN_FILE), b"\x7fELF fake plugin").unwrap();
        d
    }

    fn search(
        override_path: Option<&Path>,
        exe_dir: Option<&Path>,
        path: &[&Path],
        install: &[&Path],
    ) -> PluginSearch {
        PluginSearch {
            override_path: override_path.map(|p| p.as_os_str().to_owned()),
            exe_dir: exe_dir.map(Path::to_path_buf),
            path_var: Some(std::env::join_paths(path).unwrap()),
            install_dirs: install.iter().map(|p| p.to_path_buf()).collect(),
        }
    }

    #[test]
    fn the_override_wins_over_everything() {
        let t = tempfile::tempdir().unwrap();
        let chosen = t.path().join("my-plugin");
        std::fs::write(&chosen, b"x").unwrap();
        let bundled = dir_with_plugin(t.path(), "app");
        let on_path = dir_with_plugin(t.path(), "path");
        let s = search(Some(&chosen), Some(&bundled), &[&on_path], &[]);
        assert_eq!(resolve_plugin(&s).unwrap(), chosen);
    }

    #[test]
    fn an_override_naming_no_file_is_an_error_not_a_fallback() {
        let t = tempfile::tempdir().unwrap();
        let bundled = dir_with_plugin(t.path(), "app");
        let s = search(Some(&t.path().join("missing")), Some(&bundled), &[], &[]);
        let e = resolve_plugin(&s).unwrap_err();
        assert!(e.contains("TRIPLEC_SSM_PLUGIN names"), "{e}");
    }

    #[test]
    fn an_empty_override_is_ignored() {
        let t = tempfile::tempdir().unwrap();
        let bundled = dir_with_plugin(t.path(), "app");
        let mut s = search(None, Some(&bundled), &[], &[]);
        s.override_path = Some(std::ffi::OsString::new());
        assert_eq!(resolve_plugin(&s).unwrap(), bundled.join(PLUGIN_FILE));
    }

    #[test]
    fn the_bundled_sidecar_wins_over_path_and_installs() {
        let t = tempfile::tempdir().unwrap();
        let bundled = dir_with_plugin(t.path(), "app");
        let on_path = dir_with_plugin(t.path(), "path");
        let installed = dir_with_plugin(t.path(), "installed");
        let s = search(None, Some(&bundled), &[&on_path], &[&installed]);
        assert_eq!(resolve_plugin(&s).unwrap(), bundled.join(PLUGIN_FILE));
    }

    #[test]
    fn without_a_sidecar_path_comes_before_the_install_locations() {
        let t = tempfile::tempdir().unwrap();
        let empty_app = t.path().join("app");
        std::fs::create_dir_all(&empty_app).unwrap();
        let first = t.path().join("path-first-empty");
        std::fs::create_dir_all(&first).unwrap();
        let on_path = dir_with_plugin(t.path(), "path");
        let installed = dir_with_plugin(t.path(), "installed");
        let s = search(None, Some(&empty_app), &[&first, &on_path], &[&installed]);
        assert_eq!(resolve_plugin(&s).unwrap(), on_path.join(PLUGIN_FILE));

        let s = search(None, Some(&empty_app), &[&first], &[&installed]);
        assert_eq!(resolve_plugin(&s).unwrap(), installed.join(PLUGIN_FILE));
    }

    #[test]
    fn a_debug_placeholder_beside_the_exe_is_skipped() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("app");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join(PLUGIN_FILE), crate::sidecar_placeholder::contents()).unwrap();
        let on_path = dir_with_plugin(t.path(), "path");
        let s = search(None, Some(&app), &[&on_path], &[]);
        assert_eq!(resolve_plugin(&s).unwrap(), on_path.join(PLUGIN_FILE));

        // And with nothing else installed, the install hint, not the placeholder.
        let s = search(None, Some(&app), &[], &[]);
        assert_eq!(resolve_plugin(&s).unwrap_err(), PLUGIN_INSTALL_HINT);
    }

    #[test]
    fn a_directory_named_like_the_plugin_is_not_a_plugin() {
        let t = tempfile::tempdir().unwrap();
        let app = t.path().join("app");
        std::fs::create_dir_all(app.join(PLUGIN_FILE)).unwrap();
        let installed = dir_with_plugin(t.path(), "installed");
        let s = search(None, Some(&app), &[], &[&installed]);
        assert_eq!(resolve_plugin(&s).unwrap(), installed.join(PLUGIN_FILE));
    }

    #[test]
    fn nothing_anywhere_is_the_install_hint() {
        let t = tempfile::tempdir().unwrap();
        let s = search(None, None, &[t.path()], &[t.path()]);
        let e = resolve_plugin(&s).unwrap_err();
        assert!(e.contains("is not installed") && e.contains("docs.aws.amazon.com"), "{e}");
    }

    #[test]
    fn the_bundled_name_is_what_tauri_gives_the_sidecar() {
        // tauri-build/-bundler strip "-<target-triple>" from bundle.externalBin's
        // "binaries/session-manager-plugin"; the .exe stays on Windows.
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../../../tauri.conf.json")).unwrap();
        let bins = conf["bundle"]["externalBin"].as_array().expect("bundle.externalBin");
        let stems: Vec<&str> = bins
            .iter()
            .map(|b| b.as_str().unwrap().rsplit('/').next().unwrap())
            .collect();
        let expected = PLUGIN_FILE.trim_end_matches(".exe");
        assert!(stems.contains(&expected), "{stems:?} has no {expected}");
    }
}
