//! Asks voice services for sound and for their voices. The one place that does.
//!
//! What they are given and what they say goes into no log, no error and no `Debug`: of a
//! trouble only what kind it was. Sound is passed on as it comes, and kept nowhere.

mod polly;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::Bytes;
use futures_util::stream::{self, Stream};
use reqwest::{header, redirect, Certificate, StatusCode};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio::time::{timeout_at, Instant};
use url::Url;
use uuid::Uuid;

use super::counts::Begun;
use super::own::{self, Own};
use super::services::{Kind, Means, Open};
use crate::aws::{Refusal, Sts};
use crate::crypto::Sealer;
use crate::memory::{
    Minutely, NoPlace, Places, Taken, MOST_OWN_SPEAKING, MOST_SOUND, MOST_SPEAKING,
};

/// The most of an answer that is read, where it is no sound.
const MOST_ANSWER: usize = MOST_SOUND;
/// How many voices are asked for: the most that ElevenLabs gives at once.
const MOST_VOICES: usize = 100;
/// The longest ID of a voice.
const MAX_VOICE: usize = 64;
const MAX_NAME: usize = 100;
/// The kind of sound that is asked for.
pub const SOUND: &str = "audio/mpeg";

/// How long the reason of a refusal may take to arrive.
const REASON: Duration = Duration::from_secs(2);

/// How long things take. The defaults, except in tests.
#[derive(Clone, Copy)]
pub struct SpeakTiming {
    /// How long somebody waits for a place.
    pub queue: Duration,
    /// How long it may take until sound begins, or a list is there.
    pub first: Duration,
    /// The same for a piece by our own server, whose container has one after the other made: with
    /// the wait there. A page waits longer than this and `queue`.
    pub first_own: Duration,
    /// How long a piece of sound may take in all, also to a browser that reads slowly.
    pub whole: Duration,
    /// How long a list of voices is good. An older one is used until there is a new one.
    pub list: Duration,
    /// How long a reading waits for a list, if none is known.
    pub wait: Duration,
    /// How long nobody waits again after a service gave none, or no sound.
    pub pause: Duration,
}

impl Default for SpeakTiming {
    fn default() -> SpeakTiming {
        SpeakTiming {
            queue: Duration::from_secs(10),
            first: Duration::from_secs(15),
            first_own: Duration::from_secs(45),
            whole: Duration::from_secs(60),
            list: Duration::from_secs(60 * 60),
            wait: Duration::from_secs(2),
            pause: Duration::from_secs(60),
        }
    }
}

/// Where the hosts are in tests, and what they are known by.
#[derive(Default)]
pub struct Elsewhere {
    pub hosts: Vec<(String, SocketAddr)>,
    pub authorities: Vec<String>,
}

/// Why there is no sound, or no list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    /// There was no connection, so it was asked nothing.
    NotReached,
    /// The connection broke before it answered.
    CutOff,
    /// The key is not good, or may not do this.
    KeyRefused,
    /// The key is good, but was not given this right.
    KeyLacks(Right),
    /// AWS gave no temporary credentials to ask with.
    NoAccess(Refusal),
    /// It gave some, but whoever they are made with may not do this.
    NoRights,
    /// The account may not use this voice or model.
    NotAllowed,
    /// It has too much to do, or the account has nothing left.
    Busy,
    Refused(u16),
    TooSlow,
    /// It answered something else.
    Broken,
}

impl Trouble {
    /// Whether somebody waited for a service in vain, as the next one would. All else is said
    /// at once, and may be for one text or voice alone.
    fn is_silence(self, is_own: bool) -> bool {
        self.holds(is_own) && matches!(self, Trouble::NotReached | Trouble::TooSlow)
    }

    /// Whether it is a reason to leave a service alone for a while. Our own has one piece after
    /// the other made: if it is slow with one or busy, it works.
    fn holds(self, is_own: bool) -> bool {
        !is_own || self == Trouble::NotReached
    }

