//! A speech container inside the test process, as `stt-container/server.py` is one. It
//! takes only what that takes, and says so when it is asked what it heard.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpSocket, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use super::machine::until;

/// One recording that arrived whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub language: Option<String>,
    pub vad: Option<String>,
    /// The secret that came with it.
    pub token: Option<String>,
    /// The samples, without the header.
    pub sound: Vec<u8>,
}

/// What it does with a recording.
#[derive(Debug, Clone)]
pub enum Act {
    /// Answers with this text.
    Say(String),
    /// Answers with this status, these headers and this body.
    Answer(u16, String, Vec<u8>),
    /// Answers with this text, and leaves it to the caller to close the connection.
    Stay(String),
    /// Closes as soon as it has this many bytes of the body.
    CloseAfter(usize),
}

#[derive(Default)]
struct Inside {
    heard: Vec<Heard>,
    /// What was not as it should be.
    wrong: Vec<String>,
    /// How many connections there were with a recording.
    begun: usize,
    /// The bytes of bodies that arrived, in all.
    bytes: usize,
    /// Recordings that ended before all had come.
    broken: usize,
    /// Callers that did not wait for their answer.
    left: usize,
    /// Those that are waiting for one now.
    waiting: usize,
    most_waiting: usize,
    /// Connections that the caller closed after [`Act::Stay`].
    closed: usize,
}

pub struct Stt {
    pub url: String,
    inside: Arc<Mutex<Inside>>,
    act: Arc<Mutex<Act>>,
    pub health: Arc<Mutex<(u16, String)>>,
    /// What it asks for, if it asks for a secret.
    pub token: Arc<Mutex<Option<String>>>,
    /// Whether it reads bodies, and whether it answers.
    reads: watch::Sender<bool>,
    answers: watch::Sender<bool>,
    server: JoinHandle<()>,
}

impl Drop for Stt {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl Stt {
    pub async fn start() -> Stt {
        let socket = TcpSocket::new_v4().unwrap();
        // Or the kernel would take a whole recording for it while it reads nothing.
        socket.set_recv_buffer_size(16 * 1024).unwrap();
        socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let listener = socket.listen(64).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let inside = Arc::new(Mutex::new(Inside::default()));
        let act = Arc::new(Mutex::new(Act::Say("Hello.".into())));
        let health = (200, r#"{"status":"ok","model":"small"}"#.to_owned());
        let health = Arc::new(Mutex::new(health));
        let (reads, answers) = (watch::Sender::new(true), watch::Sender::new(true));
        let token = Arc::new(Mutex::new(None));
        let one = One {
            inside: inside.clone(),
            act: act.clone(),
            health: health.clone(),
            token: token.clone(),
            reads: reads.subscribe(),
            answers: answers.subscribe(),
        };
        let server = tokio::spawn(async move {
            // They end with it.
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let (stream, _) = listener.accept().await.unwrap();
                connections.spawn(one.clone().serve(stream));
            }
        });
        Stt {
            url,
            inside,
            act,
            health,
            token,
            reads,
            answers,
            server,
        }
    }

    pub fn act(&self, act: Act) {
        *self.act.lock().unwrap() = act;
    }

    pub fn says(&self, text: &str) {
        self.act(Act::Say(text.into()));
    }

    pub fn reads(&self, does: bool) {
        self.reads.send_replace(does);
    }

    pub fn answers(&self, does: bool) {
        self.answers.send_replace(does);
    }

    fn see<T>(&self, what: impl Fn(&Inside) -> T) -> T {
        let inside = self.inside.lock().unwrap();
        assert!(inside.wrong.is_empty(), "{:?}", inside.wrong);
        what(&inside)
    }

    pub fn heard(&self) -> Vec<Heard> {
        self.see(|inside| inside.heard.clone())
    }

    pub fn begun(&self) -> usize {
        self.see(|inside| inside.begun)
    }

    pub fn bytes(&self) -> usize {
        self.see(|inside| inside.bytes)
    }

