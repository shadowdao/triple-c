//! Waking the computer of a backend: some people have their model server at home on one that
//! sleeps when nobody needs it.
//!
//! What wakes a computer is a packet to everybody in its network, which cannot leave the
//! network of this service's container. So a second container on the host's network sends it,
//! which can do nothing else: see `helper`. This service speaks to it through a Unix socket.
//!
//! **Whether the computer is up is asked from the system**, which will talk to it: a firewall
//! may let in only the systems. Nothing of this is kept anywhere. A page asks again and again,
//! and each time all is looked up anew.

use std::fmt;
use std::io;
use std::path::Path;
use std::time::Duration;

#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

use crate::agent::{AgentClient, AgentError, ExecResult};
use crate::terminals;

#[cfg(unix)]
pub mod helper;

/// What the helper answers.
const SENT: &str = "sent";
const BUSY: &str = "busy";
const FAILED: &str = "failed";

/// How long the helper may take to answer. It only sends a few packets.
const HELPER_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest answer of the helper.
#[cfg(unix)]
const MAX_ANSWER: u64 = 32;
/// How long a look may take, with the way to the system and back. The command itself ends
/// after 9 seconds at most.
const LOOK_TIMEOUT: Duration = Duration::from_secs(15);

/// The hardware address of a network card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mac([u8; 6]);

impl Mac {
    /// As people find it: `00:00:5e:00:53:01`, with `-` instead, as `0000.5e00.5301`, or
    /// without anything between the digits. Only one of a single card: a packet for many
    /// wakes nobody.
    pub fn parse(given: &str) -> Option<Mac> {
        let separator = given.chars().find(|c| !c.is_ascii_hexdigit());
        let (parts, digits) = match separator {
            Some(':' | '-') => (6, 2),
            Some('.') => (3, 4),
            Some(_) => return None,
            None => (1, 12),
        };
        let each: Vec<&str> = match separator {
            Some(separator) => given.split(separator).collect(),
            None => vec![given],
        };
        if each.len() != parts || each.iter().any(|part| part.len() != digits) {
            return None;
        }
        let digits = each.concat();
        let mut bytes = [0; 6];
        for (index, byte) in bytes.iter_mut().enumerate() {
            let pair = digits.get(index * 2..index * 2 + 2)?;
            // `from_str_radix` alone would also take a sign.
            let is_hex = pair.bytes().all(|b| b.is_ascii_hexdigit());
            *byte = u8::from_str_radix(pair, 16).ok().filter(|_| is_hex)?;
        }
        let is_for_many = bytes[0] & 1 == 1;
        (!is_for_many && bytes != [0; 6]).then_some(Mac(bytes))
    }

    /// The packet that wakes it: six times FF, and sixteen times its address.
    pub fn packet(self) -> [u8; 102] {
        let mut packet = [0xff; 102];
        for part in packet[6..].as_chunks_mut().0 {
            *part = self.0;
        }
        packet
    }
}

/// As it is stored and shown.
impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0;
        write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}")
    }
}

/// Why no packet was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotSent {
    /// Nobody answers at the socket.
    NoHelper,
    /// It has sent too many lately.
    Busy,
    /// The network took none.
    Failed,
}

/// Has the helper at `socket` send a packet for `mac`.
pub async fn send(socket: &Path, mac: Mac) -> Result<(), NotSent> {
    match timeout(HELPER_TIMEOUT, ask(socket, mac)).await {
        Ok(Ok(answer)) => match answer.trim_end() {
            SENT => Ok(()),
            BUSY => Err(NotSent::Busy),
            FAILED => Err(NotSent::Failed),
            _ => Err(NotSent::NoHelper),
        },
        Ok(Err(error)) => {
            tracing::warn!("the helper that wakes computers does not answer: {error}");
            Err(NotSent::NoHelper)
        }
        Err(_) => {
            tracing::warn!("the helper that wakes computers takes too long");
            Err(NotSent::NoHelper)
        }
    }
}

#[cfg(unix)]
async fn ask(socket: &Path, mac: Mac) -> io::Result<String> {
    let mut stream = tokio::net::UnixStream::connect(socket).await?;
    stream.write_all(format!("{mac}\n").as_bytes()).await?;
    let mut answer = String::new();
    stream.take(MAX_ANSWER).read_to_string(&mut answer).await?;
    Ok(answer)
}

#[cfg(not(unix))]
async fn ask(_: &Path, _: Mac) -> io::Result<String> {
    Err(io::ErrorKind::Unsupported.into())
}

/// What a system sees of a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    Answers,
    Silent,
    /// The system cannot tell: it has no curl, or something is wrong there.
    Unknown,
}

/// Whether a server answers at `address`, asked from the system. This is no use of the system,
/// and no key goes there.
pub(crate) async fn look(agent: &AgentClient, address: &str) -> Result<Look, AgentError> {
    let command = command(address);
    let done = terminals::run_in_background(agent, command, 1024, LOOK_TIMEOUT).await?;
    Ok(judge(&done))
}

