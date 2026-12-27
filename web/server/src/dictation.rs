//! What people say goes to the speech container (`stt-container/`), and comes back as text.
//!
//! A recording is never whole in here: its pieces are passed on as they arrive. Neither it
//! nor its text is in a log, an error or a `Debug`. Work ends when nobody waits for it: who
//! drops [`Dictation::ask`] closes the connection, which the container notices.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context as Task, Poll};
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;
use hyper::body::{Frame, SizeHint};
use reqwest::{header, redirect};
use serde::Deserialize;
use tokio::sync::{mpsc, OwnedSemaphorePermit, Semaphore};
use tokio::time::timeout;
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::memory::{Each, Minutely, MOST_DICTATIONS};

/// Of samples in a second: 16 kHz, one channel, 16 bits.
const SECOND: u64 = 32_000;
/// The shortest recording that says anything.
pub const LEAST_BYTES: u64 = SECOND / 2;
/// The longest: two minutes.
pub const MOST_BYTES: u64 = 120 * SECOND;
/// How much of it is passed on at once.
pub const PIECE: usize = 64 * 1024;
/// How many can wait for one of [`MOST_DICTATIONS`] places. The container works on one at
/// a time.
const MOST_WAITING: usize = 8;
/// How many refusals can wait for the rest of what they refuse.
const MOST_RESTS: usize = 4;
/// The most that is read of an answer, and of the text in it.
const MOST_ANSWER: usize = 64 * 1024;
const MOST_TEXT: usize = 32 * 1024;
const HEALTH_TIMEOUT: Duration = Duration::from_secs(5);

/// How long things take. The defaults, except in tests.
#[derive(Clone, Copy)]
pub struct DictationTiming {
    /// How long somebody waits for a place.
    pub queue: Duration,
    /// How long all of it may take: less than a connection lasts, see `serve.rs`.
    pub whole: Duration,
    /// How long a refusal waits for the rest of the recording.
    pub rest: Duration,
    /// After how long a silence an answer says that it is still there. Proxies often end
    /// one that is silent for a minute.
    pub breath: Duration,
}

impl Default for DictationTiming {
    fn default() -> DictationTiming {
        DictationTiming {
            queue: Duration::from_secs(30),
            whole: Duration::from_secs(115),
            rest: Duration::from_secs(10),
            breath: Duration::from_secs(15),
        }
    }
}

/// The container, and who may use it now.
pub struct Dictation {
    client: reqwest::Client,
    url: Url,
    pub(crate) timing: DictationTiming,
    /// Those who have a place and those who wait for one.
    line: Arc<Semaphore>,
    places: Arc<Semaphore>,
    of_people: Each<Uuid>,
    rests: Semaphore,
    troubles: Minutely,
}

/// A place at the container, until it is dropped.
pub(crate) struct Place {
    _line: OwnedSemaphorePermit,
    _place: OwnedSemaphorePermit,
}

/// What was heard. Without Debug, which would show the text.
#[derive(Deserialize)]
pub(crate) struct Said {
    pub(crate) text: Zeroizing<String>,
    /// Some of it may be noise that was taken for words. An older container does not say.
    #[serde(default)]
    pub(crate) doubtful: bool,
}

/// Why there is no text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Trouble {
    TooSlow,
    NotReached,
    Refused(u16),
    /// It answered something else.
    Broken,
}

/// What the container says of itself.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Health {
    pub model: Option<String>,
    /// From before it named its model. It does not notice either when nobody waits.
    pub is_old: bool,
}