    /// Whether it was asked nothing, or said clearly that it does not do it. Of all else
    /// nobody knows whether it was made, and is paid for.
    pub fn made_nothing(self) -> bool {
        match self {
            Trouble::NotReached => true,
            Trouble::KeyRefused | Trouble::KeyLacks(_) => true,
            Trouble::NotAllowed | Trouble::Busy => true,
            Trouble::NoAccess(_) | Trouble::NoRights => true,
            Trouble::Refused(status) => (400..500).contains(&status),
            Trouble::CutOff | Trouble::TooSlow | Trouble::Broken => false,
        }
    }

    /// By which a page chooses its words.
    pub fn as_str(self) -> &'static str {
        match self {
            Trouble::NotReached | Trouble::CutOff => "not_reached",
            Trouble::KeyRefused | Trouble::KeyLacks(_) => "key_refused",
            Trouble::NoAccess(_) | Trouble::NoRights => "no_access",
            Trouble::NotAllowed => "not_allowed",
            Trouble::Busy => "busy",
            Trouble::Refused(_) => "refused",
            Trouble::TooSlow => "slow",
            Trouble::Broken => "broken",
        }
    }

    /// What an admin can do something about, at AWS or with the rights of a key.
    pub fn why(self) -> Option<&'static str> {
        match self {
            Trouble::NoAccess(refusal) => Some(refusal.as_str()),
            Trouble::NoRights => Some("rights"),
            Trouble::KeyLacks(Right::Voices) => Some("voices"),
            Trouble::KeyLacks(Right::Speech) => Some("speech"),
            _ => None,
        }
    }
}

/// What a key of ElevenLabs has to be allowed. It gives new ones few rights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Right {
    Voices,
    Speech,
}

/// One of a service's voices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Named {
    pub id: String,
    pub name: String,
    pub language: Option<String>,
}

/// The voices of a service, and whether there are more than these.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct List {
    pub voices: Vec<Named>,
    pub has_more: bool,
}

impl List {
    fn has(&self, voice: &str) -> bool {
        self.voices.iter().any(|one| one.id == voice)
    }
}

/// What is known of the voices of one version of a service.
#[derive(Default)]
struct Known {
    list: Option<(Instant, Arc<List>)>,
    /// Why there was none, the last time.
    failed: Option<(Instant, Trouble)>,
    /// When it last kept somebody waiting for a piece, and gave nothing since.
    silent: Option<(Instant, Trouble)>,
    is_asked: bool,
}

/// The way to all voice services.
pub struct Clients {
    client: reqwest::Client,
    access: polly::Access,
    own: Option<Own>,
    pub(crate) timing: SpeakTiming,
    places: Places,
    /// Apart, so that nobody who listens to this server waits for others, nor they for them.
    own_places: Places,
    /// By service and its version.
    lists: Mutex<HashMap<(Uuid, i32), Known>>,
    /// Told whenever a service was asked for its list.
    news: watch::Sender<()>,
    troubles: Minutely,
}

