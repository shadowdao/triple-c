//! The part that stands on the host's network and sends the packets: `triple-c-web wake-helper`,
//! see `compose.wake.example.yml`. It opens no port. Who can reach its socket can have it send
//! a wake-up packet for one computer, to where its own settings say, and nothing else.
//!
//! It is asked with a line that is the hardware address, and answers with a word.

use std::collections::VecDeque;
use std::fs;
use std::future::Future;
use std::io;
use std::net::Ipv4Addr;
use std::os::unix::fs::FileTypeExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UdpSocket, UnixListener, UnixStream};
use tokio::sync::Semaphore;
use tokio::time::{sleep, timeout};

use super::{Mac, BUSY, FAILED, SENT};

/// Where its socket is if nobody says otherwise.
const SOCKET: &str = "/run/triple-c-wake/wake.sock";
/// The kernel's list of routes.
const ROUTES: &str = "/proc/net/route";
/// The ports that such packets go to. Network cards do not look at them; switches and
/// programs that pass the packets on may.
const PORTS: [u16; 2] = [9, 7];
/// A packet for the same computer goes out once in this time, however many ask.
const AGAIN: Duration = Duration::from_secs(2);
const MINUTE: Duration = Duration::from_secs(60);
/// For how many computers, or how often, it sends in a minute.
const MOST_A_MINUTE: usize = 120;
/// How many can ask at the same time, and how long each may take.
const MOST_AT_ONCE: usize = 16;
const ASKING: Duration = Duration::from_secs(5);
/// The longest line that it reads.
const MAX_LINE: u64 = 32;
/// To how many networks it sends at most.
const MOST_NETWORKS: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub socket: PathBuf,
    /// Where the packets go. `None`: to all of each network that this computer is in.
    pub broadcast: Option<Vec<Ipv4Addr>>,
    /// [`PORTS`], except in tests.
    pub ports: [u16; 2],
}

impl Settings {
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Settings, String> {
        let get = |name| get(name).filter(|value| !value.is_empty());
        let socket = PathBuf::from(get("TCW_WAKE_SOCKET").unwrap_or_else(|| SOCKET.into()));
        if !socket.is_absolute() {
            return Err("TCW_WAKE_SOCKET must be a whole path, which begins with /".into());
        }
        let wrong = format!(
            "TCW_WAKE_BROADCAST must be 1 to {MOST_NETWORKS} IPv4 addresses, with commas between \
             them, such as 192.0.2.255"
        );
        let addresses = |given: String| {
            let each = given.split(',').map(|one| one.trim().parse().ok());
            let each: Option<Vec<Ipv4Addr>> = each.collect();
            let each = each.filter(|each| each.len() <= MOST_NETWORKS);
            each.filter(|each| !each.iter().any(Ipv4Addr::is_unspecified))
                .ok_or(wrong)
        };
        Ok(Settings {
            socket,
            broadcast: get("TCW_WAKE_BROADCAST").map(addresses).transpose()?,
            ports: PORTS,
        })
    }
}

/// Answers at the socket until `stop`.
pub async fn run(settings: Settings, stop: impl Future<Output = ()>) -> Result<(), String> {
    let listener = listen(&settings.socket)
        .map_err(|e| format!("cannot listen at {}: {e}", settings.socket.display()))?;
    tracing::info!("listening at {}", settings.socket.display());
    let settings = Arc::new(settings);
    let lately = Arc::new(Lately::default());
    let places = Arc::new(Semaphore::new(MOST_AT_ONCE));
    let answer_all = async {
        loop {
            // The semaphore is never closed.
            let place = places.clone().acquire_owned().await;
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!("cannot take a connection: {error}");
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
            };
            let (settings, lately) = (settings.clone(), lately.clone());
            tokio::spawn(async move {
                let _place = place;
                // Whoever broke off is not told.
                let _ = timeout(ASKING, answer(stream, &settings, &lately)).await;
            });
        }
    };
    tokio::select! {
        () = answer_all => {}
        () = stop => {}
    }
    Ok(())
}

/// Takes the place of a socket that an earlier run has left, and of nothing else.
fn listen(socket: &Path) -> io::Result<UnixListener> {
    if fs::symlink_metadata(socket).is_ok_and(|there| there.file_type().is_socket()) {
        fs::remove_file(socket)?;
    }
    UnixListener::bind(socket)
}

