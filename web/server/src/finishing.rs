//! Finishing a sign-in that a program on a system has begun, such as
//! `bao login -method=oidc`. The provider sends the browser to an address like
//! `http://localhost:8250/oidc/callback?code=...`, where the program listens:
//! but on the system, and not where the browser is. So the service calls that
//! address there.
//!
//! The address has a code in it that is good for one sign-in. It is in no log,
//! error or `Debug` text, not in the database, and in no command on the system,
//! which others there could read. What the program answers is as untrusted as
//! everything else from a system: it has a largest size and a time limit, and
//! becomes plain text.

use std::collections::BTreeMap;
use std::convert::Infallible;
use std::fmt;
use std::future::pending;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::pin::pin;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper::client::conn::http1;
use hyper::header::{ACCEPT, CONNECTION, CONTENT_ENCODING, CONTENT_TYPE, HOST, LOCATION};
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use tokio::io::DuplexStream;
use tokio::time::{timeout, timeout_at, Instant};
use url::{Host, Url};
use zeroize::Zeroizing;

use crate::agent::{AgentClient, AgentError, ChannelEnd, ExecSpec, Loopback, AGENT_PORT};
use crate::error::ApiError;

/// The longest address that is taken, in bytes.
pub const MAX_ADDRESS: usize = 16 * 1024;
/// The longest text that is given back, in bytes.
pub const MAX_TEXT: usize = 4 * 1024;
/// How much of an answer is read. The text of a page is somewhere behind its
/// styles: OpenBao says why a login failed behind a logo of 43 KB.
const MAX_ANSWER: usize = 96 * 1024;
/// The largest head of an answer, and what waits on its way in each direction.
const MAX_HEAD: usize = 16 * 1024;
/// How long listing the ports may take.
const LISTING_TIMEOUT: Duration = Duration::from_secs(15);
/// How long it may take to reach the program, wherever it is, and for it to
/// answer. It may ask the provider first.
const ANSWER_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the rest of the answer may take after its head. What is there by
/// then will do.
const REST_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the pages wait: `LONGEST_CHANGE` in `static/`.
const PAGE_WAITS: Duration = Duration::from_secs(60);
const _: () = assert!(
    LISTING_TIMEOUT.as_secs() + ANSWER_TIMEOUT.as_secs() + REST_TIMEOUT.as_secs() + 5
        <= PAGE_WAITS.as_secs(),
    "a page may give up before the service does"
);
/// The most output of [`listeners`] that is read: some 700 ports.
const MAX_LISTING: usize = 64 * 1024;

/// The most that one of these holds beside its stream: of the WebSocket a
/// message in two parts and its buffer; both directions of the pipe, a piece on
/// its way, and the head; the answer, as it came, as UTF-8, and its text; the
/// address, as it came, in parts, and in the request and what is written of it.
pub(crate) const HELD: usize =
    2 * 64 * 1024 + 16 * 1024 + 4 * MAX_HEAD + 3 * MAX_ANSWER + 5 * MAX_ADDRESS;

/// Which addresses of the system something listens on, of those that
/// `localhost` can mean.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Reach {
    v4: bool,
    v6: bool,
}

impl Reach {
    /// Where to try it, one after another.
    pub(crate) fn ways(self) -> impl Iterator<Item = Loopback> {
        let ways = [
            self.v4.then_some(Loopback::V4),
            self.v6.then_some(Loopback::V6),
        ];
        ways.into_iter().flatten()
    }
}

/// The ports on which programs on the system wait for a browser, but for the
/// agent's own.
pub async fn listeners(agent: &AgentClient) -> Result<BTreeMap<u16, Reach>, AgentError> {
    // Only what listens: of connections there can be any number. -s, because a
    // system without IPv6 does not have the second file.
    let pattern = ": [0-9A-F]+:[0-9A-F]{4} [0-9A-F]+:0000 0A ";
    let files = ["/proc/net/tcp", "/proc/net/tcp6"];
    let command = [["grep", "-shoE", pattern].as_slice(), files.as_slice()].concat();
    let spec = ExecSpec {
        cmd: command.into_iter().map(String::from).collect(),
        user: "claude".into(),
        working_dir: None,
        env: Vec::new(),
    };
    let listing = timeout(LISTING_TIMEOUT, agent.exec(&spec, MAX_LISTING)).await;
    let listing = listing.unwrap_or(Err(AgentError::TimedOut))?;
    // 1 is that nothing listens, and 2 that a file is missing.
    if !(0..=2).contains(&listing.exit_code) {
        return Err(AgentError::Broken);
    }
    Ok(read_listing(&String::from_utf8_lossy(&listing.stdout)))
}

