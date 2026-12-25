//! Whether whoever asked for a change may still make it.
//!
//! [`super::guard`] checks before a request's body has arrived, and the body
//! may take its time: by then the user may be blocked, demoted or signed out.

use anyhow::Result;
use chrono::Utc;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{session, token, Access, CurrentToken, CurrentUser, Principal};
use crate::activity::Maker;
use crate::error::ApiError;
use crate::users::{self, Standing};

/// Call in the transaction of every change to state, before anything is read
/// or changed.
///
/// Locks the row of `actor`, and of the user the change is about if there is
/// one, until `tx` ends: in the order of their IDs, so that two changes cannot
/// wait for each other. A `target` that names nobody is for the caller to find.
///
/// Returns the actor as they are now, for what else the change depends on.
/// Fails as unauthenticated if they are blocked or their session is over, and
/// as forbidden if `needs` is [`Access::Admin`] and they are no longer one.
pub async fn authorize_change(
    tx: &mut Transaction<'_, Postgres>,
    actor: &CurrentUser,
    needs: Access,
    target: Option<Uuid>,
) -> Result<CurrentUser, ApiError> {
    let now = lock(tx, actor.id, target).await?;
    if !session::hold(tx, &actor.session, actor.id, Utc::now()).await? {
        return Err(ApiError::Unauthenticated);
    }
    if needs == Access::Admin && !now.is_admin {
        return Err(ApiError::Forbidden);
    }
    Ok(CurrentUser {
        id: now.id,
        is_admin: now.is_admin,
        groups: now.groups,
        label: users::label(now.email, now.display_name, now.subject),
        address: actor.address,
        session: actor.session.clone(),
    })
}

/// [`authorize_change`] for what is in an area, which a token may change too. What
/// is said there of the actor holds for whoever made the token. `needs` is for
/// people: a token must be allowed to change the area of the route.
///
/// Fails as unauthenticated if the token has ended or was revoked, or its maker is
/// blocked, no admin any more or has not signed in for too long. Until `tx` ends,
/// none of that can happen but what time does.
pub async fn authorize_change_in_area(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Principal,
    needs: Access,
    target: Option<Uuid>,
) -> Result<Principal, ApiError> {
    let token = match actor {
        Principal::User(user) => {
            let user = authorize_change(tx, user, needs, target).await?;
            return Ok(Principal::User(user));
        }
        Principal::Token(token) => token,
    };
    let maker = lock(tx, token.maker.id, target).await?;
    let now = Utc::now();
    if !maker.is_admin || maker.last_sign_in + token.sign_in_age <= now {
        return Err(ApiError::Unauthenticated);
    }
    let areas = token::hold(tx, token.id, now).await?;
    let now = CurrentToken {
        areas: areas.ok_or(ApiError::Unauthenticated)?,
        maker: Maker {
            id: maker.id,
            label: users::label(maker.email, maker.display_name, maker.subject),
        },
        ..token.clone()
    };
    if !now.may_change() {
        return Err(ApiError::NotInArea);
    }
    Ok(Principal::Token(now))
}

/// Locks these two as [`authorize_change`] says, and gives the row of `actor`, who
/// must not be blocked.
async fn lock(
    tx: &mut Transaction<'_, Postgres>,
    actor: Uuid,
    target: Option<Uuid>,
) -> Result<Standing, ApiError> {
    let ids: Vec<Uuid> = [Some(actor), target].into_iter().flatten().collect();
    let found = users::lock_rows(tx, &ids).await?;
    found
        .into_iter()
        .find(|row| row.id == actor)
        .filter(|row| !row.blocked)
        .ok_or(ApiError::Unauthenticated)
}