async fn answer(stream: UnixStream, settings: &Settings, lately: &Lately) -> io::Result<()> {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    BufReader::new(read.take(MAX_LINE))
        .read_line(&mut line)
        .await?;
    // What is no address is not worth an answer.
    let Some(mac) = line.strip_suffix('\n').and_then(Mac::parse) else {
        return Ok(());
    };
    let word = match lately.ask(mac, Instant::now()) {
        Asked::JustSent => SENT,
        Asked::TooMany => BUSY,
        Asked::Send => match send(settings, mac).await {
            Ok(targets) => {
                tracing::info!("sent a wake-up packet for {mac} to {targets:?}");
                SENT
            }
            Err(error) => {
                tracing::warn!("cannot send a wake-up packet: {error}");
                FAILED
            }
        },
    };
    write.write_all(format!("{word}\n").as_bytes()).await
}

/// For whom packets were sent within the last minute, and when.
#[derive(Default)]
struct Lately(Mutex<VecDeque<(Mac, Instant)>>);

#[derive(Debug, PartialEq, Eq)]
enum Asked {
    Send,
    /// One is on its way already, for somebody else who waits for the same computer.
    JustSent,
    TooMany,
}

impl Lately {
    fn ask(&self, mac: Mac, now: Instant) -> Asked {
        let mut sent = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let passed = |at: Instant| now.saturating_duration_since(at);
        while sent.front().is_some_and(|(_, at)| passed(*at) >= MINUTE) {
            sent.pop_front();
        }
        if sent
            .iter()
            .any(|(of, at)| *of == mac && passed(*at) < AGAIN)
        {
            return Asked::JustSent;
        }
        if sent.len() >= MOST_A_MINUTE {
            return Asked::TooMany;
        }
        sent.push_back((mac, now));
        Asked::Send
    }
}

/// Sends the packet to each network, and says to which it could be sent. Fails if to none.
async fn send(settings: &Settings, mac: Mac) -> io::Result<Vec<Ipv4Addr>> {
    let targets = match &settings.broadcast {
        Some(given) => given.clone(),
        // Read each time: the computer may have come into another network since.
        None => networks(&fs::read_to_string(ROUTES).unwrap_or_default()),
    };
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
    socket.set_broadcast(true)?;
    let packet = mac.packet();
    let mut reached = Vec::new();
    let mut failed = None;
    for target in targets {
        for port in settings.ports {
            match socket.send_to(&packet, (target, port)).await {
                Ok(_) if reached.last() != Some(&target) => reached.push(target),
                Ok(_) => {}
                // A network may be down while the others are not.
                Err(error) => failed = Some(error),
            }
        }
    }
    match failed {
        Some(error) if reached.is_empty() => Err(error),
        _ => Ok(reached),
    }
}

/// The addresses that reach all in each network that this computer is in itself, from the
/// kernel's list of routes. 255.255.255.255 alone would go to one of them only, and with
/// Docker that can be one where nobody sleeps. Without any it is that all the same.
fn networks(routes: &str) -> Vec<Ipv4Addr> {
    let mut found = Vec::new();
    for line in routes.lines().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let [interface, to, gateway, _, _, _, _, mask, ..] = words[..] else {
            continue;
        };
        // In the byte order of the computer, as the kernel has them in memory.
        let number = |hex| u32::from_str_radix(hex, 16).ok();
        let address = |hex| number(hex).map(|n| u32::from_be_bytes(n.to_ne_bytes()));
        let (Some(to), Some(0), Some(mask)) = (address(to), number(gateway), address(mask)) else {
            continue;
        };
        // One with two addresses or fewer has none for all.
        let is_network = to != 0 && (1..=30).contains(&mask.leading_ones());
        let all = Ipv4Addr::from(to | !mask);
        if is_network && !is_dockers(interface) && !all.is_loopback() && !found.contains(&all) {
            found.push(all);
        }
    }
    found.truncate(MOST_NETWORKS);
    if found.is_empty() {
        found.push(Ipv4Addr::BROADCAST);
    }
    found
}

/// Whether it is a network of containers, as Docker names them.
fn is_dockers(interface: &str) -> bool {
    let is_bridge = interface
        .strip_prefix("br-")
        .is_some_and(|id| id.len() == 12 && id.bytes().all(|byte| byte.is_ascii_hexdigit()));
    let known = ["lo", "docker0", "docker_gwbridge"];
    is_bridge || known.contains(&interface) || interface.starts_with("veth")
}

#[cfg(test)]
mod tests {
    use super::super::{send as ask, NotSent};
    use super::*;

