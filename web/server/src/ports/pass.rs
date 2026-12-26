//! What is answered at the address of a port. **Nobody there has proven anything yet**, and
//! every answer that is not for somebody who was let in is the same for each name, also for
//! one that no port has.

use std::sync::Arc;

use axum::body::to_bytes;
use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use chrono::Utc;
use tokio::time::timeout;

use super::{ask, redeem, rules, Code, NotAdmitted, PortToken};
use crate::client_address;
use crate::error::ApiError;
use crate::hosts::PortName;
use crate::AppState;

const OPEN: &str = "/.triple-c/open";
const ENTER: &str = "/.triple-c/enter";
const SCRIPT: &str = "/.triple-c/enter.js";
/// More than a code has.
const LONGEST_BODY: usize = 128;
const KIND: &str = "sec-fetch-dest";

/// Answers a request to the port called `name`, which did not cross the network in the
/// clear.
pub async fn answer(state: AppState, name: PortName, request: Request) -> Response {
    let answer = match rules::is_reserved(request.uri().path()) {
        true => way_in(&state, &name, request).await,
        false => pass(&state, &name, request).await,
    };
    answer.unwrap_or_else(IntoResponse::into_response)
}

/// Whatever is the service's own at this address.
async fn way_in(state: &AppState, name: &PortName, request: Request) -> Result<Response, ApiError> {
    let is_get = matches!(*request.method(), Method::GET | Method::HEAD);
    let script = [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")];
    match request.uri().path() {
        OPEN if is_get => match is_whole_page(request.headers()) {
            true => lead(state, name, request.headers(), "/"),
            // A page beside it could else fill the browser with cookies.
            false => Err(ApiError::Forbidden),
        },
        ENTER if is_get => Ok(Html(include_str!("../../static/enter.html")).into_response()),
        SCRIPT if is_get => Ok((script, include_str!("../../static/enter.js")).into_response()),
        ENTER if request.method() == Method::POST => enter(state, name, request).await,
        _ => Err(ApiError::NotFound),
    }
}

/// Everything else, which is the program's.
async fn pass(state: &AppState, name: &PortName, request: Request) -> Result<Response, ApiError> {
    let (headers, trusted) = (request.headers(), &state.config.trusted_proxies);
    let address = client_address::from_request(request.extensions(), headers, trusted);
    let Err(why) = state.ports.admit(state, name, headers, address).await else {
        // Nothing is passed on yet.
        return Err(ApiError::Unavailable("the system is not connected"));
    };
    // Nobody is asked for this, so it is for whoever has to wait too.
    let is_page = *request.method() == Method::GET
        && !headers.contains_key(header::UPGRADE)
        && is_whole_page(headers);
    if is_page && why != NotAdmitted::NotNow {
        let path = request.uri().path_and_query();
        let path = path.map_or("/", |path| path.as_str());
        return lead(state, name, headers, path);
    }
    Err(why.into())
}

/// Whether a browser wants to show the answer as a page of its own. Older ones do not say.
fn is_whole_page(headers: &HeaderMap) -> bool {
    let mut kinds = headers.get_all(KIND).iter();
    kinds.all(|kind| kind == "document")
}

/// Sends the browser to the service, to come back to `path` with a code. Asks no database,
/// so nobody can find out from it which names there are.
fn lead(
    state: &AppState,
    name: &PortName,
    headers: &HeaderMap,
    path: &str,
) -> Result<Response, ApiError> {
    let public_url = &state.config.public_url;
    let asked = ask(headers, public_url)?;
    let path = if rules::is_safe_path(path) { path } else { "/" };
    let public = public_url.as_str().trim_end_matches('/');
    let to = format!(
        "{public}/port#{}.{}{path}",
        name.as_str(),
        asked.hash.in_fragment()
    );
    let mut to = HeaderValue::try_from(to).map_err(|_| ApiError::NotFound)?;
    to.set_sensitive(true);
    let headers = [(header::LOCATION, to), (header::SET_COOKIE, asked.cookie)];
    Ok((StatusCode::SEE_OTHER, headers).into_response())
}

/// Takes a code, and lets the browser in. Its page is the service's own, at this address.
async fn enter(state: &AppState, name: &PortName, request: Request) -> Result<Response, ApiError> {
    let domain = state.config.ports_domain.as_ref();
    let origin = domain.ok_or(ApiError::NotFound)?.origin(name);
    let mut origins = request.headers().get_all(header::ORIGIN).iter();
    let is_own = matches!((origins.next(), origins.next()), (Some(one), None) if *one == *origin);
    if !is_own {
        return Err(ApiError::Unauthenticated);
    }
    let trusted = &state.config.trusted_proxies;
    let address = client_address::from_request(request.extensions(), request.headers(), trusted);
    let (parts, body) = request.into_parts();
    let body = timeout(state.body_timeout, to_bytes(body, LONGEST_BODY)).await;
    let body = body.map_err(|_| ApiError::Timeout)?;
    let code = body
        .ok()
        .and_then(|body| Code::parse(std::str::from_utf8(&body).ok()?));
    // There is nothing to look up for what has another form.
    let code = code.ok_or(ApiError::Unauthenticated)?;
    let place = state.ports.may_try(name, &code, address)?;
    let config = state.config.clone();
    let (at, given) = (name.clone(), Arc::new(code));
    let code = given.clone();
    let work = move |mut tx| async move {
        let public_url = &config.public_url;
        let token = redeem(&mut tx, &at, &code, &parts.headers, public_url, Utc::now()).await?;
        Ok((token, tx))
    };
    let name = name.clone();
    let then = move |state: &AppState, token: &Option<PortToken>| {
        state.ports.tried(&name, &given, address, token.as_ref());
        drop(place);
    };
    let token = state.ports.change(state, work, then).await?;
    let token = token.ok_or(ApiError::Unauthenticated)?;
    let config = &state.config;
    let cookie = token.cookie(config.session_max_age, &config.public_url);
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}
