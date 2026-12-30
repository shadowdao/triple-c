//! Reading a request's body before its handler runs, within bounds on its size,
//! on the time it takes and on the memory of all bodies together, so that
//! nobody can hold requests open or fill the service with them.

use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, HttpBody};
use axum::extract::{Request, State};
use axum::middleware::Next;
use axum::response::Response;
use bytes::Bytes;
use http_body_util::BodyExt;

use crate::auth::move_pass::CurrentMove;
use crate::auth::{CurrentTerminal, CurrentToken, CurrentUser};
use crate::error::ApiError;
use crate::files::Problem;
use crate::memory::{Bodies, FullLog, NoPlace};

/// What a body may be.
#[derive(Clone)]
pub struct Limits {
    /// The route's [`super::Route::body_limit`].
    pub most: usize,
    /// The route's [`super::Route::is_upload`].
    pub is_upload: bool,
    pub time: Duration,
    pub room: Arc<Bodies>,
    pub full: FullLog,
}

/// Receives the whole body. It has its room, for as much as it may have, from
/// before the first byte is read until the request is answered. Without room it
/// is refused: a request that waited would take memory too.
pub async fn body(
    State(limits): State<Limits>,
    request: Request,
    next: Next,
) -> Result<Response, ApiError> {
    if request.body().is_end_stream() {
        return Ok(next.run(request).await);
    }
    if request.body().size_hint().lower() > limits.most as u64 {
        return Err(ApiError::TooLarge);
    }
    let user = request.extensions().get().map(|user: &CurrentUser| user.id);
    // A token has room of its own, as if it were a user.
    let token = request.extensions().get();
    let user = user.or(token.map(|token: &CurrentToken| token.id));
    let terminal = request.extensions().get();
    let user = user.or(terminal.map(|terminal: &CurrentTerminal| terminal.owner));
    // So has the pass of a move: slow pieces take nothing from what its owner does.
    let current: Option<&CurrentMove> = request.extensions().get();
    let room = match current {
        Some(current) => {
            let owner = current.system.owner_id;
            limits.room.take_of_move(owner, current.id.0, limits.most)
        }
        None => match user.filter(|_| limits.is_upload) {
            Some(user) => limits.room.take_of_upload(user, limits.most),
            None => limits.room.take(user, limits.most),
        },
    };
    let _room = room.map_err(|why| match why {
        NoPlace::OfUser => ApiError::TooMany(Duration::from_secs(1)),
        // As for one that finds no place on its way into a system.
        NoPlace::AtAll if limits.is_upload => ApiError::File(Problem::AllRunning),
        NoPlace::AtAll => {
            limits.full.note("request bodies");
            ApiError::Full
        }
    })?;
    let (parts, body) = request.into_parts();
    let bytes = tokio::time::timeout(limits.time, whole(body, limits.most))
        .await
        .map_err(|_| ApiError::Timeout)??;
    let request = Request::from_parts(parts, Body::from(bytes));
    Ok(next.run(request).await)
}

/// Copies the pieces together: many tiny ones would take far more than what is
/// in them.
async fn whole(mut body: Body, most: usize) -> Result<Bytes, ApiError> {
    let expected = usize::try_from(body.size_hint().lower()).unwrap_or(most);
    let mut whole = Vec::with_capacity(expected.min(most));
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| ApiError::Invalid("the body cannot be read".into()))?;
        let data = frame.data_ref().map_or(&[][..], |data| data);
        if whole.len() + data.len() > most {
            return Err(ApiError::TooLarge);
        }
        whole.extend_from_slice(data);
    }
    Ok(whole.into())
}
