//! What the tests that need Docker share: containers that are gone afterwards,
//! and the service's own program, which they reach at this machine's address.

use std::cell::RefCell;
use std::net::{IpAddr, SocketAddr, TcpListener, UdpSocket};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use sqlx::PgPool;
use tokio::time::sleep;
use uuid::Uuid;

/// How long the service may take to end.
const PATIENCE: Duration = Duration::from_secs(90);

/// The Docker network that this machine is on, by its name: the default bridge,
/// or the one in `TCW_TEST_NETWORK`. On a shared machine every container on the
/// default bridge can reach what these tests start there. With a network of its
/// own nobody else can, if the test itself runs in a container on that network.
fn network() -> String {
    let named = std::env::var("TCW_TEST_NETWORK").ok();
    let named = named.filter(|name| !name.is_empty());
    named.unwrap_or_else(|| "bridge".into())
}

/// A test's containers and networks. Those that this run made are removed when
/// this is dropped, also by a panic.
pub struct Containers {
    /// What their names begin with.
    prefix: String,
    /// Those there are, each with its name and the id Docker gave it. Only by
    /// that are they removed: others may use the same Docker.
    made: RefCell<Vec<Made>>,
}

struct Made {
    is_network: bool,
    name: String,
    id: String,
}

impl Containers {
    /// `test` is a part of all names.
    pub fn new(test: &str) -> Containers {
        // Not the process id, which is the same in another container.
        let run = Uuid::new_v4().simple().to_string();
        Containers {
            prefix: format!("tcw-test-{test}-{}-", &run[..12]),
            made: RefCell::default(),
        }
    }

    pub fn name(&self, part: &str) -> String {
        format!("{}{part}", self.prefix)
    }

    fn note(&self, is_network: bool, part: &str, id: String) {
        let name = self.name(part);
        self.made.borrow_mut().push(Made {
            is_network,
            name,
            id,
        });
    }

    pub fn make_network(&self, part: &str) {
        let id = docker(&["network", "create", &self.name(part)]);
        self.note(true, part, id);
    }

    /// Makes a container, without starting it, with `memory` and no more. It is
    /// on this machine's network, unless `options` say otherwise.
    pub fn make(&self, part: &str, memory: &str, options: &[&str], image: &str, command: &[&str]) {
        let name = self.name(part);
        let mut args = vec!["create", "--name", &name];
        args.extend(["--memory", memory, "--memory-swap", memory]);
        args.extend(["--pids-limit", "1024"]);
        let network = network();
        if !options.contains(&"--network") {
            args.extend(["--network", &network]);
        }
        args.extend(options);
        args.push(image);
        args.extend(command);
        self.note(false, part, docker(&args));
    }
}

impl Drop for Containers {
    fn drop(&mut self) {
        // The last one first: a network, which is made before them, is in use.
        for made in self.made.get_mut().iter().rev() {
            if made.is_network {
                remove(&["network", "rm", &made.id]);
                continue;
            }
            if std::thread::panicking() {
                eprintln!("--- {}\n{}", made.name, logs(&made.id, "40"));
            }
            // `-v` removes the volumes that its image declares.
            remove(&["rm", "-f", "-v", &made.id]);
        }
    }
}

fn remove(args: &[&str]) {
    match Command::new("docker").args(args).output() {
        Ok(done) if done.status.success() => {}
        Ok(done) => eprintln!("{}", String::from_utf8_lossy(&done.stderr)),
        Err(error) => eprintln!("cannot run docker: {error}"),
    }
}

/// The last `lines` a container printed.
pub fn logs(container: &str, lines: &str) -> String {
    let args = ["logs", "--tail", lines, container];
    let done = Command::new("docker").args(args).output().unwrap();
    String::from_utf8_lossy(&[done.stdout, done.stderr].concat()).into_owned()
}

/// Runs `docker` and returns what it printed.
pub fn docker(args: &[&str]) -> String {
    let done = Command::new("docker")
        .args(args)
        .output()
        .expect("cannot run docker");
    assert!(
        done.status.success(),
        "docker {}: {}",
        args[0],
        String::from_utf8_lossy(&done.stderr)
    );
    String::from_utf8(done.stdout).unwrap().trim().to_owned()
}

