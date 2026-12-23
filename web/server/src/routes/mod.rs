//! Every route the service answers, in one table with who may use it.

use axum::extract::Request;
use axum::http::{header, HeaderName, HeaderValue, Method};
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, post, put, MethodRouter};
use axum::{Json, Router};

use crate::auth::{guard, Access, Rule};
use crate::error::ApiError;
use crate::AppState;

mod activity;
mod extract;
mod me;
mod receive;
mod sign_in;
mod users;

/// One method on one path.
pub struct Route {
    /// The only method served, whatever else `handler` answers. GET includes
    /// HEAD.
    pub method: Method,
    pub path: &'static str,
    pub access: Access,
    /// Whether the path names an object someone can own. `tests/access.rs`
    /// checks that such a route hides it from everybody else.
    pub object: bool,
    pub handler: MethodRouter<AppState>,
}

pub fn table() -> Vec<Route> {
    let route = |method, path, access, handler| Route {
        method,
        path,
        access,
        object: false,
        handler,
    };
    vec![
        route(Method::GET, "/healthz", Access::Public, get(healthz)),
        route(Method::GET, "/api/me", Access::SignedIn, get(me::show)),
        route(
            Method::POST,
            "/api/sign-out",
            Access::SignedIn,
            post(me::sign_out),
        ),
        route(
            Method::GET,
            "/auth/sign-in",
            Access::Public,
            get(sign_in::start),
        ),
        route(
            Method::GET,
            "/auth/callback",
            Access::Public,
            get(sign_in::finish),
        ),
        route(Method::GET, "/api/users", Access::Admin, get(users::list)),
        route(
            Method::POST,
            "/api/users/{id}/end-sessions",
            Access::Admin,
            post(users::end_sessions),
        ),
        route(
            Method::PUT,
            "/api/users/{id}/blocked",
            Access::Admin,
            put(users::set_blocked),
        ),
        route(
            Method::GET,
            "/api/activity",
            Access::Admin,
            get(activity::list),
        ),
    ]
}

/// The service's router, built only from [`table`].
pub fn router(state: AppState) -> Router {
    router_from(state, table())
}

/// A router of `routes`, with the access check, the time limit for a request's
/// body and the security headers.
/// Public so that tests can add routes of their own.
pub fn router_from(state: AppState, routes: Vec<Route>) -> Router {
    let mut router = Router::new();
    for route in routes {
        let rule = Rule {
            state: state.clone(),
            method: route.method,
            access: route.access,
        };
        // `layer`, unlike `route_layer`, also covers a handler's fallback.
        // The last one added runs first: nobody's body is read before they
        // are known to be allowed to send one.
        let handler = route
            .handler
            .layer(middleware::from_fn_with_state(
                state.body_timeout,
                receive::body,
            ))
            .layer(middleware::from_fn_with_state(rule, guard));
        router = router.route(route.path, handler);
    }
    router
        .fallback(|| async { ApiError::NotFound })
        // Last, so that it covers the fallback and refused requests too.
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn security_headers(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    let is_private = path == "/api" || path.starts_with("/api/") || path.starts_with("/auth/");
    let mut response = next.run(request).await;
    let mut set = |name: HeaderName, value| {
        response
            .headers_mut()
            .insert(name, HeaderValue::from_static(value));
    };
    set(
        header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; object-src 'none'",
    );
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::REFERRER_POLICY, "same-origin");
    if is_private {
        set(header::CACHE_CONTROL, "no-store");
    }
    response
}

async fn healthz() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}
