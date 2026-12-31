//! The files of a system: see [`crate::files`]. Only its owner gets here, as with terminals.
//!
//! A download is two requests: one looks at the file and answers with a link or with what is
//! wrong, which a page can show, and the browser itself then gets the link.
//!
//! An upload is a request for each piece, with all that has to be known: a line of JSON, and
//! behind it the bytes. So no path is in an address, and a small file needs just one.

use std::time::Instant;

use anyhow::Context;
use axum::body::Body;
use axum::extract::{Extension, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use bytes::Bytes;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::time::{sleep_until, timeout_at};

use super::extract::{parameters, ApiJson, Id};
use super::limit::Browsing;
use super::terminals::see_through;
use crate::activity::{self, Entry, Outcome, Target};
use crate::agent::AgentClient;
use crate::auth::{authorize_change, session, Access, CurrentUser};
use crate::error::ApiError;
use crate::files::{
    self, Begun, Download, FolderLink, Giver, Link, Listing, NewName, Part, Piece, Problem,
    RawName, RawPath, Sum, Upload, Use,
};
use crate::serve::Place;
use crate::settings::{self, Files};
use crate::systems::{self, SystemId};
use crate::AppState;

/// Without Debug, as all of these: paths and names tell what somebody works on.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    path: String,
    #[serde(default)]
    from: u32,
}

/// What is in a folder, and what the settings let the person do, so that a page offers no more.
#[derive(Serialize)]
pub struct Listed {
    #[serde(flatten)]
    listing: Listing,
    allowed: Files,
}