/// Whether this can be the ID of a voice, which is put into a path.
pub fn is_voice(id: &str) -> bool {
    (1..=MAX_VOICE).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

impl Clients {
    /// Voice services on AWS get their credentials from `sts`.
    pub fn new(
        timing: SpeakTiming,
        sts: Arc<Sts>,
        elsewhere: Option<Elsewhere>,
    ) -> Result<Clients> {
        let mut client = reqwest::Client::builder()
            .https_only(true)
            .connect_timeout(Duration::from_secs(5))
            // A key and what people read go there and nowhere else.
            .no_proxy()
            .redirect(redirect::Policy::none())
            .referer(false)
            // Whatever is kept takes memory.
            .pool_max_idle_per_host(0);
        if let Some(Elsewhere { hosts, authorities }) = elsewhere {
            for (host, address) in hosts {
                client = client.resolve(&host, address);
            }
            let known = authorities.iter();
            let known = known.map(|one| Certificate::from_pem(one.as_bytes()));
            client = client.tls_certs_only(known.collect::<reqwest::Result<Vec<_>>>()?);
        }
        Ok(Clients {
            client: client.build().context("cannot set up voice services")?,
            access: polly::Access::new(sts),
            own: None,
            timing,
            places: Places::new(MOST_SPEAKING, 1),
            own_places: Places::new(MOST_OWN_SPEAKING, 1),
            lists: Mutex::default(),
            news: watch::Sender::default(),
            troubles: Minutely::default(),
        })
    }

    /// With the voice of this installation's own server, if it has one.
    pub fn with_own(self, own: Option<Own>) -> Clients {
        Clients { own, ..self }
    }

    pub(crate) fn own(&self) -> Option<&Own> {
        self.own.as_ref()
    }

    /// Leave for `user` to have one piece spoken by `service`, until it is dropped.
    pub(crate) async fn place(&self, service: Uuid, user: Uuid) -> Result<Taken, NoPlace> {
        let end = Instant::now() + self.timing.queue;
        let places = match service == own::ID {
            true => &self.own_places,
            false => &self.places,
        };
        places.of(user).wait_until(end).await
    }

    /// The sound of `text`, whose characters were counted. `voice` is one of [`is_voice`].
    pub(crate) async fn speak(
        &self,
        begun: &Begun,
        means: &Means,
        voice: &str,
        text: &str,
    ) -> Result<Sound, Trouble> {
        self.sound(&begun.open, means, voice, text).await
    }

    /// The same for a sentence of ours that an admin tries a service with. It counts for
    /// nobody.
    pub(crate) async fn try_out(
        &self,
        open: &Open,
        means: &Means,
        voice: &str,
        text: &'static str,
    ) -> Result<usize, Trouble> {
        let mut sound = self.sound(open, means, voice, text).await?;
        let mut length = 0;
        while let Some(piece) = sound.next().await {
            length += piece?.len();
        }
        Ok(length)
    }

    async fn sound(
        &self,
        open: &Open,
        means: &Means,
        voice: &str,
        text: &str,
    ) -> Result<Sound, Trouble> {
        let sound = self.sound_of(open, means, voice, text).await;
        let silent = match &sound {
            Ok(_) => None,
            Err(trouble) if trouble.is_silence(open.is_own()) => Some((Instant::now(), *trouble)),
            Err(_) => return sound,
        };
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        // Nothing is noted of one that was changed or deleted meanwhile.
        if let Some(known) = lists.get_mut(&(open.service.id, open.service.version)) {
            known.silent = silent;
        }
        drop(lists);
        sound
    }

    async fn sound_of(
        &self,
        open: &Open,
        means: &Means,
        voice: &str,
        text: &str,
    ) -> Result<Sound, Trouble> {
        let now = Instant::now();
        let first = match open.is_own() {
            true => self.timing.first_own,
            false => self.timing.first,
        };
        let end = now + first;
        if !is_voice(voice) {
            return Err(Trouble::Broken);
        }
        let answer = match means {
            Means::Key(key) => self.sound_of_elevenlabs(open, key, voice, text, end).await,
            Means::Aws(on) => self.sound_of_polly(open, on, voice, text, end).await,
            Means::Own => {
                let own = self.own.as_ref().ok_or(Trouble::NotReached)?;
                own.sound(voice, text, end).await
            }
        }?;
        let kind = answer.headers().get(header::CONTENT_TYPE);
        let kind = kind.and_then(|kind| kind.to_str().ok()).unwrap_or_default();
        if kind.split(';').next() != Some(SOUND) {
            return Err(Trouble::Broken);
        }
        Ok(Sound {
            answer,
            left: MOST_SOUND,
            end: now + self.timing.whole,
        })
    }

    async fn sound_of_elevenlabs(
        &self,
        open: &Open,
        key: &str,
        voice: &str,
        text: &str,
        end: Instant,
    ) -> Result<reqwest::Response, Trouble> {
        /// Without `Debug`, which would show the text.
        #[derive(Serialize)]
        struct Asked<'a> {
            text: &'a str,
            model_id: &'a str,
        }

        let service = &open.service;
        let mut url = address(open, &format!("v1/text-to-speech/{voice}/stream"))?;
        // 64 kbit in a second: enough for a voice.
        let mut query = "output_format=mp3_44100_64".to_owned();
        if service.no_logging {
            query += "&enable_logging=false";
        }
        url.set_query(Some(&query));
        let asked = Asked {
            text,
            model_id: &service.model,
        };
        let body = serde_json::to_vec(&asked).map_err(|_| Trouble::Broken)?;
        let request = self.client.post(url);
        let request = request
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, SOUND)
            .body(body);
        self.ask(request, key, Right::Speech, end).await
    }

    async fn ask(
        &self,
        request: reqwest::RequestBuilder,
        key: &str,
        needs: Right,
        end: Instant,
    ) -> Result<reqwest::Response, Trouble> {
        let mut key = header::HeaderValue::from_str(key).map_err(|_| Trouble::KeyRefused)?;
        key.set_sensitive(true);
        let answer = self.send(request.header("xi-api-key", key), end).await?;
        let refused = match answer.status() {
            StatusCode::OK => return Ok(answer),
            StatusCode::UNAUTHORIZED => Trouble::KeyRefused,
            StatusCode::FORBIDDEN => Trouble::NotAllowed,
            StatusCode::PAYMENT_REQUIRED | StatusCode::TOO_MANY_REQUESTS => Trouble::Busy,
            other => Trouble::Refused(other.as_u16()),
        };
        let is_about_rights = matches!(refused, Trouble::KeyRefused | Trouble::NotAllowed);
        Err(match is_about_rights && lacks_a_right(answer, end).await {
            true => Trouble::KeyLacks(needs),
            false => refused,
        })
    }

    async fn send(
        &self,
        request: reqwest::RequestBuilder,
        end: Instant,
    ) -> Result<reqwest::Response, Trouble> {
        let answer = timeout_at(end, request.send()).await;
        let answer = answer.map_err(|_| Trouble::TooSlow)?;
        // Its error has the address in it, and with that the voice.
        answer.map_err(|error| match error.is_connect() {
            true => Trouble::NotReached,
            false => Trouble::CutOff,
        })
    }

    fn known<T>(&self, open: &Open, does: impl FnOnce(&mut Known) -> T) -> T {
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        let of = (open.service.id, open.service.version);
        does(lists.entry(of).or_default())
    }

    /// What was known of a service that was changed or deleted.
    pub(crate) fn forget(&self, service: Uuid) {
        let mut lists = self.lists.lock().unwrap_or_else(PoisonError::into_inner);
        lists.retain(|(id, _), _| *id != service);
        self.access.forget(service);
    }

    /// Asks a service for its voices, unless that is under way, and waits for nothing.
    pub(crate) fn learn(self: &Arc<Self>, open: Open, sealer: &Sealer) -> Result<()> {
        let means = open.means(sealer)?;
        if self.known(&open, |known| std::mem::replace(&mut known.is_asked, true)) {
            return Ok(());
        }
        let clients = self.clone();
        tokio::spawn(async move {
            // For itself: whoever waits for it can have something read meanwhile.
            let found = match clients.place(open.service.id, open.service.id).await {
                Ok(_place) => clients.list(&open, &means).await,
                Err(_) => Err(Trouble::Busy),
            };
            if let Err(trouble) = found {
                clients.note(open.service.kind, trouble);
            }
            let now = Instant::now();
            clients.known(&open, |known| {
                known.is_asked = false;
                match found {
                    Ok(list) => (known.list, known.failed) = (Some((now, Arc::new(list))), None),
                    Err(trouble) => known.failed = Some((now, trouble)),
                }
            });
            clients.news.send_replace(());
        });
        Ok(())
    }

    /// The voices that the account of a service has. They are asked for once in an hour, and
    /// again after the service was changed.
    pub(crate) async fn voices(
        self: &Arc<Self>,
        open: &Open,
        sealer: &Sealer,
    ) -> Result<Result<Arc<List>, Trouble>> {
        let began = Instant::now();
        // It gives up by itself before that.
        let end = began + self.timing.queue + self.timing.first + Duration::from_secs(1);
        let fresh = |known: &Known| {
            let list = known.list.as_ref();
            let list = list.filter(|(at, _)| *at >= began || at.elapsed() < self.timing.list);
            let failed = known.failed.filter(|(at, _)| *at >= began);
            list.map(|(_, list)| Ok(list.clone()))
                .or(failed.map(|(_, trouble)| Err(trouble)))
        };
        self.wait_for(open, sealer, end, fresh).await
    }

    /// The same for a reading, which must not wait long: an old list is good enough, and a
    /// service that gave none, or was silent on a piece, is not asked again at once.
    pub(crate) async fn voices_soon(
        self: &Arc<Self>,
        open: &Open,
        sealer: &Sealer,
    ) -> Result<Result<Arc<List>, Trouble>> {
        let timing = self.timing;
        let began = Instant::now();
        let end = began + timing.wait;
        let is_recent = |(at, _): &(Instant, Trouble)| at.elapsed() < timing.pause;
        let holds = |(at, trouble): &(Instant, Trouble)| {
            is_recent(&(*at, *trouble)) && trouble.holds(open.is_own())
        };
        let recent = |known: &Known| known.failed.filter(holds);
        if let Some((_, trouble)) = self.known(open, |known| known.silent.filter(is_recent)) {
            return Ok(Err(trouble));
        }
        let any = |known: &Known| match &known.list {
            Some((_, list)) => Some(Ok(list.clone())),
            None => {
                let failed = known.failed.filter(|one| one.0 >= began || holds(one));
                failed.map(|(_, trouble)| Err(trouble))
            }
        };
        let found = self.wait_for(open, sealer, end, any).await?;
        let is_old = self.known(open, |known| {
            if found == Err(Trouble::TooSlow)
                && !open.is_own()
                && known.list.is_none()
                && recent(known).is_none()
            {
                known.failed = Some((Instant::now(), Trouble::TooSlow));
            }
            let is_old = |(at, _): &(Instant, _)| at.elapsed() >= timing.list;
            known.list.as_ref().is_some_and(is_old) && recent(known).is_none()
        });
        if is_old {
            self.learn(open.clone(), sealer)?;
        }
        Ok(found)
    }

    /// Has a service asked, until `look` finds something or it is `end`.
    async fn wait_for(
        self: &Arc<Self>,
        open: &Open,
        sealer: &Sealer,
        end: Instant,
        look: impl Fn(&Known) -> Option<Result<Arc<List>, Trouble>>,
    ) -> Result<Result<Arc<List>, Trouble>> {
        // First, or what comes between looking and waiting would be missed.
        let mut news = self.news.subscribe();
        loop {
            if let Some(found) = self.known(open, |known| look(known)) {
                return Ok(found);
            }
            self.learn(open.clone(), sealer)?;
            if !matches!(timeout_at(end, news.changed()).await, Ok(Ok(()))) {
                return Ok(Err(Trouble::TooSlow));
            }
        }
    }

    /// Whether a service has this voice: people may use those that it lists, and no others.
    pub(crate) async fn has(
        self: &Arc<Self>,
        open: &Open,
        sealer: &Sealer,
        voice: &str,
    ) -> Result<Result<bool, Trouble>> {
        let list = self.voices(open, sealer).await?;
        Ok(list.map(|list| list.has(voice)))
    }

    /// The same for a reading: see [`Clients::voices_soon`].
    pub(crate) async fn has_soon(
        self: &Arc<Self>,
        open: &Open,
        sealer: &Sealer,
        voice: &str,
    ) -> Result<Result<bool, Trouble>> {
        let list = self.voices_soon(open, sealer).await?;
        Ok(list.map(|list| list.has(voice)))
    }

    async fn list(&self, open: &Open, means: &Means) -> Result<List, Trouble> {
        match means {
            Means::Key(key) => self.list_of_elevenlabs(open, key).await,
            Means::Aws(on) => self.list_of_polly(open, on).await,
            Means::Own => {
                let own = self.own.as_ref().ok_or(Trouble::NotReached)?;
                own.list(Instant::now() + self.timing.first).await
            }
        }
    }

    async fn list_of_elevenlabs(&self, open: &Open, key: &str) -> Result<List, Trouble> {
        #[derive(Deserialize)]
        struct Answer {
            voices: Vec<Voice>,
            has_more: bool,
        }
        #[derive(Deserialize)]
        struct Voice {
            voice_id: String,
            name: Option<String>,
            labels: Option<Labels>,
        }
        #[derive(Deserialize)]
        struct Labels {
            language: Option<String>,
        }

        let end = Instant::now() + self.timing.first;
        let mut url = address(open, "v2/voices")?;
        let query = format!("page_size={MOST_VOICES}&include_total_count=false");
        url.set_query(Some(&query));
        let answer = self.ask(self.client.get(url), key, Right::Voices, end);
        let answer = answer.await;
        // No voice was named here.
        let answer = answer.map_err(|trouble| match trouble {
            Trouble::NotAllowed => Trouble::KeyRefused,
            other => other,
        })?;
        let answer: Answer = read(answer, end).await?;
        let mut voices: Vec<Named> = answer
            .voices
            .into_iter()
            .filter(|voice| is_voice(&voice.voice_id))
            // The first page can have some more.
            .take(2 * MOST_VOICES)
            .map(|voice| Named {
                name: clean(&voice.name.unwrap_or_default()).unwrap_or(voice.voice_id.clone()),
                language: voice
                    .labels
                    .and_then(|labels| clean(&labels.language.unwrap_or_default())),
                id: voice.voice_id,
            })
            .collect();
        voices.sort_by(|one, other| (&one.name, &one.id).cmp(&(&other.name, &other.id)));
        Ok(List {
            voices,
            has_more: answer.has_more,
        })
    }

    /// Says in the log that there was trouble, but nothing of what was to be spoken.
    pub(crate) fn note(&self, kind: Kind, trouble: Trouble) {
        if self.troubles.may_say() {
            let kind = kind.as_str();
            tracing::warn!("a voice service ({kind}) did not do its part: {trouble:?}");
        }
    }
}