/// Puts files into a container, by their paths in it. Not mounted: Docker may
/// run on another machine than this test.
pub fn put(container: &str, files: &[(&str, &[u8])]) {
    let from = tempfile::tempdir().unwrap();
    let paths = files.iter().map(|(path, _)| path.trim_start_matches('/'));
    for (path, (_, content)) in paths.clone().zip(files) {
        let file = from.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, content).unwrap();
    }
    let archive = from.path().join("archive.tar");
    let packed = Command::new("tar")
        .args(["--owner=0", "--group=0", "--mode=0755", "-cf"])
        .arg(&archive)
        .arg("-C")
        .arg(from.path())
        .args(paths)
        .status()
        .unwrap();
    assert!(packed.success());
    let copied = Command::new("docker")
        .args(["cp", "-", &format!("{container}:/")])
        .stdin(std::fs::File::open(archive).unwrap())
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&copied.stderr);
    assert!(copied.status.success(), "docker cp: {error}");
}

/// Something about this machine's network.
pub fn bridge(what: &str) -> String {
    let format = format!("{{{{(index .IPAM.Config 0).{what}}}}}");
    docker(&["network", "inspect", &network(), "--format", &format])
}

/// The address of a container on it. It may be another after a restart.
pub fn address(container: &str) -> IpAddr {
    let network = network();
    let format = format!("{{{{(index .NetworkSettings.Networks {network:?}).IPAddress}}}}");
    let address = docker(&["inspect", "--format", &format, container]);
    address.parse().expect("the container has no address")
}

/// This machine's own address on it.
pub fn own_address() -> IpAddr {
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();
    // Sends nothing, and only chooses the way there.
    socket.connect((bridge("Gateway"), 9)).unwrap();
    socket.local_addr().unwrap().ip()
}

/// The service's own program. It ends when this is dropped.
pub struct Service {
    pub listen: SocketAddr,
    host: String,
    /// The name below which ports have theirs.
    pub ports: Option<String>,
    database: String,
    running: Option<Child>,
}

impl Service {
    /// `host` is that of its public URL.
    pub async fn new(pool: &PgPool, host: &str) -> Service {
        let schema: String = sqlx::query_scalar("SELECT current_schema()::text")
            .fetch_one(pool)
            .await
            .unwrap();
        let mut database = url::Url::parse(&super::database_url()).unwrap();
        database
            .query_pairs_mut()
            .append_pair("options[search_path]", &schema);
        // One that is free now, and most likely stays so.
        let port = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = port.local_addr().unwrap().port();
        Service {
            listen: SocketAddr::new(own_address(), port),
            host: host.into(),
            ports: None,
            database: database.into(),
            running: None,
        }
    }

    /// It believes `proxies`.
    pub fn start(&mut self, proxies: &str) {
        let child =
            super::ends_with_the_test(&mut Command::new(env!("CARGO_BIN_EXE_triple-c-web")))
                .env_clear()
                .env("TCW_PUBLIC_URL", format!("https://{}", self.host))
                .env("TCW_LISTEN", self.listen.to_string())
                .env("TCW_DATABASE_URL", &self.database)
                .env("TCW_OIDC_ISSUER", "https://id.example.com")
                .env("TCW_OIDC_CLIENT_ID", "triple-c")
                .env("TCW_OIDC_CLIENT_SECRET", "unused")
                .env(
                    "TCW_MASTER_KEY",
                    "BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc=",
                )
                .env("TCW_ADMIN_GROUP", "admins")
                .env("TCW_TRUSTED_PROXIES", proxies)
                // Empty is the same as unset.
                .env("TCW_PORTS_DOMAIN", self.ports.as_deref().unwrap_or(""))
                .stdout(Stdio::inherit())
                .spawn()
                .expect("cannot run the service");
        self.running = Some(child);
    }

    /// Stops it as `docker stop` does, and returns once it has ended.
    pub async fn stop(&mut self) {
        let mut child = self.running.take().unwrap();
        let id = child.id().to_string();
        let told = Command::new("kill").args(["-TERM", &id]).status();
        assert!(told.unwrap().success());
        let start = Instant::now();
        while child.try_wait().unwrap().is_none() {
            assert!(start.elapsed() < PATIENCE, "the service goes on");
            sleep(Duration::from_millis(50)).await;
        }
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        if let Some(mut child) = self.running.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
