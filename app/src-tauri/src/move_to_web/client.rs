//! What the app says to the web service, and what it takes from it.
//!
//! The person pastes one line, `https://HOST/move#CODE`. The code is good for
//! one copy into one system of theirs; the service gives a pass for it, which
//! reaches that copy and nothing else. Both are [`Secret`]: they go into the
//! `Authorization` header and nowhere else, never into an error, the log or
//! back to the page.
//!
//! **Whatever answers may be a stranger**: a proxy on the way, or a service that
//! somebody was talked into. So only https is spoken, with the certificates that
//! this computer trusts (its own store too, where a company puts its own); no
//! redirect is followed, since the pass would go along; each answer has a
//! largest size and a time; and of its texts none gets into a sentence of ours.

use std::collections::BTreeMap;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::Mutex;
use tokio::time::Instant;
use url::Url;
use zeroize::Zeroizing;

use super::copying::{Bundle, Piece};
use super::plan::Announced;
use super::rules;

const CODE: &str = "tcwc_";
const PASS: &str = "tcwp_";
/// What follows the prefix of both.
const RANDOM: usize = 43;
const MOST_LINE: usize = 2_000;
/// It is kept in the keychain, where Windows has little room.
const MOST_ADDRESS: usize = 300;
/// The longest answer is a list of things, below 64 KiB.
const MOST_ANSWER: usize = 1 << 20;
/// The service asks the system meanwhile, which can take a minute.
const ANSWER: Duration = Duration::from_secs(90);
/// The service gives a body 30 seconds, and the system some more.
const PIECE: Duration = Duration::from_secs(60);
const CONNECT: Duration = Duration::from_secs(15);
/// A service that does not say how fast it may go takes 600 requests a minute.
const PACE: u64 = 105;
/// Whatever else one says is taken for one of these.
const PACES: RangeInclusive<u64> = 20..=1_000;
/// Whoever says that we should wait longer is asked again all the same.
const MOST_WAIT: Duration = Duration::from_secs(15 * 60);

/// A code or a pass.
#[derive(Clone)]
pub struct Secret(Zeroizing<String>);

impl Secret {
    fn parse(prefix: &str, text: &str) -> Option<Secret> {
        let random = text.strip_prefix(prefix)?;
        let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
        (random.len() == RANDOM && random.bytes().all(is_plain))
            .then(|| Secret(Zeroizing::new(text.to_string())))
    }

    pub fn pass(text: &str) -> Option<Secret> {
        Self::parse(PASS, text)
    }

    /// For the keychain, and the header of a request.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// Where the service is. Only ever what the person has pasted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Address(Url);

impl Address {
    /// Without what is behind `#`, and without `move`. A tunnel to this computer
    /// is no exception from https, but for our own tests.
    fn of(url: &Url) -> Option<Address> {
        let is_here = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
        let is_safe = url.scheme() == "https" || (cfg!(test) && url.scheme() == "http" && is_here);
        let is_plain = url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.host_str().is_some_and(|host| !host.is_empty());
        let folder = url.path().strip_suffix("move")?;
        if !is_safe || !is_plain || !folder.ends_with('/') {
            return None;
        }
        let mut base = url.clone();
        base.set_fragment(None);
        base.set_path(folder);
        (base.as_str().len() <= MOST_ADDRESS).then_some(Address(base))
    }

    /// As it was kept.
    pub fn parse(text: &str) -> Option<Address> {
        Self::of(&Url::parse(&format!("{text}move")).ok()?)
    }

    /// To be kept, and to be opened at the end.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Name, port if it is an unusual one, and the folder: below one name can be
    /// services of several people. Letters of other alphabets are `xn--…` or
    /// `%…`, so that none of them passes for another.
    pub fn host(&self) -> String {
        let host = self.0.host_str().unwrap_or_default();
        let folder = self.0.path().trim_end_matches('/');
        match self.0.port() {
            Some(port) => format!("{host}:{port}{folder}"),
            None => format!("{host}{folder}"),
        }
    }
}

/// Why a line cannot be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadLine {
    /// Something else than address and code.
    Other,
    /// The address is right, but nothing or something else is behind it.
    NoCode,
    NotSafe,
}