/// A whole answer that is JSON, as far as it is not too long.
async fn read<T: DeserializeOwned>(answer: reqwest::Response, end: Instant) -> Result<T, Trouble> {
    let mut answer = Sound {
        answer,
        left: MOST_ANSWER,
        end,
    };
    let mut whole = Vec::new();
    while let Some(piece) = answer.next().await {
        whole.extend_from_slice(&piece?);
    }
    serde_json::from_slice(&whole).map_err(|_| Trouble::Broken)
}

/// Whether that is why ElevenLabs refuses. What else it says is not kept: it can quote what
/// it was sent.
async fn lacks_a_right(answer: reqwest::Response, end: Instant) -> bool {
    #[derive(Deserialize)]
    struct Refusal {
        detail: Detail,
    }
    #[derive(Deserialize)]
    struct Detail {
        status: Option<String>,
        code: Option<String>,
    }
    // It has said no: the reason is not worth a long wait.
    let end = end.min(Instant::now() + REASON);
    let Ok(Refusal { detail }) = read(answer, end).await else {
        return false;
    };
    // The first is what it says in fact, the other what its documentation has.
    [detail.status, detail.code]
        .iter()
        .flatten()
        .any(|one| ["missing_permissions", "insufficient_permissions"].contains(&one.as_str()))
}