/// Reads lines of `/proc/net/tcp` and `tcp6`. Whatever makes no sense is left
/// out. An address is in words of 32 bits, each in the byte order of the
/// machine: little-endian on all that Triple-C runs on.
fn read_listing(listing: &str) -> BTreeMap<u16, Reach> {
    let mut found = BTreeMap::<u16, Reach>::new();
    for line in listing.lines() {
        let Some((address, port)) = read_line(line) else {
            continue;
        };
        // `localhost` leads to no other address of 127.0.0.0/8.
        let v4 = |address: Ipv4Addr| address.is_unspecified() || address == Ipv4Addr::LOCALHOST;
        let reach = match (address, address.to_ipv4_mapped()) {
            (_, Some(address)) => Reach {
                v4: v4(address),
                v6: false,
            },
            // Usually that takes IPv4 too. If not, the first try says so.
            (Ipv6Addr::UNSPECIFIED, _) => Reach { v4: true, v6: true },
            (address, _) => Reach {
                v4: false,
                v6: address == Ipv6Addr::LOCALHOST,
            },
        };
        if (reach.v4 || reach.v6) && port != 0 && port != AGENT_PORT {
            let known = found.entry(port).or_default();
            known.v4 |= reach.v4;
            known.v6 |= reach.v6;
        }
    }
    found
}

fn read_line(line: &str) -> Option<(Ipv6Addr, u16)> {
    let mut fields = line.split_ascii_whitespace();
    let (address, port) = fields.nth(1)?.split_once(':')?;
    if fields.nth(1)? != "0A" {
        return None;
    }
    let word = |at: usize| {
        let word = u32::from_str_radix(address.get(at..at + 8)?, 16).ok()?;
        Some(word.to_le_bytes())
    };
    let address = match address.len() {
        8 => Ipv4Addr::from(word(0)?).to_ipv6_mapped(),
        32 => {
            let words = [word(0)?, word(8)?, word(16)?, word(24)?];
            let mut bytes = [0; 16];
            bytes.copy_from_slice(words.as_flattened());
            Ipv6Addr::from(bytes)
        }
        _ => return None,
    };
    Some((address, u16::from_str_radix(port, 16).ok()?))
}

/// Where the provider has sent the browser.
pub struct Address {
    /// As the address has it, with the port if it is not 80.
    host: String,
    /// `None` for `localhost`, which can be both.
    only: Option<Loopback>,
    port: u16,
    /// The path and what follows, with the code.
    target: Zeroizing<String>,
}

impl fmt::Debug for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut address = f.debug_struct("Address");
        address.field("port", &self.port).finish_non_exhaustive()
    }
}