pub fn read_line(line: &str) -> Result<(Address, Secret), BadLine> {
    let line = line.trim();
    if line.is_empty() || line.len() > MOST_LINE || line.contains(char::is_whitespace) {
        return Err(BadLine::Other);
    }
    let url = Url::parse(line).map_err(|_| BadLine::Other)?;
    let Some(address) = Address::of(&url) else {
        return Err(match url.scheme() {
            "http" => BadLine::NotSafe,
            _ => BadLine::Other,
        });
    };
    let code = url
        .fragment()
        .and_then(|code| Secret::parse(CODE, code))
        .ok_or(BadLine::NoCode)?;
    Ok((address, code))
}

/// What came instead of what was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// Nobody was reached, so nothing was sent.
    NoConnection,
    /// The line broke, and nobody knows what arrived.
    Broke,
    Slow,
    /// The certificate is not one that this computer trusts.
    Certificate,
    /// It sends us to another address.
    Elsewhere,
    /// The code or the pass is good for nothing, or not any more.
    NotLetIn,
    /// With a `code` of the service. Without one it may be a proxy that speaks.
    Said(Box<Said>),
    /// Something that is no answer of the service.
    Strange,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Said {
    pub status: u16,
    pub code: Option<String>,
    pub wait: Option<Duration>,
    pub received: Option<u64>,
    pub needed: Option<u64>,
    pub free: Option<u64>,
    /// Where there is no room: only for a copy with files of the project.
    pub disk: Option<Disk>,
    /// A word of the program in the system.
    pub reason: Option<String>,
    /// A text of the system: a stranger's, cut and cleaned.
    pub why: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Disk {
    Home,
    Workspace,
    #[serde(other)]
    Other,
}

impl Refusal {
    pub fn code(&self) -> Option<&str> {
        match self {
            Refusal::Said(said) => said.code.as_deref(),
            _ => None,
        }
    }

    pub fn status(&self) -> Option<u16> {
        match self {
            Refusal::Said(said) => Some(said.status),
            _ => None,
        }
    }
}

/// A code as the service has them. What is none could be a whole line for the
/// log, so nothing of it is kept.
pub fn word(text: &str) -> String {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_';
    match text.len() {
        1..=40 if text.bytes().all(is_plain) => text.to_string(),
        _ => "unknown".to_string(),
    }
}

/// For the log: only what we know ourselves, or a word.
impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refusal::Said(said) => {
                let code = said.code.as_deref().unwrap_or("no code");
                write!(f, "status {}, {}", said.status, code)
            }
            other => write!(f, "{other:?}"),
        }
    }
}