    pub fn broken(&self) -> usize {
        self.see(|inside| inside.broken)
    }

    pub fn left(&self) -> usize {
        self.see(|inside| inside.left)
    }

    pub fn waiting(&self) -> usize {
        self.see(|inside| inside.waiting)
    }

    pub fn most_waiting(&self) -> usize {
        self.see(|inside| inside.most_waiting)
    }

    pub fn closed(&self) -> usize {
        self.see(|inside| inside.closed)
    }

    pub async fn until_waiting(&self, count: usize) {
        until(|| self.waiting() == count).await;
    }
}

#[derive(Clone)]
struct One {
    inside: Arc<Mutex<Inside>>,
    act: Arc<Mutex<Act>>,
    health: Arc<Mutex<(u16, String)>>,
    token: Arc<Mutex<Option<String>>>,
    reads: watch::Receiver<bool>,
    answers: watch::Receiver<bool>,
}

impl One {
    fn note(&self, what: impl FnOnce(&mut Inside)) {
        what(&mut self.inside.lock().unwrap());
    }

    async fn serve(mut self, mut stream: TcpStream) {
        let mut taken = Vec::new();
        let head_ends = loop {
            if let Some(at) = find(&taken, b"\r\n\r\n") {
                break at + 4;
            }
            if stream.read_buf(&mut taken).await.unwrap_or(0) == 0 {
                return;
            }
        };
        let mut body = taken.split_off(head_ends);
        let head = String::from_utf8(taken).unwrap();
        if head.starts_with("GET /health HTTP/1.1\r\n") {
            let (status, mut body) = self.health.lock().unwrap().clone();
            // As `server.py` does, if it has a secret.
            if let Some(token) = &*self.token.lock().unwrap() {
                let given = header(&head, "authorization");
                let is_good = given == Some(format!("Bearer {token}").as_str());
                let token = if is_good { "good" } else { "wrong" };
                body = body.replacen('{', &format!("{{\"token\":\"{token}\","), 1);
            }
            answer(&mut stream, status, "", body.as_bytes()).await;
            return;
        }
        if !head.starts_with("POST /transcribe HTTP/1.1\r\n") {
            return self.note(|inside| inside.wrong.push(format!("asked for {head}")));
        }
        let Some(length) = header(&head, "content-length") else {
            return self.note(|inside| inside.wrong.push(format!("no length: {head}")));
        };
        let length: usize = length.parse().unwrap();
        self.note(|inside| {
            inside.begun += 1;
            inside.bytes += body.len();
        });
        let act = self.act.lock().unwrap().clone();
        while body.len() < length {
            self.reads.wait_for(|does| *does).await.unwrap();
            if matches!(act, Act::CloseAfter(most) if body.len() >= most) {
                return;
            }
            let count = stream.read_buf(&mut body).await.unwrap_or(0);
            self.note(|inside| {
                inside.bytes += count;
                inside.broken += usize::from(count == 0);
            });
            if count == 0 {
                return;
            }
        }
        match take_apart(&head, &body) {
            Ok(heard) => self.note(|inside| inside.heard.push(heard)),
            Err(wrong) => return self.note(|inside| inside.wrong.push(wrong)),
        }
        self.note(|inside| {
            inside.waiting += 1;
            inside.most_waiting = inside.most_waiting.max(inside.waiting);
        });
        let has_left = tokio::select! {
            _ = self.answers.wait_for(|does| *does) => false,
            // Nothing more comes, until the caller has gone.
            _ = stream.read_u8() => true,
        };
        self.note(|inside| {
            inside.waiting -= 1;
            inside.left += usize::from(has_left);
        });
        if has_left {
            return;
        }
        match act {
            Act::Say(text) => {
                let said = serde_json::json!({ "text": text, "language": "en" });
                answer(&mut stream, 200, "", said.to_string().as_bytes()).await;
            }
            Act::Answer(status, headers, body) => {
                answer(&mut stream, status, &headers, &body).await;
            }
            Act::Stay(text) => {
                let said = serde_json::json!({ "text": text, "language": "en" }).to_string();
                let head = format!("HTTP/1.1 200 Any\r\nContent-Length: {}\r\n\r\n", said.len());
                let _ = stream.write_all((head + &said).as_bytes()).await;
                let _ = stream.read_u8().await;
                self.note(|inside| inside.closed += 1);
            }
            Act::CloseAfter(_) => {}
        }
    }
}

async fn answer(stream: &mut TcpStream, status: u16, headers: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {status} Any\r\nContent-Type: application/json\r\n{headers}\
         Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    // Whoever takes no more of it has gone.
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(body).await;
    let _ = stream.shutdown().await;
    let _ = tokio::time::timeout(Duration::from_secs(5), stream.read_u8()).await;
}

fn find(all: &[u8], what: &[u8]) -> Option<usize> {
    all.windows(what.len()).position(|part| part == what)
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

/// The form, if each part of it is one that `server.py` knows, and the last is a WAV file
/// that a reader of such files takes.
fn take_apart(head: &str, body: &[u8]) -> Result<Heard, String> {
    let kind = header(head, "content-type").ok_or("no kind")?;
    let boundary = kind.strip_prefix("multipart/form-data; boundary=");
    let boundary = boundary.ok_or(format!("the kind is {kind}"))?;
    let (first, between) = (format!("--{boundary}\r\n"), format!("\r\n--{boundary}"));
    let mut rest = body
        .strip_prefix(first.as_bytes())
        .ok_or("no first boundary")?;
    let mut heard = Heard {
        language: None,
        vad: None,
        token: header(head, "authorization")
            .and_then(|one| one.strip_prefix("Bearer "))
            .map(str::to_owned),
        sound: Vec::new(),
    };
    let mut has_file = false;
    loop {
        let at = find(rest, between.as_bytes()).ok_or("a part has no end")?;
        let (part, after) = (&rest[..at], &rest[at + between.len()..]);
        let ends = find(part, b"\r\n\r\n").ok_or("a part has no head")?;
        let (head, value) = (&part[..ends], &part[ends + 4..]);
        let head = std::str::from_utf8(head).map_err(|error| error.to_string())?;
        let text = || String::from_utf8(value.to_vec()).map_err(|error| error.to_string());
        match head {
            "Content-Disposition: form-data; name=\"vad\"" => heard.vad = Some(text()?),
            "Content-Disposition: form-data; name=\"language\"" => heard.language = Some(text()?),
            "Content-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\n\
             Content-Type: audio/wav" => {
                heard.sound = samples(value)?;
                has_file = true;
            }
            _ => return Err(format!("a part that is not known: {head}")),
        }
        if after == b"--\r\n" {
            break;
        }
        rest = after.strip_prefix(b"\r\n").ok_or("no line after a part")?;
    }
    match has_file {
        true => Ok(heard),
        false => Err("no file".into()),
    }
}

/// Of a WAV file with 16 kHz, one channel and 16 bits.
fn samples(file: &[u8]) -> Result<Vec<u8>, String> {
    let number = |at: usize, count: usize| -> usize {
        let bytes = file[at..at + count].iter().rev();
        bytes.fold(0, |all, byte| all << 8 | usize::from(*byte))
    };
    if file.len() < 44 || &file[..4] != b"RIFF" || &file[8..16] != b"WAVEfmt " {
        return Err("not a WAV file".into());
    }
    let format = [
        number(16, 4),
        number(20, 2),
        number(22, 2),
        number(24, 4),
        number(28, 4),
        number(32, 2),
        number(34, 2),
    ];
    if format != [16, 1, 1, 16_000, 32_000, 2, 16] || &file[36..40] != b"data" {
        return Err(format!("another format: {format:?}"));
    }
    if number(4, 4) != file.len() - 8 || number(40, 4) != file.len() - 44 {
        return Err("another length than it says".into());
    }
    Ok(file[44..].to_vec())
}
