//! Whether whoever asked for a change may still make it.
//!
//! [`super::guard`] checks before a request's body has arrived, and the body
//! may take its time: by then the user may be blocked, demoted or signed out.

use anyhow::Result;
use chrono::Utc;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

use super::{session, Access, CurrentUser};
use crate::error::ApiError;
use crate::users;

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
    let ids: Vec<Uuid> = [Some(actor.id), target].into_iter().flatten().collect();
    let found = users::lock_rows(tx, &ids).await?;
    let now = found
        .into_iter()
        .find(|row| row.id == actor.id)
        .filter(|row| !row.blocked)
        .ok_or(ApiError::Unauthenticated)?;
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