impl Address {
    /// Reads it as a browser does. The error is for people, and quotes nothing.
    pub fn parse(given: &str) -> Result<Address, &'static str> {
        const ELSEWHERE: &str = "this is not the address of a program on a system: it begins with \
                                 http://localhost, http://127.0.0.1 or http://[::1]";
        if given.len() > MAX_ADDRESS {
            return Err("the address is longer than 16 KiB");
        }
        let url = Url::parse(given).map_err(|_| ELSEWHERE)?;
        let only = match url.host() {
            Some(Host::Domain("localhost")) => None,
            Some(Host::Ipv4(Ipv4Addr::LOCALHOST)) => Some(Loopback::V4),
            Some(Host::Ipv6(Ipv6Addr::LOCALHOST)) => Some(Loopback::V6),
            _ => return Err(ELSEWHERE),
        };
        if url.scheme() != "http" {
            return Err(ELSEWHERE);
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err("the address must not have a user name or a password in it");
        }
        let port = match url.port_or_known_default() {
            Some(AGENT_PORT) => return Err("that port is the system's own"),
            Some(port @ 1..) => port,
            _ => return Err("the address has no port that a program can listen on"),
        };
        // What a browser encodes takes three times the room.
        let target = &url[url::Position::BeforePath..url::Position::AfterQuery];
        if target.len() > MAX_ADDRESS {
            return Err("the address is longer than 16 KiB");
        }
        let mut host = url.host_str().ok_or(ELSEWHERE)?.to_owned();
        if port != 80 {
            host = format!("{host}:{port}");
        }
        Ok(Address {
            host,
            only,
            port,
            // Without the fragment, which no browser sends.
            target: Zeroizing::new(target.into()),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Where to try it, one after another, if this is where something listens.
    fn ways(&self, reach: Reach) -> impl Iterator<Item = Loopback> {
        let only = self.only;
        let ways = reach.ways();
        ways.filter(move |way| only.is_none_or(|only| only == *way))
    }
}

/// What the program answered.
#[derive(PartialEq, Eq, Serialize)]
pub struct Answer {
    pub status: u16,
    /// Without tags, and at most [`MAX_TEXT`]. Of what leads elsewhere, only to
    /// which host.
    pub text: String,
}

/// It may repeat the address.
impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut answer = f.debug_struct("Answer");
        answer.field("status", &self.status).finish_non_exhaustive()
    }
}

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// Nobody got the address.
    Agent(AgentError),
    /// Nothing listens where the address leads to.
    NothingListens,
    /// The program that listened was not reached.
    Unreached,
    /// The program has the address, and did not answer in time.
    Silent,
    /// It has the address, and what it answered is no answer to a browser.
    Unreadable,
}

impl Problem {
    /// Whether the program was given the address, and its code may be spent.
    pub fn is_given(self) -> bool {
        matches!(self, Problem::Silent | Problem::Unreadable)
    }
}

impl From<Problem> for ApiError {
    fn from(problem: Problem) -> ApiError {
        match problem {
            Problem::Agent(error) => error.into(),
            Problem::NothingListens => ApiError::Conflict(
                "nothing listens on that port of the system: the program may have ended, or this \
                 is not the system it runs on"
                    .into(),
            ),
            Problem::Unreached => ApiError::Conflict(
                "the program could not be reached, and may have ended meanwhile; start its \
                 sign-in again"
                    .into(),
            ),
            Problem::Silent => ApiError::TooSlow("the program did not answer in time"),
            Problem::Unreadable => ApiError::Unknown("the program's answer cannot be read"),
        }
    }
}

/// Calls the address on the system, once: its code is good for one time.
/// `found` is from [`listeners`].
pub async fn finish(
    agent: &AgentClient,
    address: &Address,
    found: &BTreeMap<u16, Reach>,
) -> Result<Answer, Problem> {
    let reach = found.get(&address.port).copied().unwrap_or_default();
    let mut problem = Problem::NothingListens;
    let until = Instant::now() + ANSWER_TIMEOUT;
    for way in address.ways(reach) {
        let done = call(agent, address, way, until).await;
        // Only then does the program not have it.
        if done != Err(Problem::Unreached) {
            return done;
        }
        problem = Problem::Unreached;
    }
    Err(problem)
}

async fn call(
    agent: &AgentClient,
    address: &Address,
    at: Loopback,
    until: Instant,
) -> Result<Answer, Problem> {
    let channel = timeout_at(until, agent.dial(address.port, at)).await;
    let channel = channel.unwrap_or(Err(AgentError::TimedOut));
    let channel = channel.map_err(Problem::Agent)?;
    let (near, far) = tokio::io::duplex(MAX_HEAD);
    let mut joined = pin!(channel.join(far));
    let mut exchange = pin!(exchange(near, address, until));
    let mut end = None;
    let done = loop {
        tokio::select! {
            biased;
            done = &mut exchange => break done,
            how = &mut joined, if end.is_none() => end = Some(how),
        }
    };
    match (done, end) {
        (Err(_), Some(ChannelEnd::Unreached)) => Err(Problem::Unreached),
        (done, _) => done,
    }
}