    fn mac(last: u8) -> Mac {
        Mac([0, 0, 0x5e, 0, 0x53, last])
    }

    /// As in `/proc/net/route`.
    fn route(interface: &str, to: [u8; 4], gateway: [u8; 4], mask: [u8; 4]) -> String {
        let hex = |address: [u8; 4]| format!("{:08X}", u32::from_ne_bytes(address));
        let (to, gateway, mask) = (hex(to), hex(gateway), hex(mask));
        format!("{interface}\t{to}\t{gateway}\t0001\t0\t0\t100\t{mask}\t0\t0\t0   \n")
    }

    #[test]
    fn each_network_of_the_computer_is_reached_but_those_of_docker() {
        let none = [0; 4];
        let routes = [
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n"
                .to_owned(),
            route("eth0", none, [192, 0, 2, 1], none),
            route("docker0", [172, 17, 0, 0], none, [255, 255, 0, 0]),
            route("br-0123456789ab", [172, 18, 0, 0], none, [255, 255, 0, 0]),
            route("lo", [127, 0, 0, 0], none, [255, 0, 0, 0]),
            route("eth0", [192, 0, 2, 0], none, [255, 255, 255, 0]),
            // The same network once more, by radio.
            route("wlan0", [192, 0, 2, 0], none, [255, 255, 255, 0]),
            route("br-lan", [198, 51, 100, 64], none, [255, 255, 255, 192]),
            // Behind a router, and one that is a single computer.
            route("eth0", [203, 0, 113, 0], [192, 0, 2, 9], [255, 255, 255, 0]),
            route("wg0", [198, 51, 100, 7], none, [255; 4]),
            "odd\n".to_owned(),
        ];
        let expected = [
            Ipv4Addr::new(192, 0, 2, 255),
            Ipv4Addr::new(198, 51, 100, 127),
        ];
        assert_eq!(networks(&routes.concat()), expected);
        for nothing in ["", &routes[0], &routes[..4].concat()] {
            assert_eq!(networks(nothing), [Ipv4Addr::BROADCAST]);
        }
        let many: String = (0..100)
            .map(|n| route("eth0", [10, n, 0, 0], none, [255, 255, 0, 0]))
            .collect();
        assert_eq!(networks(&format!("\n{many}")).len(), MOST_NETWORKS);
    }

    #[test]
    fn it_sends_only_so_often() {
        let lately = Lately::default();
        let start = Instant::now();
        let after = |seconds| start + Duration::from_secs(seconds);
        assert_eq!(lately.ask(mac(1), start), Asked::Send);
        assert_eq!(lately.ask(mac(1), after(1)), Asked::JustSent);
        assert_eq!(lately.ask(mac(2), after(1)), Asked::Send);
        assert_eq!(lately.ask(mac(1), after(2)), Asked::Send);
        for n in 3..MOST_A_MINUTE as u8 {
            assert_eq!(lately.ask(mac(n), after(3)), Asked::Send);
        }
        assert_eq!(lately.ask(mac(200), after(4)), Asked::TooMany);
        assert_eq!(lately.ask(mac(1), after(59)), Asked::TooMany);
        // The first of them is a minute ago.
        assert_eq!(lately.ask(mac(200), after(60)), Asked::Send);
        assert_eq!(lately.ask(mac(201), after(60)), Asked::TooMany);
    }

    #[test]
    fn its_settings_are_checked() {
        let with = |socket: &str, broadcast: &str| {
            let (socket, broadcast) = (socket.to_owned(), broadcast.to_owned());
            Settings::from_vars(move |name| match name {
                "TCW_WAKE_SOCKET" => Some(socket.clone()),
                "TCW_WAKE_BROADCAST" => Some(broadcast.clone()),
                _ => None,
            })
        };
        let usual = with("", "").unwrap();
        assert_eq!(usual.socket, Path::new(SOCKET));
        assert_eq!((usual.broadcast, usual.ports), (None, [9, 7]));
        let given = with("/run/a.sock", "192.0.2.255, 198.51.100.255").unwrap();
        assert_eq!(given.socket, Path::new("/run/a.sock"));
        assert_eq!(given.broadcast.unwrap().len(), 2);
        assert!(with("a.sock", "").unwrap_err().contains("TCW_WAKE_SOCKET"));
        let many = vec!["192.0.2.255"; MOST_NETWORKS + 1].join(",");
        for wrong in ["x", "192.0.2.255,", "2001:db8::1", "0.0.0.0", &many] {
            let error = with("", wrong).unwrap_err();
            assert!(error.contains("TCW_WAKE_BROADCAST"), "{error}");
        }
    }