impl Dictation {
    pub fn new(url: &Url, timing: DictationTiming) -> Result<Dictation> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            // What is said goes there and nowhere else.
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            // Each has a connection of its own, which ends with it.
            .pool_max_idle_per_host(0)
            .build()
            .context("cannot set up dictation")?;
        Ok(Dictation {
            client,
            url: url.clone(),
            timing,
            line: Arc::new(Semaphore::new(MOST_DICTATIONS + MOST_WAITING)),
            places: Arc::new(Semaphore::new(MOST_DICTATIONS)),
            of_people: Each::new(1),
            rests: Semaphore::new(MOST_RESTS),
            troubles: Minutely::default(),
        })
    }

    /// How many wait for a place.
    pub fn waiting(&self) -> usize {
        let in_line = MOST_DICTATIONS + MOST_WAITING - self.line.available_permits();
        in_line.saturating_sub(MOST_DICTATIONS - self.places.available_permits())
    }

    /// The one place that a person has, if it is free.
    pub(crate) fn of_person(&self, user: Uuid) -> Option<OwnedSemaphorePermit> {
        self.of_people.of(user).try_acquire_owned().ok()
    }

    /// A place at the container, if there is one in time and not too many wait already.
    pub(crate) async fn place(&self) -> Option<Place> {
        let line = self.line.clone().try_acquire_owned().ok()?;
        let place = timeout(self.timing.queue, self.places.clone().acquire_owned());
        Some(Place {
            _line: line,
            _place: place.await.ok()?.ok()?,
        })
    }

    /// Leave to wait for the rest of what is refused.
    pub(crate) fn rest(&self) -> Option<impl Drop + '_> {
        self.rests.try_acquire().ok()
    }

    /// The text of a recording of `length` bytes, which come through `pieces`. If they end
    /// before that, so does the connection.
    pub(crate) fn ask(
        &self,
        length: u64,
        language: Option<Language>,
        pieces: mpsc::Receiver<Bytes>,
    ) -> impl Future<Output = Result<Said, Trouble>> + Send + 'static {
        let mut url = self.url.clone();
        url.set_path("/transcribe");
        let (kind, form) = Form::new(length, language, pieces);
        let request = self.client.post(url).header(header::CONTENT_TYPE, kind);
        let request = request.body(reqwest::Body::wrap(form));
        async move {
            // An error can quote nothing but the address.
            let answer = request.send().await.map_err(|_| Trouble::NotReached)?;
            if answer.status() != reqwest::StatusCode::OK {
                return Err(Trouble::Refused(answer.status().as_u16()));
            }
            let answer = whole(answer).await?;
            let said: Said = serde_json::from_slice(&answer).map_err(|_| Trouble::Broken)?;
            match said.text.len() <= MOST_TEXT {
                true => Ok(said),
                false => Err(Trouble::Broken),
            }
        }
    }

    /// Says in the log that there was trouble, but nothing of the recording.
    pub(crate) fn note(&self, trouble: Trouble) {
        if self.troubles.may_say() {
            tracing::warn!("a recording was not written down: {trouble:?}");
        }
    }

    pub(crate) async fn health(&self) -> Option<Health> {
        #[derive(Deserialize)]
        struct Answer {
            status: String,
            model: Option<String>,
        }

        let mut url = self.url.clone();
        url.set_path("/health");
        let answer = async {
            let answer = self.client.get(url).send().await.ok()?;
            let answer = answer.error_for_status().ok()?;
            whole(answer).await.ok()
        };
        let answer = timeout(HEALTH_TIMEOUT, answer).await.ok()??;
        let answer: Answer = serde_json::from_slice(&answer).ok()?;
        let is_name = |name: &String| name.len() <= 100 && !name.contains(char::is_control);
        (answer.status == "ok").then(|| Health {
            is_old: answer.model.is_none(),
            model: answer.model.filter(is_name),
        })
    }
}

/// An answer, if it is not too long.
async fn whole(mut answer: reqwest::Response) -> Result<Zeroizing<Vec<u8>>, Trouble> {
    let mut whole = Zeroizing::new(Vec::with_capacity(MOST_ANSWER));
    while let Some(piece) = answer.chunk().await.map_err(|_| Trouble::Broken)? {
        if whole.len() + piece.len() > MOST_ANSWER {
            return Err(Trouble::Broken);
        }
        whole.extend_from_slice(&piece);
    }
    Ok(whole)
}

/// What the container reads: a form with a WAV file, whose samples are still to come.
struct Form {
    /// What comes before the samples, and after them, until it is sent.
    head: Option<Bytes>,
    tail: Option<Bytes>,
    pieces: mpsc::Receiver<Bytes>,
    /// How many bytes of samples are still to come.
    left: u64,
}

impl Form {
    /// The form, and what kind of body it is.
    fn new(
        length: u64,
        language: Option<Language>,
        pieces: mpsc::Receiver<Bytes>,
    ) -> (String, Form) {
        let boundary = Uuid::new_v4().simple();
        let part = |head: &str| format!("--{boundary}\r\nContent-Disposition: form-data; {head}");
        // Without `vad`, words are made of silence.
        let mut head = part("name=\"vad\"\r\n\r\ntrue\r\n");
        if let Some(Language(code)) = language {
            head += &part(&format!("name=\"language\"\r\n\r\n{code}\r\n"));
        }
        head += &part("name=\"file\"; filename=\"speech.wav\"\r\nContent-Type: audio/wav\r\n\r\n");
        let mut head = head.into_bytes();
        head.extend(wav_header(length));
        let form = Form {
            head: Some(head.into()),
            tail: Some(format!("\r\n--{boundary}--\r\n").into()),
            pieces,
            left: length,
        };
        (format!("multipart/form-data; boundary={boundary}"), form)
    }
}