/// One request, with nothing of the user's but the address.
async fn exchange(
    pipe: DuplexStream,
    address: &Address,
    until: Instant,
) -> Result<Answer, Problem> {
    let request = Request::get(address.target.as_str())
        .header(HOST, &address.host)
        .header(ACCEPT, "text/html, text/plain, */*;q=0.1")
        .header(CONNECTION, "close")
        .body(Empty::<Bytes>::new())
        .map_err(|_| Problem::Unreadable)?;
    let (mut sender, connection) = http1::Builder::new()
        .max_buf_size(MAX_HEAD)
        .handshake(TokioIo::new(pipe))
        .await
        .map_err(|_| Problem::Unreadable)?;
    let answer = async {
        let head = timeout_at(until, sender.send_request(request)).await;
        let head = head.map_err(|_| Problem::Silent)?;
        Ok(read(head.map_err(|_| Problem::Unreadable)?).await)
    };
    // The connection moves the bytes. It may end before all are read.
    let connection = async {
        let _ = connection.await;
        pending::<Infallible>().await
    };
    tokio::select! {
        biased;
        answer = answer => answer,
        never = connection => match never {},
    }
}

async fn read(answer: Response<Incoming>) -> Answer {
    let status = answer.status().as_u16();
    let header = |name| {
        let value = answer.headers().get(name);
        value.map(|value| value.to_str().unwrap_or_default())
    };
    if answer.status().is_redirection() {
        let to = header(LOCATION).and_then(|to| Url::parse(to).ok());
        let host = to.as_ref().and_then(Url::host_str).unwrap_or_default();
        let text = match host {
            "" => String::new(),
            // That can be longer than any host there is.
            host => cut(format!("It leads on to {host}.")),
        };
        return Answer { status, text };
    }
    let is_packed = header(CONTENT_ENCODING).is_some_and(|how| how != "identity");
    let kind = header(CONTENT_TYPE).unwrap_or("text/").to_ascii_lowercase();
    let is_text = ["text/", "application/json", "application/xhtml+xml"];
    let is_text = is_text.iter().any(|text| kind.starts_with(text));
    // Without a type it may be HTML.
    let has_tags = kind == "text/" || kind.contains("html");
    let mut text = String::new();
    if is_text && !is_packed {
        let body = as_utf8(&read_body(answer).await);
        text = match has_tags {
            true => plain_text(&body),
            false => tidy(&body),
        };
    }
    Answer { status, text }
}

/// As much of the body as is wanted and comes in time.
async fn read_body(answer: Response<Incoming>) -> Vec<u8> {
    let until = Instant::now() + REST_TIMEOUT;
    let mut body = pin!(answer.into_body());
    // Copied, since each of many tiny pieces would keep a whole buffer.
    let mut received = Vec::with_capacity(MAX_ANSWER);
    while received.len() < MAX_ANSWER {
        let Ok(Some(Ok(frame))) = timeout_at(until, body.frame()).await else {
            break;
        };
        let data = frame.data_ref().map_or(&[][..], |data| data);
        let room = MAX_ANSWER - received.len();
        received.extend_from_slice(&data[..data.len().min(room)]);
    }
    received
}

/// As `String::from_utf8_lossy`, but never longer than what is given.
fn as_utf8(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            text.push('?');
        }
    }
    text
}

/// Elements whose content is not for reading.
const NOT_READ: [&str; 4] = ["script", "style", "svg", "template"];
/// Elements within a line.
const IN_LINE: [&str; 10] = [
    "a", "abbr", "b", "code", "em", "font", "i", "small", "span", "strong",
];

/// What people would read of a page. It is not HTML any more, but may look like
/// it, and may only be shown as text.
fn plain_text(page: &str) -> String {
    let mut text = String::with_capacity(page.len());
    let mut rest = page;
    while let Some(at) = rest.find('<') {
        unescape(&rest[..at], &mut text);
        rest = &rest[at..];
        if rest.starts_with("<!--") {
            rest = rest.split_once("-->").map_or("", |(_, rest)| rest);
            continue;
        }
        let name = rest[1..].trim_start_matches('/');
        if !name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '!' || c == '?') {
            text.push('<');
            rest = &rest[1..];
            continue;
        }
        let end = name.find(|c: char| !c.is_ascii_alphanumeric());
        let name = name[..end.unwrap_or(name.len())].to_ascii_lowercase();
        let is_end = rest.starts_with("</");
        let tag = rest;
        rest = after_tag(rest);
        // In HTML only an element of SVG can.
        let closes_itself = name == "svg" && tag[..tag.len() - rest.len()].ends_with("/>");
        if !IN_LINE.contains(&&*name) {
            text.push('\n');
        }
        if !is_end && !closes_itself && NOT_READ.contains(&&*name) {
            rest = after_element(rest, &name);
        }
    }
    unescape(rest, &mut text);
    tidy(&text)
}