/// It changes nothing, and is no GET, so that the path is in no address.
pub async fn list(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Folder { path, from }): ApiJson<Folder>,
) -> Result<Json<Listed>, ApiError> {
    let (agent, allowed) = admit(&state, &user, SystemId(id), Use::Look).await?;
    let path = RawPath::parse(&path)?;
    let listing = files::list(&agent, &path, from).await?;
    Ok(Json(Listed { listing, allowed }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Renamed {
    folder: String,
    name: String,
    /// As somebody has typed it.
    new: String,
}

pub async fn rename(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Renamed { folder, name, new }): ApiJson<Renamed>,
) -> Result<StatusCode, ApiError> {
    let (agent, _) = admit(&state, &user, SystemId(id), Use::Change).await?;
    let (folder, name) = (RawPath::parse(&folder)?, RawName::parse(&name)?);
    files::rename(&agent, &folder, &name, &NewName::parse(&new)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewFolder {
    folder: String,
    /// As somebody has typed it.
    name: String,
}

pub async fn make_folder(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(NewFolder { folder, name }): ApiJson<NewFolder>,
) -> Result<StatusCode, ApiError> {
    let (agent, _) = admit(&state, &user, SystemId(id), Use::Change).await?;
    files::make_folder(&agent, &RawPath::parse(&folder)?, &NewName::parse(&name)?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// What is said of an upload each time.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct About {
    folder: String,
    /// As somebody has typed it, or chosen it on their computer.
    name: String,
    /// What the file is called there, which is not always the same: then it goes on also if it
    /// is to have another name here.
    source: String,
    size: u64,
    /// When it was changed there, in milliseconds.
    changed: i64,
}

impl About {
    fn upload(self) -> Result<Upload, ApiError> {
        let to = (RawPath::parse(&self.folder)?, NewName::parse(&self.name)?);
        Upload::new(to, (&self.source, self.size, self.changed))
    }
}

/// With whether the person types in a terminal, or there is a voice call on the system: then a
/// page sends less at once.
fn answer(state: &AppState, user: &CurrentUser, system: SystemId, begun: &Begun) -> Json<Value> {
    let mut answer = json!(begun);
    answer["typing"] = state.hub.is_busy(user.id, system).into();
    Json(answer)
}

/// How much of an upload is there, and what has its name already. It changes nothing.
pub async fn begin_upload(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(about): ApiJson<About>,
) -> Result<Json<Value>, ApiError> {
    let system = SystemId(id);
    let (agent, _) = admit(&state, &user, system, Use::Change).await?;
    let begun = files::begun(&agent, &about.upload()?).await?;
    Ok(answer(&state, &user, system, &begun))
}

pub async fn give_up_upload(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(about): ApiJson<About>,
) -> Result<StatusCode, ApiError> {
    let (agent, _) = admit(&state, &user, SystemId(id), Use::Change).await?;
    files::give_up(&agent, &about.upload()?).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The first line of a piece.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Head {
    upload: About,
    /// Where it belongs in the file.
    from: u64,
    /// The sums of all before it, and with it: see [`Sum`].
    before: String,
    after: String,
    /// The version of the file that may be replaced.
    replaces: Option<String>,
}

fn piece_of(mut body: Bytes) -> Result<(Upload, Piece), ApiError> {
    let invalid = |message: &str| ApiError::Invalid(message.into());
    let end = body
        .iter()
        .take(super::FILES_BODY)
        .position(|byte| *byte == b'\n');
    let end = end.ok_or_else(|| invalid("a piece begins with a line of JSON"))?;
    let head = body.split_to(end + 1);
    // Not what is wrong with it: that would have a name in it.
    let head: Head = serde_json::from_slice(&head)
        .map_err(|_| invalid("the first line is not what a piece begins with"))?;
    let upload = head.upload.upload()?;
    let sums = [Sum::parse(&head.before)?, Sum::parse(&head.after)?];
    let piece = Piece::new(&upload, head.from, sums, head.replaces, body)?;
    Ok((upload, piece))
}

/// A piece of an upload. Whether the browser waits or not, it is passed on to its end. The last
/// one gives the file its name.
pub async fn add_piece(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    body: Bytes,
) -> Result<Json<Value>, ApiError> {
    let system = SystemId(id);
    state.activity_limit.upload(user.id, Instant::now())?;
    // Before it is asked whether they may: that has to hold when it is done.
    let place = state.uploads.place(user.id).await.map_err(ApiError::File)?;
    let (agent, _) = admitted(&state, &user, system, Use::Change).await?;
    let (upload, piece) = piece_of(body)?;
    let target = systems::find(&state.pool, &user, system).await?.target();
    let open = state.sockets.token();
    see_through(async move {
        let begun = files::add(&agent, &upload, piece).await?;
        if begun.done == Some(true) && !begun.again {
            let entry = Entry {
                actor: user.clone().into(),
                action: "upload_file",
                target: Some(target),
                result: Outcome::Ok,
                detail: json!({
                    "files": 1, "bytes": begun.received, "replaced": u64::from(begun.replaced)
                }),
            };
            add_up(&state, entry).await?;
        }
        drop((place, open));
        Ok(answer(&state, &user, system, &begun))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    path: String,
}

/// Looks at a file, and gives a link by which the browser can get it.
pub async fn prepare(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Wanted { path }): ApiJson<Wanted>,
) -> Result<Json<Value>, ApiError> {
    let system = SystemId(id);
    let (agent, _) = admit(&state, &user, system, Use::Read).await?;
    let file = RawPath::parse(&path)?;
    let found = files::look(&agent, &file).await?;
    if let Some(problem) = state.downloads.why_none(user.id).await {
        return Err(ApiError::File(problem));
    }
    let link = Link::new(file, found, Utc::now());
    let sealed = link.seal(&state.sealer, user.id, system);
    Ok(Json(json!({
        "url": format!("/api/systems/{id}{CONTENT}?link={sealed}"),
        "name": link.file.to_save_as(),
        "size": link.state.size,
        "until": link.until,
    })))
}

/// The end of the path of a link.
pub(super) const CONTENT: &str = "/files/content";

/// What is in a file, or a part of it, as nothing but bytes to save.
pub async fn content(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    method: Method,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    place: Option<Extension<Place>>,
) -> Result<Response, ApiError> {
    let system = SystemId(id);
    let (agent, _) = admit(&state, &user, system, Use::Read).await?;
    let link = parameters(query).remove("link").unwrap_or_default();
    let link = Link::open(&link, &state.sealer, user.id, system, Utc::now());
    let link = link.map_err(ApiError::File)?;
    let (size, etag) = (link.state.size, link.etag());
    let of = |name| headers.get(name).map(|value| value.to_str().unwrap_or(""));
    let part = Part::read(of(header::RANGE), of(header::IF_RANGE), &etag, size);
    let (status, from, to) = match part {
        Part::All => (StatusCode::OK, 0, size),
        Part::Some(from, to) => (StatusCode::PARTIAL_CONTENT, from, to),
        Part::Beyond => {
            let range = [(header::CONTENT_RANGE, format!("bytes */{size}"))];
            return Ok((StatusCode::RANGE_NOT_SATISFIABLE, range).into_response());
        }
    };
    if size == 0 && method != Method::HEAD && files::look(&agent, &link.file).await? != link.state {
        // Nothing is read of an empty one that would tell.
        return Err(ApiError::File(Problem::Changed));
    }
    let body = match method == Method::HEAD || from == to {
        // The length alone, for which no program has to run.
        true => Body::empty(),
        false => {
            let (room, of_stream) = state.downloads.room(user.id, &agent).await?;
            let download = Download::start(
                &agent,
                of_stream,
                &link,
                (from, to),
                (user.id, system),
                (&state.downloads, &state.hub),
                (state.file_timing, state.terminal_timing.stuck),
            );
            let download = download.await?;
            let sending = Sending {
                target: systems::find(&state.pool, &user, system).await?.target(),
                size: Some(to - from),
                state,
                user,
                system,
            };
            sending.begin(download, room, place)
        }
    };
    let name = link.file.to_save_as();
    let mut answer = (status, body).into_response();
    let mut set = |name: HeaderName, value: String| {
        // All of it is plain by now.
        if let Ok(value) = HeaderValue::from_str(&value) {
            answer.headers_mut().insert(name, value);
        }
    };
    set(header::CONTENT_TYPE, "application/octet-stream".into());
    set(header::CONTENT_LENGTH, (to - from).to_string());
    set(header::CONTENT_DISPOSITION, disposition(&name));
    set(header::ACCEPT_RANGES, "bytes".into());
    set(header::ETAG, etag);
    if status == StatusCode::PARTIAL_CONTENT {
        let last = to - 1;
        set(header::CONTENT_RANGE, format!("bytes {from}-{last}/{size}"));
    }
    // Else nginx stores it on its disk, and takes it from the system faster than the browser
    // does.
    set(HeaderName::from_static("x-accel-buffering"), "no".into());
    Ok(answer)
}

/// The end of the path of a folder as a zip.
pub(super) const ZIP: &str = "/files/zip";

/// Says how much is in a folder, and gives two links by which the browser can get it as a zip:
/// one with all of it, and one without files that often hold a key.
pub async fn weigh(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    ApiJson(Wanted { path }): ApiJson<Wanted>,
) -> Result<Json<Value>, ApiError> {
    let system = SystemId(id);
    let (agent, _) = admit(&state, &user, system, Use::Read).await?;
    let folder = RawPath::parse(&path)?;
    let found = files::weigh(&agent, &folder).await?;
    if let Some(problem) = state.downloads.why_none(user.id).await {
        return Err(ApiError::File(problem));
    }
    let now = Utc::now();
    let [all, careful] = [false, true].map(|leaves| {
        let link = FolderLink::new(folder.clone(), leaves, now);
        let sealed = link.seal(&state.sealer, user.id, system);
        (
            format!("/api/systems/{id}{ZIP}?link={sealed}"),
            link.to_save_as(),
        )
    });
    let mut answer = json!(found);
    answer["name"] = all.1.into();
    answer["url"] = all.0.into();
    answer["url_without_secrets"] = careful.0.into();
    Ok(Json(answer))
}

/// A folder as a zip file, which is made while it is sent. Nobody knows before how long it is,
/// so a browser cannot go on with one that broke off: it gets all of it anew.
pub async fn zip(
    State(state): State<AppState>,
    user: CurrentUser,
    Id(id): Id,
    method: Method,
    RawQuery(query): RawQuery,
    place: Option<Extension<Place>>,
) -> Result<Response, ApiError> {
    let system = SystemId(id);
    let (agent, _) = admit(&state, &user, system, Use::Read).await?;
    let link = parameters(query).remove("link").unwrap_or_default();
    let link = FolderLink::open(&link, &state.sealer, user.id, system, Utc::now());
    let link = link.map_err(ApiError::File)?;
    let name = link.to_save_as();
    let body = match method == Method::HEAD {
        true => Body::empty(),
        false => {
            let (room, of_stream) = state.downloads.room(user.id, &agent).await?;
            let download = Download::pack(
                &agent,
                of_stream,
                &link,
                (user.id, system),
                (&state.downloads, &state.hub),
                (state.file_timing, state.terminal_timing.stuck),
            );
            let download = download.await?;
            let sending = Sending {
                target: systems::find(&state.pool, &user, system).await?.target(),
                size: None,
                state,
                user,
                system,
            };
            sending.begin(download, room, place)
        }
    };
    let mut headers = HeaderMap::new();
    let kind = HeaderValue::from_static("application/octet-stream");
    headers.insert(header::CONTENT_TYPE, kind);
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("none"));
    if let Ok(value) = HeaderValue::from_str(&disposition(&name)) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    let direct = HeaderName::from_static("x-accel-buffering");
    headers.insert(direct, HeaderValue::from_static("no"));
    Ok((headers, body).into_response())
}

/// To be saved under this name, and never shown. Browsers take the second one; the first is
/// for programs that know no other.
fn disposition(name: &str) -> String {
    let is_plain = |c: char| c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%') || c == ' ';
    let plain: String = name
        .chars()
        .map(|c| if is_plain(c) { c } else { '_' })
        .collect();
    let mut coded = String::new();
    for byte in name.bytes() {
        match byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            true => coded.push(byte.into()),
            false => coded.push_str(&format!("%{byte:02X}")),
        }
    }
    format!("attachment; filename=\"{plain}\"; filename*=UTF-8''{coded}")
}

/// Records it with what else the person has uploaded or downloaded there within a minute.
async fn add_up(state: &AppState, entry: Entry) -> Result<(), ApiError> {
    let begin = state.pool.begin().await;
    let mut tx = begin.context("cannot record activity")?;
    activity::add_up(&mut tx, entry).await?;
    tx.commit().await.context("cannot record activity")?;
    Ok(())
}

/// A download on its way to a browser.
struct Sending {
    state: AppState,
    user: CurrentUser,
    system: SystemId,
    target: Target,
    /// `None` for a folder.
    size: Option<u64>,
}

impl Sending {
    /// Sends it, whatever becomes of the answer: what was sent is recorded then.
    fn begin(
        self,
        download: Download,
        room: files::DownloadRoom,
        place: Option<Extension<Place>>,
    ) -> Body {
        // The browser's connection has the room until it is closed. In a test there may be
        // none.
        let room = match place {
            Some(Extension(place)) => {
                place.lasts(room);
                None
            }
            None => Some(room),
        };
        let (giver, taker) = files::pipe();
        let open = self.state.sockets.token();
        tokio::spawn(async move {
            self.see_through(download, giver).await;
            drop((room, open));
        });
        taker.into_body()
    }

    async fn see_through(self, download: Download, giver: Giver) {
        let mut sent = 0;
        // All else is dropped at once when one of them is done, and with it the program's
        // input.
        let is_whole = tokio::select! {
            biased;
            () = self.state.stopping.cancelled() => false,
            () = self.may_not_go_on() => false,
            // The last of it may be taken and the answer gone before this is told.
            done = download.run(&giver, &mut sent) => done.is_ok(),
            () = giver.is_gone() => false,
        };
        // If it is not whole the answer breaks off.
        match is_whole {
            true => giver.ends(),
            false => drop(giver),
        }
        let entry = Entry {
            actor: self.user.clone().into(),
            action: match self.size {
                Some(_) => "download_file",
                None => "download_folder",
            },
            target: Some(self.target),
            result: match is_whole {
                true => Outcome::Ok,
                false => Outcome::Failed,
            },
            // Of a file that a browser gets in parts, each is one.
            detail: match self.size {
                Some(size) => json!({ "parts": 1, "bytes": sent, "of": size }),
                None => json!({ "folders": 1, "bytes": sent }),
            },
        };
        if let Err(error) = add_up(&self.state, entry).await {
            tracing::error!("a download is not recorded: {error:?}");
        }
    }

    /// Whether the user may still have files of this system.
    async fn check(&self) -> Result<(), ApiError> {
        let pool = &self.state.pool;
        if !session::still_valid(pool, &self.user.session, Utc::now()).await? {
            return Err(ApiError::Unauthenticated);
        }
        systems::find(pool, &self.user, self.system).await?;
        let levels = settings::find(pool, Some(self.user.id), Some(self.system)).await?;
        match files::why_not(&levels.effective().files, Use::Read) {
            Some(why) => Err(ApiError::Refused(why.into())),
            // While the browser takes nothing, nobody would see that the system's door is shut.
            None => self.state.hub.agent(self.system).map(drop),
        }
    }

    /// Looks from time to time, as with terminals, and completes once the user may not, or
    /// nobody could say so for too long.
    async fn may_not_go_on(&self) {
        let timing = self.state.terminal_timing;
        let mut sure = tokio::time::Instant::now();
        loop {
            let give_up = sure + timing.unchecked;
            let start = tokio::time::Instant::now();
            sleep_until(give_up.min(start + timing.check_every)).await;
            let asked = tokio::time::Instant::now();
            match timeout_at(give_up, self.check()).await {
                Ok(Ok(())) => sure = asked,
                Ok(Err(ApiError::Internal(cause))) => tracing::warn!("{cause:#}"),
                Ok(Err(_)) | Err(_) => return,
            }
        }
    }
}

/// The way to a system for `user`, if it is theirs and the settings let them do this with its
/// files now. With all that the settings let them do. That they use its files is recorded once
/// in 10 minutes, and never which.
async fn admit(
    state: &AppState,
    user: &CurrentUser,
    system: SystemId,
    wanted: Use,
) -> Result<(AgentClient, Files), ApiError> {
    // Before the database is asked anything: it is the same for everybody.
    state.activity_limit.browse(user.id, Instant::now())?;
    admitted(state, user, system, wanted).await
}

/// The same for what was counted.
async fn admitted(
    state: &AppState,
    user: &CurrentUser,
    system: SystemId,
    wanted: Use,
) -> Result<(AgentClient, Files), ApiError> {
    let context = "cannot let somebody use the files of a system";
    let mut tx = state.pool.begin().await.context(context)?;
    let user = authorize_change(&mut tx, user, Access::SignedIn, None).await?;
    let system = systems::find(&mut *tx, &user, system).await?;
    let levels = settings::find(&mut *tx, Some(user.id), Some(system.id)).await?;
    let applied = levels.effective().files;
    if let Some(why) = files::why_not(&applied, wanted) {
        return Err(ApiError::Refused(why.into()));
    }
    let agent = state.hub.agent(system.id).map_err(|error| match error {
        // With its code: a page offers to start the system.
        ApiError::Unavailable(_) => ApiError::File(Problem::NotConnected),
        other => other,
    })?;
    let browsing = Browsing::new(&user, system.id);
    let is_first = state.activity_limit.is_first_look(browsing, Instant::now());
    if is_first {
        let entry = Entry {
            actor: user.into(),
            action: "open_files",
            target: Some(system.target()),
            result: Outcome::Ok,
            detail: json!({}),
        };
        activity::record(&mut tx, entry).await?;
    }
    tx.commit().await.context(context)?;
    if is_first {
        state.activity_limit.browsed(browsing, Instant::now());
    }
    Ok((agent, applied.value.unwrap_or_default()))
}