    const LONG: Duration = Duration::from_secs(20);

    #[tokio::test]
    async fn who_asks_at_the_socket_has_a_packet_sent() {
        let ears = [
            UdpSocket::bind("127.0.0.1:0").await.unwrap(),
            UdpSocket::bind("127.0.0.1:0").await.unwrap(),
        ];
        let place = tempfile::tempdir().unwrap();
        let settings = Settings {
            socket: place.path().join("wake.sock"),
            broadcast: Some(vec![Ipv4Addr::LOCALHOST]),
            ports: [0, 1].map(|n: usize| ears[n].local_addr().unwrap().port()),
        };
        let socket = settings.socket.clone();
        assert_eq!(ask(&socket, mac(1)).await, Err(NotSent::NoHelper));
        // One that was left by a run before.
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert_eq!(ask(&socket, mac(1)).await, Err(NotSent::NoHelper));

        let helper = tokio::spawn(run(settings, std::future::pending()));
        let start = Instant::now();
        while UnixStream::connect(&socket).await.is_err() {
            assert!(start.elapsed() < LONG, "it does not listen");
            sleep(Duration::from_millis(20)).await;
        }
        // Whoever says nothing, or too much, or no address, is in nobody's way.
        let _silent = UnixStream::connect(&socket).await.unwrap();
        for odd in ["\n", "192.0.2.1\n", "ff:ff:ff:ff:ff:ff\n", &"0".repeat(64)] {
            let mut stream = UnixStream::connect(&socket).await.unwrap();
            let _ = stream.write_all(odd.as_bytes()).await;
            let mut answer = String::new();
            let _ = timeout(LONG, stream.read_to_string(&mut answer)).await;
            assert_eq!(answer, "", "{odd}");
        }
        // Of two at once the second is told the same.
        let both = tokio::join!(ask(&socket, mac(7)), ask(&socket, mac(7)));
        assert_eq!(both, (Ok(()), Ok(())));
        for ear in &ears {
            let mut packet = [0; 200];
            let got = timeout(LONG, ear.recv(&mut packet)).await.unwrap();
            assert_eq!(packet[..got.unwrap()], mac(7).packet());
        }
        helper.abort();
    }

    /// Nobody can keep it busy, or have it keep much.
    #[tokio::test]
    async fn it_reads_and_waits_only_so_long() {
        let place = tempfile::tempdir().unwrap();
        let socket = place.path().join("wake.sock");
        let settings = || Settings {
            socket: socket.clone(),
            broadcast: Some(vec![Ipv4Addr::LOCALHOST]),
            ports: [9, 7],
        };
        // A line without an end is not read to its end.
        let (mut asker, asked) = UnixStream::pair().unwrap();
        asker.write_all(&[b'0'; 100]).await.unwrap();
        let (given, lately) = (settings(), Lately::default());
        let read = timeout(LONG, answer(asked, &given, &lately)).await;
        assert!(read.is_ok(), "it reads on");

        // As many as it takes at once say nothing. They have to go, and then others have their turn.
        let helper = tokio::spawn(run(settings(), std::future::pending()));
        let start = Instant::now();
        let mut silent = Vec::new();
        while silent.len() < MOST_AT_ONCE {
            match UnixStream::connect(&socket).await {
                Ok(stream) => silent.push(stream),
                Err(_) => sleep(Duration::from_millis(20)).await,
            }
            assert!(start.elapsed() < LONG, "it does not listen");
        }
        let mut last = silent.pop().unwrap();
        let ended = timeout(LONG, last.read_to_string(&mut String::new())).await;
        assert!(ended.is_ok(), "it waits for whoever says nothing");
        helper.abort();
    }

    #[tokio::test]
    async fn what_the_network_does_not_take_is_said() {
        let settings = Settings {
            socket: SOCKET.into(),
            // Nobody can send there.
            broadcast: Some(vec![Ipv4Addr::new(255, 255, 255, 254)]),
            ports: [0, 0],
        };
        let error = send(&settings, mac(1)).await;
        assert!(error.is_err(), "{error:?}");
    }

    #[test]
    fn it_takes_the_place_of_a_socket_only() {
        let place = tempfile::tempdir().unwrap();
        let path = place.path().join("wake.sock");
        fs::write(&path, "a file of somebody's").unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let _inside = runtime.enter();
        assert!(listen(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "a file of somebody's");
    }
}