/// What follows the tag at the beginning. A `>` in quotes does not end it.
fn after_tag(tag: &str) -> &str {
    let mut quote = None;
    for (at, byte) in tag.bytes().enumerate() {
        match (quote, byte) {
            (None, b'>') => return &tag[at + 1..],
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if open == byte => quote = None,
            _ => {}
        }
    }
    ""
}

/// What begins with the end tag of the element.
fn after_element<'a>(content: &'a str, name: &str) -> &'a str {
    let is_end = |at: &usize| {
        let tag = content.as_bytes()[*at..].strip_prefix(b"</");
        tag.and_then(|tag| tag.get(..name.len()))
            .is_some_and(|tag| tag.eq_ignore_ascii_case(name.as_bytes()))
    };
    let end = (0..content.len()).find(is_end);
    end.map_or("", |at| &content[at..])
}

fn unescape(mut from: &str, to: &mut String) {
    while let Some(at) = from.find('&') {
        to.push_str(&from[..at]);
        from = &from[at + 1..];
        let end = from.bytes().take(10).position(|byte| byte == b';');
        match end.and_then(|end| Some((character(&from[..end])?, end))) {
            Some((character, end)) => {
                to.push(character);
                from = &from[end + 1..];
            }
            None => to.push('&'),
        }
    }
    to.push_str(from);
}

fn character(entity: &str) -> Option<char> {
    Some(match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        _ => {
            let number = entity.strip_prefix('#')?;
            let number = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            char::from_u32(number.ok()?)?
        }
    })
}

/// One space or line end at a time, and nothing that nobody sees or that turns
/// the text around.
fn tidy(text: &str) -> String {
    let is_hidden = |c: char| {
        let is_format = matches!(c, '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}' | '\u{e0000}'..='\u{e0fff}');
        // Letters and marks that have no look of their own.
        let is_blank = matches!(c, '\u{34f}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{2800}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{ffa0}');
        is_format || is_blank || (c.is_control() && !c.is_whitespace())
    };
    let mut tidied = String::with_capacity(MAX_TEXT);
    let lines = text.lines().map(|line| line.split_whitespace());
    'text: for line in lines {
        let mut before = "\n";
        for word in line.filter(|word| !word.chars().all(is_hidden)) {
            if !tidied.is_empty() {
                tidied.push_str(before);
            }
            before = " ";
            for c in word.chars().filter(|c| !is_hidden(*c)) {
                tidied.push(c);
                if tidied.len() >= MAX_TEXT {
                    break 'text;
                }
            }
        }
    }
    cut(tidied)
}