/// What the service calls the copy, and whose it is.
#[derive(Debug, Clone, Deserialize)]
pub struct About {
    pub id: String,
    pub system: Named,
    #[serde(default)]
    pub account: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Named {
    pub name: String,
}

#[derive(Deserialize)]
struct Started {
    #[serde(flatten)]
    about: About,
    pass: String,
}

/// How far the copy is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Shown {
    /// None: the system knows nothing of it, or no longer.
    pub files: Option<u64>,
    /// How many bundles are unpacked.
    #[serde(default)]
    pub unpacked: u32,
    pub work: Option<Work>,
    pub failure: Option<Failure>,
    #[serde(default)]
    pub is_placing: bool,
    pub placed: Option<Placed>,
    pub back: Option<serde::de::IgnoredAny>,
    /// Why nothing goes on just now.
    pub trouble: Option<Trouble>,
    /// How much of its work it has done: a number that grows, and nobody knows how far.
    pub steps: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Work {
    Unpack,
    Place,
    TakeBack,
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Failure {
    pub work: Work,
    pub error: String,
    pub why: Option<String>,
    pub needed: Option<u64>,
    pub free: Option<u64>,
    pub disk: Option<Disk>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Trouble {
    pub code: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Placed {
    #[serde(default)]
    pub files: u64,
    #[serde(default)]
    pub bytes: u64,
    /// By kind and by what became of it.
    #[serde(default)]
    pub counts: BTreeMap<String, BTreeMap<String, u64>>,
}

/// What there is in the system before.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct Room {
    pub free: Option<u64>,
    /// Of the disk that the project is on.
    pub workspace_free: Option<u64>,
    pub conversations: Option<u64>,
    #[serde(default)]
    pub memory: bool,
    #[serde(default)]
    pub formats: Vec<u32>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Items {
    pub items: Vec<Item>,
    pub next: Option<u32>,
}

/// What became of one thing. Its texts are a stranger's.
#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub kind: String,
    pub name: String,
    pub status: String,
    pub why: Option<String>,
    pub to: Option<String>,
    pub pointer: Option<bool>,
    pub about: Option<Told>,
    /// The rest is only of folders and files of the project.
    pub files: Option<u64>,
    pub bytes: Option<u64>,
    pub links: Option<u64>,
    pub repositories: Option<u64>,
    /// The files came without the history.
    pub history: Option<Lost>,
    /// What is other in the system than it was here.
    #[serde(default)]
    pub differs: Vec<Differs>,
    pub differs_more: Option<u64>,
    /// Changed files that nobody could count.
    pub filtered: Option<u64>,
}

/// The first repository of a folder whose history could not be put in its place.
#[derive(Debug, Clone, Deserialize)]
pub struct Lost {
    pub repository: String,
    /// `index`, `replace`, `git`, `memory`, `time` or `no-repository`.
    pub why: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Differs {
    pub repository: String,
    pub what: Vec<String>,
}

/// Of a conversation.
#[derive(Debug, Clone, Deserialize)]
pub struct Told {
    pub title: Option<String>,
}

#[derive(Deserialize)]
struct Received {
    received: u64,
    /// So many milliseconds are to be between two requests.
    pace: Option<u64>,
    #[serde(default)]
    typing: bool,
    at_once: Option<u32>,
}

/// The milliseconds that are kept between two requests, for what the service says.
pub(super) fn pace_of(said: Option<u64>) -> u64 {
    said.unwrap_or(PACE).clamp(*PACES.start(), *PACES.end())
}

/// How much of a bundle is there.
#[derive(Debug, Clone, Copy)]
pub struct There {
    pub received: u64,
    /// Somebody types in the same system, and feels it if the line is full.
    pub is_typing: bool,
    /// Two pieces may be on their way.
    pub takes_two: bool,
}

#[derive(Deserialize)]
struct Looked {
    places: Vec<Option<u32>>,
}

pub struct Client {
    http: reqwest::Client,
    address: Address,
    secret: Secret,
    /// When the next request may go.
    next: Mutex<Instant>,
    /// Milliseconds from one to the next.
    pace: AtomicU64,
}

fn http() -> Result<reqwest::Client, Refusal> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .https_only(!cfg!(test))
        .connect_timeout(CONNECT)
        .user_agent("triple-c")
        .build()
        .map_err(|_| Refusal::NoConnection)
}

impl Client {
    pub fn new(address: Address, pass: Secret) -> Result<Client, Refusal> {
        Ok(Client {
            http: http()?,
            address,
            secret: pass,
            next: Mutex::new(Instant::now()),
            pace: AtomicU64::new(PACE),
        })
    }

    pub fn pass(&self) -> &Secret {
        &self.secret
    }

    /// Uses the code. **If no answer comes, it may be used up all the same.**
    pub async fn sign_in(address: Address, code: Secret) -> Result<(Client, About), Refusal> {
        let mut client = Client::new(address, code)?;
        // A code with a body is refused.
        let request = client.request(Method::POST, "").timeout(ANSWER);
        let started: Started = read(client.send(request).await?).await?;
        client.secret = Secret::pass(&started.pass).ok_or(Refusal::Strange)?;
        let mut about = started.about;
        if !rules::is_id(&about.id) {
            return Err(Refusal::Strange);
        }
        about.system.name = rules::shown(&about.system.name, 100);
        about.account = rules::shown(&about.account, 200);
        Ok((client, about))
    }

    pub async fn show(&self) -> Result<Shown, Refusal> {
        self.ask(self.request(Method::GET, "").timeout(ANSWER))
            .await
    }

    pub async fn room(&self) -> Result<Room, Refusal> {
        self.ask(self.request(Method::GET, "/system").timeout(ANSWER))
            .await
    }

    pub async fn plan(
        &self,
        project: &str,
        size: Announced,
        memory: &str,
    ) -> Result<Shown, Refusal> {
        let mut plan = json!({
            "format": rules::FORMAT,
            "project": project,
            "files": size.files,
            "bytes": size.bytes,
            "memory": memory,
        });
        if let Some(more) = size.of_project {
            plan["format"] = rules::FORMAT_OF_FILES.into();
            plan["workspace_files"] = more.files.into();
            plan["workspace_bytes"] = more.bytes.into();
            plan["largest"] = more.largest.into();
        }
        let request = self.request(Method::PUT, "/plan").json(&plan);
        self.ask(request.timeout(ANSWER)).await
    }

    /// For each of these names in `/workspace` how many are in the way before one is free, and
    /// None if none is. It changes nothing.
    pub async fn look(&self, names: &[&str]) -> Result<Vec<Option<u32>>, Refusal> {
        let request = self.request(Method::POST, "/look");
        let request = request.json(&json!({ "names": names })).timeout(ANSWER);
        let looked: Looked = self.ask(request).await?;
        match looked.places.len() == names.len() {
            true => Ok(looked.places),
            false => Err(Refusal::Strange),
        }
    }

    /// Says how much of the bundle is there already.
    pub async fn announce(&self, bundle: &Bundle) -> Result<There, Refusal> {
        let path = format!("/bundles/{}", bundle.number);
        let about = json!({ "size": bundle.size, "sha256": bundle.sha256 });
        let request = self.request(Method::POST, &path).json(&about);
        Ok(self.there(self.ask(request.timeout(ANSWER)).await?))
    }

    /// Says how much of the bundle is there then, without a gap. `is_ahead`: the piece in
    /// front of it is still on its way.
    pub async fn piece(
        &self,
        bundle: &Bundle,
        offset: u64,
        piece: Piece,
        is_ahead: bool,
    ) -> Result<There, Refusal> {
        let path = format!("/bundles/{}/{offset}", bundle.number);
        let sums = [
            ("bundle", bundle.sha256.as_str()),
            ("sha256", piece.sha256.as_str()),
        ];
        let ahead: &[_] = if is_ahead { &[("ahead", "yes")] } else { &[] };
        let request = self
            .request(Method::PUT, &path)
            .query(&sums)
            .query(ahead)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(piece.data);
        Ok(self.there(self.ask(request.timeout(PIECE)).await?))
    }

    fn there(&self, said: Received) -> There {
        self.pace.store(pace_of(said.pace), Ordering::Relaxed);
        There {
            received: said.received,
            is_typing: said.typing,
            // A service that does not say so takes one after another.
            takes_two: said.at_once.is_some_and(|count| count >= 2),
        }
    }

    pub async fn unpack(&self, number: u32) -> Result<Shown, Refusal> {
        let path = format!("/bundles/{number}/unpack");
        self.ask(self.request(Method::POST, &path).timeout(ANSWER))
            .await
    }

    pub async fn place(&self, bundles: u32) -> Result<Shown, Refusal> {
        let whole = json!({ "bundles": bundles });
        let request = self.request(Method::POST, "/place").json(&whole);
        self.ask(request.timeout(ANSWER)).await
    }

    pub async fn items(&self, from: u32) -> Result<Items, Refusal> {
        let request = self.request(Method::GET, "/items").query(&[("from", from)]);
        self.ask(request.timeout(ANSWER)).await
    }

    pub async fn finish(&self) -> Result<(), Refusal> {
        let request = self.request(Method::POST, "/finish").timeout(ANSWER);
        self.send(request).await.map(drop)
    }

    pub async fn cancel(&self) -> Result<(), Refusal> {
        let request = self.request(Method::DELETE, "").timeout(ANSWER);
        self.send(request).await.map(drop)
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        let url = format!("{}api/move{path}", self.address.as_str());
        let mut bearer = reqwest::header::HeaderValue::from_str(&Zeroizing::new(format!(
            "Bearer {}",
            self.secret.expose()
        )))
        .expect("a secret has only plain letters");
        bearer.set_sensitive(true);
        self.http.request(method, url).header(AUTHORIZATION, bearer)
    }

    async fn ask<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, Refusal> {
        read(self.send(request).await?).await
    }

    /// Gives an answer only if it is a good one.
    async fn send(&self, request: RequestBuilder) -> Result<reqwest::Response, Refusal> {
        {
            let mut next = self.next.lock().await;
            tokio::time::sleep_until(*next).await;
            let pace = self.pace.load(Ordering::Relaxed);
            *next = Instant::now() + Duration::from_millis(pace);
        }
        let answer = request.send().await.map_err(broken)?;
        let status = answer.status();
        if status.is_success() {
            return Ok(answer);
        }
        if status.is_redirection() {
            return Err(Refusal::Elsewhere);
        }
        let wait = answer
            .headers()
            .get(RETRY_AFTER)
            .and_then(|wait| how_long(wait.to_str().ok()?));
        let mut said = Said {
            status: status.as_u16(),
            wait,
            ..Said::default()
        };
        // A proxy answers with a page: then the status is all there is.
        if let Ok(more) = read::<More>(answer).await {
            // Only this ends anything. Every other 401 is somebody's on the way who
            // wants a sign-in for itself, and its words say nothing about the copy.
            if status == StatusCode::UNAUTHORIZED {
                return Err(match more.code.as_deref() {
                    Some(PASS_ENDED) => Refusal::NotLetIn,
                    _ => Refusal::Said(Box::new(said)),
                });
            }
            said.code = more.code.map(|code| word(&code));
            said.received = more.received;
            said.needed = more.needed;
            said.free = more.free;
            said.disk = more.disk;
            said.reason = more.reason.map(|reason| word(&reason));
            said.why = more.why.map(|why| rules::shown(&why, 300));
        }
        Err(Refusal::Said(Box::new(said)))
    }
}

/// The word of the service for a code or a pass that is good for nothing.
const PASS_ENDED: &str = "copy_pass_ended";

/// Whoever names a year is asked again before.
fn how_long(retry_after: &str) -> Option<Duration> {
    let seconds = retry_after.parse().ok()?;
    Some(Duration::from_secs(seconds).min(MOST_WAIT))
}

#[derive(Deserialize)]
struct More {
    code: Option<String>,
    received: Option<u64>,
    needed: Option<u64>,
    free: Option<u64>,
    disk: Option<Disk>,
    reason: Option<String>,
    why: Option<String>,
}

async fn read<T: DeserializeOwned>(mut answer: reqwest::Response) -> Result<T, Refusal> {
    let mut data = Vec::new();
    while let Some(more) = answer.chunk().await.map_err(broken)? {
        if data.len() + more.len() > MOST_ANSWER {
            return Err(Refusal::Strange);
        }
        data.extend_from_slice(&more);
    }
    serde_json::from_slice(&data).map_err(|_| Refusal::Strange)
}

/// The text of such an error names the address, so none of it is kept.
fn broken(error: reqwest::Error) -> Refusal {
    // Nor is it looked at: the name of a host can have any word in it.
    let error = error.without_url();
    if error.is_timeout() {
        return match error.is_connect() {
            true => Refusal::NoConnection,
            false => Refusal::Slow,
        };
    }
    let mut cause: Option<&dyn std::error::Error> = Some(&error);
    while let Some(one) = cause {
        // That of rustls, whose types this crate does not have.
        if one.to_string().contains("certificate") {
            return Refusal::Certificate;
        }
        cause = one.source();
    }
    match error.is_connect() {
        true => Refusal::NoConnection,
        false => Refusal::Broke,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nobody_makes_us_wait_for_a_year() {
        assert_eq!(how_long("7"), Some(Duration::from_secs(7)));
        assert_eq!(how_long("31536000"), Some(MOST_WAIT));
        assert_eq!(how_long("Fri, 31 Dec 1999 23:59:59 GMT"), None);
    }
}