/// What a WAV file begins with that has `length` bytes of samples.
fn wav_header(length: u64) -> [u8; 44] {
    let length = u32::try_from(length).unwrap_or(u32::MAX - 36);
    let mut header = [0; 44];
    let parts: [&[u8]; 12] = [
        b"RIFF",
        &(length + 36).to_le_bytes(),
        b"WAVEfmt ",
        &16u32.to_le_bytes(),
        // Plain samples, of one channel.
        &1u16.to_le_bytes(),
        &1u16.to_le_bytes(),
        &(SECOND as u32 / 2).to_le_bytes(),
        &(SECOND as u32).to_le_bytes(),
        &2u16.to_le_bytes(),
        &16u16.to_le_bytes(),
        b"data",
        &length.to_le_bytes(),
    ];
    header.copy_from_slice(&parts.concat());
    header
}

impl hyper::body::Body for Form {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        task: &mut Task<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        if let Some(head) = self.head.take() {
            return Poll::Ready(Some(Ok(Frame::data(head))));
        }
        if self.left == 0 {
            return Poll::Ready(self.tail.take().map(|tail| Ok(Frame::data(tail))));
        }
        let piece = std::task::ready!(self.pieces.poll_recv(task));
        let left = piece
            .as_ref()
            .and_then(|piece| self.left.checked_sub(piece.len() as u64));
        Poll::Ready(Some(match (piece, left) {
            (Some(piece), Some(left)) => {
                self.left = left;
                Ok(Frame::data(piece))
            }
            // Never like a good end: a short recording would be written down as if it
            // were all.
            _ => Err(io::Error::other("the recording is not whole")),
        }))
    }

    fn size_hint(&self) -> SizeHint {
        let of = |part: &Option<Bytes>| part.as_ref().map_or(0, |part| part.len() as u64);
        SizeHint::with_exact(of(&self.head) + self.left + of(&self.tail))
    }
}

/// One that Whisper knows, as it calls it. Any other would be an error there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language(&'static str);

/// `_LANGUAGE_CODES` of faster-whisper 1.2.1.
#[rustfmt::skip]
pub const LANGUAGES: [&str; 100] = [
    "af", "am", "ar", "as", "az", "ba", "be", "bg", "bn", "bo", "br", "bs", "ca", "cs", "cy",
    "da", "de", "el", "en", "es", "et", "eu", "fa", "fi", "fo", "fr", "gl", "gu", "ha", "haw",
    "he", "hi", "hr", "ht", "hu", "hy", "id", "is", "it", "ja", "jw", "ka", "kk", "km", "kn",
    "ko", "la", "lb", "ln", "lo", "lt", "lv", "mg", "mi", "mk", "ml", "mn", "mr", "ms", "mt",
    "my", "ne", "nl", "nn", "no", "oc", "pa", "pl", "ps", "pt", "ro", "ru", "sa", "sd", "si",
    "sk", "sl", "sn", "so", "sq", "sr", "su", "sv", "sw", "ta", "te", "tg", "th", "tk", "tl",
    "tr", "tt", "uk", "ur", "uz", "vi", "yi", "yo", "yue", "zh",
];

impl Language {
    pub fn of(code: &str) -> Option<Language> {
        let known = LANGUAGES.iter().find(|known| **known == code);
        known.map(|known| Language(known))
    }

    pub fn code(self) -> &'static str {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use http_body_util::BodyExt;

    use super::*;

    #[tokio::test]
    async fn a_recording_that_breaks_off_is_no_shorter_one() {
        for (length, is_whole) in [(4, true), (6, false), (2, false)] {
            let (sender, pieces) = mpsc::channel(1);
            let (_, form) = Form::new(length, None, pieces);
            sender.send(Bytes::from_static(b"1234")).await.unwrap();
            drop(sender);
            assert_eq!(form.collect().await.is_ok(), is_whole, "{length}");
        }
    }
}