/// Of a host that is one of ours, and nothing that somebody typed.
fn address(open: &Open, path: &str) -> Result<Url, Trouble> {
    let host = open.service.kind.host(&open.service.region);
    let host = host.ok_or(Trouble::Broken)?;
    Url::parse(&format!("https://{host}/{path}")).map_err(|_| Trouble::Broken)
}

/// A name that somebody chose at the service.
fn clean(name: &str) -> Option<String> {
    let is_odd = |c: &char| c.is_control() || crate::backends::is_unseen(*c);
    let name: String = name.chars().filter(|c| !is_odd(c)).take(MAX_NAME).collect();
    Some(name.trim().to_owned()).filter(|name| !name.is_empty())
}

/// Sound as it comes. Dropped, the service is left alone.
pub(crate) struct Sound {
    answer: reqwest::Response,
    left: usize,
    end: Instant,
}

impl Sound {
    /// Passes it on to whoever listens, and holds `place` no longer than its time is: also
    /// if the listener does not take what is there. `note` is told of trouble.
    pub(crate) fn passed_on<P: Send + 'static>(
        mut self,
        place: P,
        note: impl FnOnce(Trouble) + Send + 'static,
    ) -> impl Stream<Item = Result<Bytes, std::io::Error>> {
        // `None` is its good end. Without that it broke off.
        let (listener, pieces) = mpsc::channel::<Option<Bytes>>(1);
        tokio::spawn(async move {
            let _place = place;
            loop {
                let piece = tokio::select! {
                    piece = self.next() => piece,
                    () = listener.closed() => return,
                };
                let piece = match piece.transpose() {
                    Ok(piece) => piece,
                    Err(trouble) => return note(trouble),
                };
                let is_end = piece.is_none();
                match timeout_at(self.end, listener.send(piece)).await {
                    Err(_) => return note(Trouble::TooSlow),
                    Ok(Ok(())) if !is_end => {}
                    Ok(_) => return,
                }
            }
        });
        stream::unfold(Some(pieces), |pieces| async move {
            let mut pieces = pieces?;
            match pieces.recv().await {
                Some(Some(piece)) => Some((Ok(piece), Some(pieces))),
                Some(None) => None,
                None => Some((Err(std::io::Error::other("the sound broke off")), None)),
            }
        })
    }

    /// `None` at its good end.
    pub(crate) async fn next(&mut self) -> Option<Result<Bytes, Trouble>> {
        let piece = match timeout_at(self.end, self.answer.chunk()).await {
            Err(_) => return Some(Err(Trouble::TooSlow)),
            Ok(Err(_)) => return Some(Err(Trouble::Broken)),
            Ok(Ok(piece)) => piece?,
        };
        Some(match self.left.checked_sub(piece.len()) {
            Some(left) => {
                self.left = left;
                Ok(piece)
            }
            None => Err(Trouble::Broken),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No address is made without it, and none ever is to be.
    #[tokio::test]
    async fn nothing_goes_anywhere_unencrypted() {
        let sts = Sts::new(None, None).unwrap();
        let clients = Clients::new(SpeakTiming::default(), sts.into(), None).unwrap();
        let error = clients.client.get("http://127.0.0.1:1").send().await;
        assert!(error.unwrap_err().is_builder());
    }

    /// Nobody who listens to this server waits for those of voice services, nor they for them.
    #[tokio::test(start_paused = true)]
    async fn the_own_voice_has_places_of_its_own() {
        let sts = Sts::new(None, None).unwrap();
        let clients = Clients::new(SpeakTiming::default(), sts.into(), None).unwrap();
        let other = Uuid::new_v4();
        let mut taken = Vec::new();
        for (service, most) in [(other, MOST_SPEAKING), (own::ID, MOST_OWN_SPEAKING)] {
            for _ in 0..most {
                taken.push(clients.place(service, Uuid::new_v4()).await.ok().unwrap());
            }
            assert!(clients.place(service, Uuid::new_v4()).await.is_err());
        }
    }
}
