//! Whoever asks for something that is in an [`super::Area`].

use anyhow::anyhow;
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use uuid::Uuid;

use super::{Area, CurrentToken, CurrentUser};
use crate::activity::Actor;
use crate::error::ApiError;

/// A person, or a program with a token. What needs a person takes a
/// [`CurrentUser`] instead, which no token can become.
#[derive(Debug, Clone)]
pub enum Principal {
    User(CurrentUser),
    Token(CurrentToken),
}

impl Principal {
    /// Of the user or of the token: what limits count by, and never whose
    /// something is.
    pub fn id(&self) -> Uuid {
        match self {
            Principal::User(user) => user.id,
            Principal::Token(token) => token.id,
        }
    }

    /// The person who asks. A token is nobody, also not whoever made it.
    pub fn user_id(&self) -> Option<Uuid> {
        match self {
            Principal::User(user) => Some(user.id),
            Principal::Token(_) => None,
        }
    }

    /// Whether they may do here what an admin may. That is so for a token that may
    /// change the area of the route it was let in to.
    pub fn is_admin(&self) -> bool {
        match self {
            Principal::User(user) => user.is_admin,
            Principal::Token(token) => token.may_change(),
        }
    }

    /// Whether they see everything shared. A token was let in to do so.
    pub fn sees_all(&self) -> bool {
        match self {
            Principal::User(user) => user.is_admin,
            Principal::Token(_) => true,
        }
    }

    /// Whether they may also read what is in another area than the route's.
    pub fn may_read(&self, area: Area) -> bool {
        match self {
            Principal::User(user) => user.is_admin,
            Principal::Token(token) => token.areas.may_read(area),
        }
    }

    pub fn groups(&self) -> &[String] {
        match self {
            Principal::User(user) => &user.groups,
            Principal::Token(_) => &[],
        }
    }

    /// What they are called where nothing else says that it was a token.
    pub fn label(&self) -> String {
        match self {
            Principal::User(user) => user.label.clone(),
            Principal::Token(token) => format!("API token {}", token.name),
        }
    }
}

impl From<CurrentUser> for Principal {
    fn from(user: CurrentUser) -> Principal {
        Principal::User(user)
    }
}

impl From<Principal> for Actor {
    fn from(principal: Principal) -> Actor {
        match principal {
            Principal::User(user) => user.into(),
            Principal::Token(token) => Actor {
                id: Some(token.id),
                label: token.name,
                address: token.address,
                token_of: Some(token.maker),
            },
        }
    }
}

impl<S: Sync> FromRequestParts<S> for Principal {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiError> {
        let extensions = &parts.extensions;
        if let Some(token) = extensions.get::<CurrentToken>() {
            return Ok(Principal::Token(token.clone()));
        }
        let user = extensions.get::<CurrentUser>().cloned();
        user.map(Principal::User)
            .ok_or_else(|| ApiError::Internal(anyhow!("a route asked who it is, and nobody is")))
    }
}