fn command(address: &str) -> Vec<String> {
    let words = [
        "timeout",
        "-k",
        "1",
        "8",
        "curl",
        // Nothing that a user has set for curl, first or it does not count.
        "-q",
        // The brackets of an IPv6 address are no pattern.
        "--globoff",
        // A certificate that is not good is an answer too: whoever has it is awake. That is safe
        // only because nothing secret is sent. The key of the backend must never be added here.
        "--insecure",
        "--silent",
        "--output",
        "/dev/null",
        "--proto",
        "=http,https",
        "--connect-timeout",
        "4",
        "--max-time",
        "6",
        "--write-out",
        "%{http_code}",
        "--url",
        address,
    ];
    words.map(String::from).to_vec()
}

/// Any answer means that the server is up, also that a key is missing or that there is nothing
/// at this address. The code says it, not how curl ended: a long page is cut off.
fn judge(done: &ExecResult) -> Look {
    let code = std::str::from_utf8(&done.stdout).unwrap_or_default().trim();
    let is_code = code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_digit());
    match code {
        _ if !is_code => Look::Unknown,
        // A proxy that stands in front of a computer that sleeps.
        "000" | "502" | "503" | "504" => Look::Silent,
        _ => Look::Answers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_read_as_people_find_it() {
        for given in [
            "00:00:5e:00:53:af",
            "00:00:5E:00:53:AF",
            "00-00-5e-00-53-af",
            "0000.5e00.53af",
            "00005E0053AF",
        ] {
            let mac = Mac::parse(given).expect(given);
            assert_eq!(mac.to_string(), "00:00:5e:00:53:af");
        }
        for wrong in [
            "",
            ":",
            "00:00:5e:00:53",
            "00:00:5e:00:53:af:01",
            "00:00:5e:00:53:a",
            "00:00:5e:00:53:",
            "00:00:5e-00:53:af",
            "00:00:5e:00:53:ag",
            "+1:00:5e:00:53:af",
            "00:+1:5e:00:53:af",
            " 00:00:5e:00:53:af",
            "00:00:5e:00:53:af\n",
            "0000:5e00:53af",
            "00.00.5e.00.53.af",
            "00005e0053",
            "0\u{e4}005e0053a",
            // Nobody's, and those of many.
            "00:00:00:00:00:00",
            "ff:ff:ff:ff:ff:ff",
            "01:00:5e:00:00:01",
            "33:33:00:00:00:01",
        ] {
            assert_eq!(Mac::parse(wrong), None, "{wrong:?}");
        }
    }

    #[test]
    fn the_packet_has_the_address_sixteen_times() {
        let packet = Mac::parse("00:00:5e:00:53:af").unwrap().packet();
        assert_eq!(packet[..6], [0xff; 6]);
        assert_eq!(packet[6..], [0, 0, 0x5e, 0, 0x53, 0xaf].repeat(16));
    }

    #[test]
    fn curl_is_asked_for_a_short_look_and_nothing_else() {
        let address = "https://[2001:db8::7]:11434/v1";
        let command = command(address);
        // The user's settings for curl could add anything, and only the first word keeps them out.
        assert_eq!(command[..6], ["timeout", "-k", "1", "8", "curl", "-q"]);
        let has = |words: &[&str]| command.windows(words.len()).any(|there| there == words);
        for needed in [
            &["--proto", "=http,https"][..],
            &["--connect-timeout", "4"],
            &["--max-time", "6"],
            &["--output", "/dev/null"],
            &["--write-out", "%{http_code}"],
            &["--globoff"],
            &["--insecure"],
        ] {
            assert!(has(needed), "{needed:?}");
        }
        assert_eq!(command[command.len() - 2..], ["--url", address]);
        // With `--insecure` it goes to whoever is there, so it must not have more to say.
        for secret in [
            "-H",
            "--header",
            "-u",
            "--user",
            "--oauth2-bearer",
            "-K",
            "--config",
        ] {
            assert!(!has(&[secret]), "{secret}");
        }
        // It ends by itself before nobody waits for it any more.
        assert!(Duration::from_secs(8 + 1) < LOOK_TIMEOUT);
    }

    /// The time is not real.
    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn a_helper_that_says_nothing_is_not_waited_for() {
        let place = tempfile::tempdir().unwrap();
        let socket = place.path().join("wake.sock");
        // It takes the question, and that is all.
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let mac = Mac::parse("00:00:5e:00:53:af").unwrap();
        let sent = timeout(3 * HELPER_TIMEOUT, send(&socket, mac)).await;
        assert_eq!(sent, Ok(Err(NotSent::NoHelper)));
    }

    #[test]
    fn any_answer_of_a_server_is_one() {
        let of = |stdout: &str, exit_code| {
            judge(&ExecResult {
                stdout: stdout.into(),
                stderr: Vec::new(),
                exit_code,
            })
        };
        for code in ["200", "204", "301", "401", "403", "404", "405", "500"] {
            assert_eq!(of(code, 0), Look::Answers, "{code}");
        }
        // Too long, so it was cut off.
        assert_eq!(of("200", 28), Look::Answers);
        for code in ["000", "502", "503", "504"] {
            assert_eq!(of(code, 0), Look::Silent, "{code}");
        }
        assert_eq!(of("000", 7), Look::Silent);
        for (text, exit) in [("", 127), ("", 124), ("no such program", 127), ("20", 0)] {
            assert_eq!(of(text, exit), Look::Unknown, "{text}");
        }
    }
}