fn cut(mut text: String) -> String {
    text.truncate(text.floor_char_boundary(MAX_TEXT));
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const V4: Reach = Reach {
        v4: true,
        v6: false,
    };
    const V6: Reach = Reach {
        v4: false,
        v6: true,
    };
    const BOTH: Reach = Reach { v4: true, v6: true };

    /// Lines of a workspace: `bao login`, `claude auth login`, Docker's name
    /// server on another address, a Node.js program at `::1`, and connections.
    #[test]
    fn listeners_are_read_as_the_kernel_writes_them() {
        let listing = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:203A 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 61 2 0 100 0 0 10 0
   1: 0B00007F:B311 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 62 1 0 100 0 0 10 0
   2: 0100007F:8A55 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 63 1 0 100 0 0 10 0
   3: 0100007F:203B 0100007F:2008 01 00000000:00000000 02:00000AF0 00000000  1000        0 64 2 0 20 4 30 10 -1
   4: 00000000:BB1C 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 65 1 0 100 0 0 10 0
   5: 0202A8C0:0050 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 66 1 0 100 0 0 10 0
: 00000000000000000000000001000000:A199 00000000000000000000000000000000:0000 0A
: 00000000000000000000000001000000:203A 00000000000000000000000000000000:0000 0A
: 00000000000000000000000000000000:0BB8 00000000000000000000000000000000:0000 0A
: 0000000000000000FFFF00000100007F:0BB9 00000000000000000000000000000000:0000 0A
: 000080FE000000000000000001000000:0BBA 00000000000000000000000000000000:0000 0A
: 00000000:0BBB 00000000:0000 0A
";
        let found = read_listing(listing);
        let expected = [
            (3000, BOTH),
            (3001, V4),
            (3003, V4),
            (8250, BOTH),
            (35413, V4),
            (41369, V6),
        ];
        assert_eq!(found, BTreeMap::from(expected));
    }

    #[test]
    fn lines_that_make_no_sense_are_left_out() {
        for line in [
            "",
            ":",
            ": 0100007F 00000000:0000 0A",
            ": 0100007F:203A 00000000:0000",
            ": 0100007F:FFFFF 00000000:0000 0A",
            ": 0100007F:0000 00000000:0000 0A",
            ": 0100007G:203A 00000000:0000 0A",
            ": 01000:203A 00000000:0000 0A",
            ": 0100é07F:203A 00000000:0000 0A",
            ": \u{fffd}\u{fffd}é:203A 00000000:0000 0A",
        ] {
            assert_eq!(read_listing(line), BTreeMap::new(), "{line:?}");
        }
    }

    #[test]
    fn an_address_is_read_as_a_browser_reads_it() {
        for (given, host, only, port, target) in [
            (
                "http://localhost:8250/oidc/callback?code=a%20b&state=c",
                "localhost:8250",
                None,
                8250,
                "/oidc/callback?code=a%20b&state=c",
            ),
            (" http://LOCALHOST/#x\n", "localhost", None, 80, "/"),
            (
                "http://127.0.0.1:80?a=\"b c\"#d?e",
                "127.0.0.1",
                Some(Loopback::V4),
                80,
                "/?a=%22b%20c%22",
            ),
            (
                "http://[::1]:1/a/../b\r\nX: y",
                "[::1]:1",
                Some(Loopback::V6),
                1,
                "/bX:%20y",
            ),
        ] {
            let address = Address::parse(given).unwrap();
            assert_eq!(address.host, host);
            assert_eq!((address.only, address.port), (only, port), "{given}");
            assert_eq!(*address.target, target);
            assert!(address.target.parse::<hyper::Uri>().is_ok(), "{given}");
        }
        let all: String = (' '..='~').collect();
        for given in [format!("/{all}"), format!("/?{all}"), "/é?é".into()] {
            let address = Address::parse(&format!("http://localhost{given}")).unwrap();
            assert!(address.target.parse::<hyper::Uri>().is_ok(), "{given}");
        }
    }

    #[test]
    fn an_address_of_anything_else_is_refused_and_not_repeated() {
        let long = format!("http://localhost/{}", "s3cret".repeat(3000));
        for given in [
            "",
            "s3cret",
            "/oidc/callback?code=s3cret",
            "localhost:8250/s3cret",
            "https://localhost:8250/s3cret",
            "ftp://localhost/s3cret",
            "javascript:s3cret",
            "http://s3cret/",
            "http://s3cret.example.com/",
            "http://localhost.example.com/s3cret",
            "http://localhost./s3cret",
            "http://192.0.2.1/s3cret",
            "http://127.0.0.2/s3cret",
            "http://0.0.0.0/s3cret",
            "http://[::]/s3cret",
            "http://[::ffff:127.0.0.1]/s3cret",
            "http://localhost@s3cret/",
            "http://s3cret@localhost/",
            "http://:s3cret@localhost/",
            "http://localhost:0/s3cret",
            "http://localhost:99999/s3cret",
            "http://localhost:47900/v1/health?s3cret",
            &long,
        ] {
            let refused = Address::parse(given).unwrap_err();
            assert!(!refused.contains("s3cret"), "{given}");
        }
        let longest = format!("http://localhost/{}", "x".repeat(MAX_ADDRESS - 17));
        assert_eq!(longest.len(), MAX_ADDRESS);
        assert!(Address::parse(&longest).is_ok());
        assert!(Address::parse(&(longest + "x")).is_err());
        // What is sent of it can be three times as long.
        let quotes = format!("http://localhost/{}", "\"".repeat(MAX_ADDRESS / 2));
        assert!(Address::parse(&quotes).is_err());
    }

    #[test]
    fn neither_the_address_nor_the_answer_is_shown_for_debugging() {
        let address = Address::parse("http://localhost:8250/s3cret?code=s3cret").unwrap();
        let answer = Answer {
            status: 200,
            text: "s3cret".into(),
        };
        let shown = format!("{address:?} {address:#?} {answer:?} {answer:#?}");
        assert!(shown.contains("8250") && shown.contains("200"), "{shown}");
        assert!(!shown.contains("s3cret"), "{shown}");
    }

    #[test]
    fn each_address_is_tried_only_where_it_leads_to() {
        let ways = |given: &str, reach| -> Vec<Loopback> {
            Address::parse(given).unwrap().ways(reach).collect()
        };
        use Loopback::{V4 as Four, V6 as Six};
        assert_eq!(ways("http://localhost/", BOTH), [Four, Six]);
        assert_eq!(ways("http://localhost/", V6), [Six]);
        assert_eq!(ways("http://127.0.0.1/", BOTH), [Four]);
        assert_eq!(ways("http://127.0.0.1/", V6), []);
        assert_eq!(ways("http://[::1]/", BOTH), [Six]);
        assert_eq!(ways("http://[::1]/", V4), []);
        assert_eq!(ways("http://localhost/", Reach::default()), []);
    }

    #[test]
    fn a_page_becomes_what_people_read_of_it() {
        for (page, text) in [
            ("Invalid state parameter", "Invalid state parameter"),
            (
                "<!DOCTYPE html><html><head><title>OpenBao</title><style>p > a { x: '</p>' }\n\
                 </style><SCRIPT>if (a<b) run('s3cret')</SCRIPT ></head>\n<body><!-- <p>no</p> -->\
                 <svg><path d='1'/><text>no</text></svg><p title=\"a>b\">Signed <b>in</b>.</p>\
                 <p>You can\n  close   this.<br/>Bye</p></body></html>",
                "OpenBao\nSigned in.\nYou can\nclose this.\nBye",
            ),
            ("1 < 2 && 3 > 2 <3", "1 < 2 && 3 > 2 <3"),
            (
                "&lt;b&gt; &amp;lt; &quot;&#39;&#x41;&nbsp;x &no; &#0; &#xD800; &",
                "<b> &lt; \"'A x &no; &#xD800; &",
            ),
            ("a\u{202e}b\u{200b}c\u{1b}[1m\u{9b}d\0\u{feff}", "abc[1md"),
            ("<svg width=1/><p>Login failed", "Login failed"),
            // In HTML nothing else closes itself, whatever it looks like.
            ("<script/>code()</script>Signed in", "Signed in"),
            ("<style a=b/>p {}</style>Signed in", "Signed in"),
            ("a\u{e0041}\u{fff9}\u{3164}\u{115f}\u{34f}\u{2800}b", "ab"),
            ("<script>never ends", ""),
            ("a<!-- never ends", "a"),
            ("a<b title='never ends>", "a"),
            ("", ""),
        ] {
            assert_eq!(plain_text(page), text, "{page}");
        }
    }

    /// It must take no time to speak of, and no more memory than is counted.
    #[test]
    fn whatever_a_page_is_made_of_its_text_is_short_and_soon_there() {
        for piece in [
            "é",
            "<",
            "&",
            "<p>",
            "<script>",
            "</",
            "<!--",
            "&#1",
            "\n",
            " a",
            "<a '",
            "\u{202e}",
            "<svg></svg>",
            "\u{fffd}",
        ] {
            let page = piece.repeat(MAX_ANSWER / piece.len());
            let start = std::time::Instant::now();
            let text = plain_text(&page);
            assert!(text.len() <= MAX_TEXT, "{piece:?}: {}", text.len());
            assert!(start.elapsed() < Duration::from_secs(2), "{piece:?}");
        }
    }

    #[test]
    fn what_is_no_utf8_is_marked_and_does_not_grow() {
        assert_eq!(as_utf8("aé".as_bytes()), "aé");
        assert_eq!(as_utf8(b"a\xffb\xc3"), "a?b?");
        assert_eq!(as_utf8(&[0xff; 100]).capacity(), 100);
    }

    #[test]
    fn what_goes_wrong_is_said_without_what_was_sent() {
        for (problem, status) in [
            (Problem::NothingListens, 409),
            (Problem::Unreached, 409),
            (Problem::Silent, 504),
            (Problem::Unreadable, 502),
            (Problem::Agent(AgentError::NotConnected), 503),
        ] {
            use axum::response::IntoResponse;
            let response = ApiError::from(problem).into_response();
            assert_eq!(response.status(), status, "{problem:?}");
        }
    }
}
