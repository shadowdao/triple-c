//! What people do with notes, on the page: with their own, and as members with those of
//! their teams. Only here can anything be published, and that takes a session.
//!
//! What is refused is told to a person, and never quotes a note. Each change locks in
//! this order: the user (which [`crate::auth::authorize_change`] did), the team, the
//! person's notes, the team's notes.

use anyhow::Context;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::{
    columns, hold, is_too_much, joins, keep_version, may_read, project, search, size, text, titled,
    Note, Owner, Row, MIB,
};
use crate::error::ApiError;
use crate::secrets::SHARED_FOR;
use crate::teams::{is_manager, is_member, may_share};

/// How many notes a list has at most.
pub const PAGE: usize = 50;
/// How many projects one can choose from.
const PROJECTS: i64 = 100;
/// How many notes and versions, and about how many bytes of them, are read for a part
/// of an export.
const PART: i64 = 100;
const PART_BYTES: i64 = 110 * 1024;

/// What [`Full`] has beside [`columns`]: with whether `$1` can delete it for good, and is
/// in the team that it is proposed for.
macro_rules! more {
    () => {
        concat!(
            "n.team_id, n.proposed_for AS proposed_id, n.deleted_at,
             (n.user_id IS NOT NULL OR n.published_by IS NOT DISTINCT FROM $1
              OR EXISTS (SELECT 1 FROM users u JOIN teams t ON t.id = n.team_id
                         WHERE u.id = $1 AND ",
            is_manager!(),
            ")) AS can_erase,
             EXISTS (SELECT 1 FROM users u JOIN teams t ON t.id = n.proposed_for
                     WHERE u.id = $1 AND ",
            is_member!(),
            " AND ",
            may_share!("$2"),
            ") AS can_publish"
        )
    };
}

#[derive(sqlx::FromRow)]
struct Full {
    #[sqlx(flatten)]
    row: Row,
    team_id: Option<Uuid>,
    proposed_id: Option<Uuid>,
    deleted_at: Option<DateTime<Utc>>,
    can_erase: bool,
    can_publish: bool,
}

impl Full {
    fn owner(&self) -> Owner {
        match (self.row.user_id, self.team_id) {
            (_, Some(team)) => Owner::Team(team),
            (user, None) => Owner::Person(user.unwrap_or_default()),
        }
    }
}

/// A note as the page shows it. One that was deleted is there too, for a while.
#[derive(Debug)]
pub struct Shown {
    pub note: Note,
    pub team: Option<Uuid>,
    pub proposed_for: Option<Uuid>,
    /// Whether the reader is in that team now.
    pub can_publish: bool,
    pub deleted_at: Option<DateTime<Utc>>,
    pub can_erase: bool,
}

impl From<Full> for Shown {
    fn from(full: Full) -> Shown {
        Shown {
            team: full.team_id,
            proposed_for: full.proposed_id,
            can_publish: full.can_publish,
            deleted_at: full.deleted_at,
            can_erase: full.can_erase,
            note: full.row.into(),
        }
    }
}

/// What came of a change, for the activity log.
#[derive(Debug)]
pub struct Changed {
    pub id: Uuid,
    pub version: i32,
    /// Its ID and name, if it is a team's.
    pub team: Option<(Uuid, String)>,
}

/// Which notes to list.
#[derive(Default)]
pub struct Wanted {
    /// All of these are in it, or what begins with them.
    pub words: Option<String>,
    pub team: Option<Uuid>,
    pub is_own: bool,
    /// Empty for those without one.
    pub project: Option<String>,
    pub is_deleted: bool,
    pub is_proposed: bool,
    /// Those that come after this one.
    pub after: Option<(DateTime<Utc>, Uuid)>,
}

pub struct List {
    /// The latest first, each with an excerpt in place of its text.
    pub notes: Vec<Shown>,
    /// What to give as `after` for more, if there are any.
    pub next: Option<(DateTime<Utc>, Uuid)>,
}

async fn find(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Full, ApiError> {
    let found: Option<Full> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", ",
        more!(),
        " FROM notes n ",
        joins!(),
        " WHERE n.id = $3 AND ",
        may_read!()
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot read a note")?;
    found.ok_or(ApiError::NotFound)
}

/// The note, and what the team has under its title if it is proposed for one.
pub async fn show(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<(Shown, Option<Shown>), ApiError> {
    let note = find(tx, user, id, now).await?;
    let mut there = None;
    if let (Some(team), true) = (note.proposed_id, note.can_publish) {
        let project = for_team(note.row.project.as_deref());
        let id = titled(tx, Owner::Team(team), project, &note.row.title, None).await?;
        if let Some(id) = id {
            there = Some(find(tx, user, id, now).await?.into());
        }
    }
    Ok((note.into(), there))
}

/// What a team is told of a project: not the name of a folder, which two people can
/// have for different things.
fn for_team(project: Option<&str>) -> Option<&str> {
    project.filter(|project| !project.starts_with(project::FOLDER))
}

pub async fn list(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    wanted: &Wanted,
    now: DateTime<Utc>,
) -> Result<List, ApiError> {
    let words = match &wanted.words {
        Some(words) => {
            let words = search::apart(words);
            if !words.chars().any(char::is_alphanumeric) {
                return Err(ApiError::Invalid(
                    "words must have a word or a number in it".into(),
                ));
            }
            Some(words)
        }
        None => None,
    };
    let (after, last) = wanted.after.unzip();
    let found: Vec<Full> = sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        ", ",
        more!(),
        " FROM notes n ",
        joins!(),
        " WHERE (n.deleted_at IS NOT NULL) = $3 AND ($4::uuid IS NULL OR n.team_id = $4)
             AND (NOT $5 OR n.user_id IS NOT NULL)
             AND ($6::text IS NULL OR coalesce(n.project, '') = $6)
             AND (NOT $7 OR n.proposed_for IS NOT NULL)
             AND ($8::text IS NULL OR n.search @@ (
                 SELECT string_agg(quote_literal(lexeme)
                     || CASE WHEN length(lexeme) > 1 THEN ':*' ELSE '' END, ' & ')::tsquery
                 FROM (SELECT lexeme FROM unnest(to_tsvector('simple'::regconfig, $8))
                       ORDER BY positions[1] LIMIT 16) words))
             AND ($9::timestamptz IS NULL
                  OR (coalesce(n.deleted_at, n.changed_at), n.id) < ($9, $10))
             AND ",
        may_read!(),
        " ORDER BY coalesce(n.deleted_at, n.changed_at) DESC, n.id DESC LIMIT $11"
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(wanted.is_deleted)
    .bind(wanted.team)
    .bind(wanted.is_own)
    // The database takes no such sign, and no project has it.
    .bind(wanted.project.as_ref().map(|one| one.replace('\0', " ")))
    .bind(wanted.is_proposed)
    .bind(&words)
    .bind(after)
    .bind(last)
    .bind(PAGE as i64 + 1)
    .fetch_all(&mut **tx)
    .await
    .context("cannot list notes")?;
    let words: Vec<String> = words
        .iter()
        .flat_map(|words| words.split_whitespace())
        .map(str::to_lowercase)
        .collect();
    let are_more = found.len() > PAGE;
    let notes = found.into_iter().take(PAGE).map(|full| {
        let mut shown = Shown::from(full);
        shown.note.text = search::excerpt(&shown.note.text, &words);
        shown
    });
    let notes: Vec<Shown> = notes.collect();
    let last = notes.last().filter(|_| are_more);
    let next = last.map(|last| {
        let at = last.deleted_at.unwrap_or(last.note.changed_at);
        (at, last.note.id)
    });
    Ok(List { notes, next })
}

/// The teams whose notes the user can read, by name.
pub async fn teams(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    now: DateTime<Utc>,
) -> anyhow::Result<Vec<(Uuid, String)>> {
    let teams: Vec<(Uuid, String)> = sqlx::query_as(concat!(
        "SELECT t.id, t.name FROM users u JOIN teams t ON ",
        is_member!(),
        " WHERE u.id = $1 AND ",
        may_share!("$2"),
        " ORDER BY t.name, t.id"
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .fetch_all(&mut **tx)
    .await
    .context("cannot list the teams of a user")?;
    let shown = |(id, name): (Uuid, String)| (id, text::shown(&name));
    Ok(teams.into_iter().map(shown).collect())
}

/// The projects of the notes that the user can read, by name: of many those with the
/// latest changes.
pub async fn projects(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    now: DateTime<Utc>,
) -> anyhow::Result<Vec<String>> {
    let mut projects: Vec<String> = sqlx::query_scalar(concat!(
        "SELECT n.project FROM notes n WHERE n.project IS NOT NULL AND ",
        may_read!(),
        " GROUP BY n.project ORDER BY max(n.changed_at) DESC LIMIT $3"
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(PROJECTS)
    .fetch_all(&mut **tx)
    .await
    .context("cannot list the projects of notes")?;
    projects.sort_unstable();
    Ok(projects)
}

/// How many proposals wait for the user.
pub async fn waiting(pool: &PgPool, user: Uuid) -> anyhow::Result<i64> {
    sqlx::query_scalar(
        "SELECT count(*) FROM notes
         WHERE user_id = $1 AND proposed_for IS NOT NULL AND deleted_at IS NULL",
    )
    .bind(user)
    .fetch_one(pool)
    .await
    .context("cannot count the proposals of a user")
}

/// What a note said before, or what it says in an export.
#[derive(sqlx::FromRow)]
pub struct Version {
    pub id: Uuid,
    pub version: i32,
    pub project: Option<String>,
    pub title: String,
    pub text: String,
    pub by_agent: bool,
    pub terminal: Option<Uuid>,
    pub system_name: Option<String>,
    pub changed_at: DateTime<Utc>,
    pub person: Option<String>,
    pub team_id: Option<Uuid>,
    pub team: Option<String>,
    pub published_by: Option<String>,
    pub deleted_at: Option<DateTime<Utc>>,
    pub is_old: bool,
}

impl Version {
    /// What others are called, with a sign in place of what cannot be seen.
    fn visible(mut self) -> Version {
        for name in [
            &mut self.system_name,
            &mut self.person,
            &mut self.team,
            &mut self.published_by,
        ] {
            *name = name.take().map(|name| text::shown(&name));
        }
        self
    }
}

/// The columns of a [`Version`], from `note_versions v`, its note `n` and [`joins`].
macro_rules! old {
    () => {
        concat!(
            "n.id, v.version, n.project, v.title, v.text, v.by_agent, v.terminal, v.system_name,
             v.changed_at, (SELECT ",
            crate::users::called!("wrote"),
            " FROM users wrote WHERE wrote.id = v.by_user) AS person,
             n.team_id, team.name AS team, ",
            crate::users::called!("publisher"),
            " AS published_by, n.deleted_at, true AS is_old"
        )
    };
}

/// What the note said before, the latest first; or only that `version`.
pub async fn versions(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    version: Option<i32>,
    now: DateTime<Utc>,
) -> Result<Vec<Version>, ApiError> {
    // It can have none.
    find(tx, user, id, now).await?;
    let versions: Vec<Version> = sqlx::query_as(concat!(
        "SELECT ",
        old!(),
        " FROM note_versions v JOIN notes n ON n.id = v.note_id ",
        joins!(),
        " WHERE n.id = $3 AND ($4::int IS NULL OR v.version = $4) AND ",
        may_read!(),
        " ORDER BY v.version DESC"
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(id)
    .bind(version)
    .fetch_all(&mut **tx)
    .await
    .context("cannot read what a note said before")?;
    if version.is_some() && versions.is_empty() {
        return Err(ApiError::NotFound);
    }
    Ok(versions.into_iter().map(Version::visible).collect())
}

/// Some of all that the user can read, deleted notes and old versions too, from after
/// this note and version on. None if there is no more.
pub async fn export(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    after: Option<(Uuid, i32)>,
    now: DateTime<Utc>,
) -> Result<Vec<Version>, ApiError> {
    let (note, version) = after.unzip();
    let part: Vec<Version> = sqlx::query_as(concat!(
        // First those that the user can read, through the indexes: in the order of their
        // IDs the database would go through everybody's.
        "WITH readable AS MATERIALIZED (
             SELECT n.id FROM notes n WHERE ($3::uuid IS NULL OR n.id >= $3) AND ",
        may_read!(),
        // The first can have nothing more, and each other one has a row. The versions are
        // looked up for each note, or the database could read those of everybody.
        "), these AS MATERIALIZED (SELECT id FROM readable ORDER BY id LIMIT $5 + 1)
         SELECT * FROM (
             SELECT *, sum(octet_length(title) + octet_length(text))
                 OVER (ORDER BY id, version DESC ROWS UNBOUNDED PRECEDING)
                 - octet_length(title) - octet_length(text) AS before
             FROM (
                 (SELECT n.id, n.version, n.project, n.title, n.text, n.by_agent, n.terminal,
                      n.system_name, n.changed_at, ",
        crate::users::called!("author"),
        " AS person, n.team_id, team.name AS team, ",
        crate::users::called!("publisher"),
        " AS published_by, n.deleted_at, false AS is_old
                  FROM these JOIN notes n ON n.id = these.id ",
        joins!(),
        "         WHERE $3::uuid IS NULL OR n.id > $3 OR n.version < $4
                  ORDER BY n.id LIMIT $5)
                 UNION ALL
                 (SELECT ",
        old!(),
        "         FROM these JOIN notes n ON n.id = these.id
                      CROSS JOIN LATERAL (
                          SELECT * FROM note_versions v WHERE v.note_id = these.id
                              AND ($3::uuid IS NULL OR these.id > $3 OR v.version < $4)
                          ORDER BY v.version DESC LIMIT $5
                      ) v ",
        joins!(),
        "         ORDER BY n.id, v.version DESC LIMIT $5)
                 ORDER BY id, version DESC LIMIT $5
             ) both_kinds
         ) measured WHERE before < $6 ORDER BY id, version DESC"
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(note)
    .bind(version)
    .bind(PART)
    .bind(PART_BYTES)
    .fetch_all(&mut **tx)
    .await
    .context("cannot read notes for an export")?;
    Ok(part.into_iter().map(Version::visible).collect())
}

/// The name of the team, if the user is in it now. It stays, and so do its groups, until
/// `tx` ends.
async fn member(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    team: Uuid,
    now: DateTime<Utc>,
) -> anyhow::Result<Option<String>> {
    // Locked first and asked then: while it waits, somebody can give it another group.
    sqlx::query("SELECT 1 FROM teams WHERE id = $1 FOR SHARE")
        .bind(team)
        .execute(&mut **tx)
        .await
        .context("cannot hold a team")?;
    sqlx::query_scalar(concat!(
        "SELECT t.name FROM users u JOIN teams t ON ",
        is_member!(),
        " WHERE u.id = $1 AND t.id = $3 AND ",
        may_share!("$2")
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(team)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look up whether a user is in a team")
}

/// The note, held for a change, with the name of its team.
async fn held(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<(Full, Option<String>), ApiError> {
    // Whose it is never changes.
    let owner = find(tx, user, id, now).await?.owner();
    let team = match owner {
        Owner::Team(team) => Some(
            member(tx, user, team, now)
                .await?
                .ok_or(ApiError::NotFound)?,
        ),
        Owner::Person(_) => None,
    };
    hold(tx, owner).await?;
    Ok((find(tx, user, id, now).await?, team))
}

fn changed(full: &Full, team: Option<String>, version: i32) -> Changed {
    Changed {
        id: full.row.id,
        version,
        team: full.team_id.zip(team),
    }
}

fn check_version(seen: i32, now: i32) -> Result<(), ApiError> {
    match seen == now {
        true => Ok(()),
        false => Err(ApiError::changed()),
    }
}

fn title_taken() -> ApiError {
    ApiError::Conflict("there is another note with this title already, for the same project".into())
}

async fn check_size(
    tx: &mut Transaction<'_, Postgres>,
    owner: Owner,
    before: i64,
) -> Result<(), ApiError> {
    if !is_too_much(tx, owner, before).await? {
        return Ok(());
    }
    let whose = match owner {
        Owner::Person(_) => "your own notes",
        Owner::Team(_) => "the notes of a team",
    };
    Err(ApiError::Conflict(format!(
        "there is no room for this: {whose} can take {} MiB, with old versions and deleted ones. \
         Delete some for good first",
        owner.room() / MIB
    )))
}

/// What a person writes, checked as what agents write is.
fn checked(title: &str, text: &str) -> Result<(String, String), ApiError> {
    let title = text::title(title).map_err(ApiError::Invalid)?;
    Ok((title, text::text(text).map_err(ApiError::Invalid)?))
}

/// A new note.
pub struct New<'a> {
    pub title: &'a str,
    pub text: &'a str,
    pub project: Option<&'a str>,
    /// Without one it is the person's own.
    pub team: Option<Uuid>,
}

pub async fn add(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    new: New<'_>,
    now: DateTime<Utc>,
) -> Result<Changed, ApiError> {
    let (title, text) = checked(new.title, new.text)?;
    let project = new.project.map(project::label).transpose();
    let project = project.map_err(ApiError::Invalid)?;
    if new.team.is_some() && project.is_some() && for_team(project.as_deref()).is_none() {
        return Err(ApiError::Invalid(
            "a team's note cannot have a folder as its project, since two people can have \
             different ones of that name; give the address of the repository, or none"
                .into(),
        ));
    }
    let team = match new.team {
        Some(team) => {
            let name = member(tx, user, team, now).await?;
            Some((team, name.ok_or(ApiError::NotFound)?))
        }
        None => None,
    };
    let owner = match &team {
        Some((team, _)) => Owner::Team(*team),
        None => Owner::Person(user),
    };
    hold(tx, owner).await?;
    let taken = titled(tx, owner, project.as_deref(), &title, None).await?;
    if taken.is_some() {
        return Err(title_taken());
    }
    let before = size(tx, owner).await?;
    let id = Uuid::new_v4();
    let (own, of_team) = owner.ids();
    sqlx::query(
        "INSERT INTO notes (id, user_id, team_id, project, title, text, by_user, by_agent,
             published_by, created_at, changed_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7, false, CASE WHEN $3 IS NOT NULL THEN $7 END, $8, $8)",
    )
    .bind(id)
    .bind(own)
    .bind(of_team)
    .bind(project)
    .bind(title)
    .bind(text)
    .bind(user)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot add a note")?;
    check_size(tx, owner, before).await?;
    Ok(Changed {
        id,
        version: 1,
        team,
    })
}

/// Gives a note this title and text, which the person made from `version`. If it says
/// that already, it stays as it is, and there is nothing to record.
pub async fn save(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    version: i32,
    (title, text): (&str, &str),
    now: DateTime<Utc>,
) -> Result<Option<Changed>, ApiError> {
    let (title, text) = checked(title, text)?;
    let (note, team) = held(tx, user, id, now).await?;
    if note.deleted_at.is_some() {
        return Err(ApiError::changed());
    }
    if (&title, &text) == (&note.row.title, &note.row.text) {
        return Ok(None);
    }
    check_version(version, note.row.version)?;
    write(tx, user, &note, (&title, &text), now).await?;
    Ok(Some(changed(&note, team, version + 1)))
}

/// Writes a new version for the person and keeps the one before. That ends the time in
/// which an agent's changes count as one.
async fn write(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    note: &Full,
    (title, text): (&str, &str),
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    let (owner, id) = (note.owner(), note.row.id);
    let project = note.row.project.as_deref();
    let taken = titled(tx, owner, project, title, Some(id)).await?;
    if taken.is_some() {
        return Err(title_taken());
    }
    let before = size(tx, owner).await?;
    keep_version(tx, id, None, now).await?;
    sqlx::query(
        "UPDATE notes SET title = $2, text = $3, version = version + 1, by_user = $4,
             by_agent = false, terminal = NULL, system_name = NULL, agent_since = NULL,
             changed_at = $5
         WHERE id = $1",
    )
    .bind(id)
    .bind(title)
    .bind(text)
    .bind(user)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot change a note")?;
    check_size(tx, owner, before).await
}

/// Deletes a note for a while. It is no proposal any more.
pub async fn delete(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    version: i32,
    now: DateTime<Utc>,
) -> Result<Option<Changed>, ApiError> {
    let (note, team) = held(tx, user, id, now).await?;
    check_version(version, note.row.version)?;
    if note.deleted_at.is_some() {
        return Ok(None);
    }
    put_away(tx, id, now).await?;
    Ok(Some(changed(&note, team, version)))
}

async fn put_away(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    now: DateTime<Utc>,
) -> anyhow::Result<()> {
    sqlx::query("UPDATE notes SET deleted_at = $2, proposed_for = NULL WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(&mut **tx)
        .await
        .context("cannot delete a note")?;
    Ok(())
}

/// Brings a deleted note back. With `to`, a note that is there says again what it said
/// in that version: as a new one of the person's, who has read it and chosen it.
pub async fn restore(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    version: i32,
    to: Option<i32>,
    now: DateTime<Utc>,
) -> Result<Option<Changed>, ApiError> {
    let (note, team) = held(tx, user, id, now).await?;
    let Some(to) = to else {
        check_version(version, note.row.version)?;
        if note.deleted_at.is_none() {
            return Ok(None);
        }
        let (title, project) = (&note.row.title, note.row.project.as_deref());
        if titled(tx, note.owner(), project, title, Some(id))
            .await?
            .is_some()
        {
            return Err(ApiError::Conflict(
                "there is another note with this title now, for the same project. Give that one \
                 another title, or delete it, and then bring this one back"
                    .into(),
            ));
        }
        sqlx::query("UPDATE notes SET deleted_at = NULL, agent_since = NULL WHERE id = $1")
            .bind(id)
            .execute(&mut **tx)
            .await
            .context("cannot bring a note back")?;
        return Ok(Some(changed(&note, team, version)));
    };
    if note.deleted_at.is_some() {
        return Err(ApiError::changed());
    }
    check_version(version, note.row.version)?;
    let old = versions(tx, user, id, Some(to), now).await?;
    let old = old.first().ok_or(ApiError::NotFound)?;
    if (&old.title, &old.text) == (&note.row.title, &note.row.text) {
        return Ok(None);
    }
    write(tx, user, &note, (&old.title, &old.text), now).await?;
    Ok(Some(changed(&note, team, version + 1)))
}

/// Removes a note with all its versions.
pub async fn erase(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    version: i32,
    now: DateTime<Utc>,
) -> Result<Changed, ApiError> {
    let (note, team) = held(tx, user, id, now).await?;
    if !note.can_erase {
        return Err(ApiError::Refused(
            "only who published a team's note, and managers who are members, can delete it for good"
                .into(),
        ));
    }
    check_version(version, note.row.version)?;
    sqlx::query("DELETE FROM notes WHERE id = $1")
        .bind(id)
        .execute(&mut **tx)
        .await
        .context("cannot delete a note for good")?;
    Ok(changed(&note, team, version))
}

/// What a person has read as they answer a proposal.
#[derive(Clone, Copy)]
pub struct Proposal {
    pub id: Uuid,
    pub version: i32,
    pub team: Uuid,
}

/// The proposal, held. One that is another by now, or for another team, is refused: an
/// agent can change a note after it has proposed it.
async fn proposal(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    seen: Proposal,
    now: DateTime<Utc>,
) -> Result<Full, ApiError> {
    hold(tx, Owner::Person(user)).await?;
    let note = find(tx, user, seen.id, now).await?;
    if note.deleted_at.is_some() || note.proposed_id.is_none() {
        return Err(ApiError::Conflict(
            "this is no proposal any more: it was answered already, or the note was deleted".into(),
        ));
    }
    if note.proposed_id != Some(seen.team) {
        return Err(ApiError::changed());
    }
    check_version(seen.version, note.row.version)?;
    Ok(note)
}

/// Publishes a proposal: the team gets a note with exactly the title and text that the
/// person saw, or, with `over`, its note under that title gets them, if it is still that
/// one in that version. The person's own note goes to the deleted ones. Its old versions,
/// where its agent ran and the name of a folder stay there.
pub async fn publish(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    seen: Proposal,
    over: Option<(Uuid, i32)>,
    now: DateTime<Utc>,
) -> Result<Changed, ApiError> {
    let name = member(tx, user, seen.team, now).await?;
    let note = proposal(tx, user, seen, now).await?;
    let name = name.ok_or_else(|| {
        ApiError::Refused(
            "you are not in this team any more, or have to sign in again to show that you are"
                .into(),
        )
    })?;
    let owner = Owner::Team(seen.team);
    hold(tx, owner).await?;
    let project = for_team(note.row.project.as_deref());
    let there = titled(tx, owner, project, &note.row.title, None).await?;
    let before = size(tx, owner).await?;
    let published =
        match (there, over) {
            (None, None) => {
                let id = Uuid::new_v4();
                sqlx::query(
                    "INSERT INTO notes (id, team_id, project, title, text, by_user, by_agent,
                     published_by, created_at, changed_at)
                 SELECT $2, $3, $4, title, text, by_user, by_agent, $5, $6, $6
                 FROM notes WHERE id = $1",
                )
                .bind(seen.id)
                .bind(id)
                .bind(seen.team)
                .bind(project)
                .bind(user)
                .bind(now)
                .execute(&mut **tx)
                .await
                .context("cannot publish a note")?;
                Changed {
                    id,
                    version: 1,
                    team: Some((seen.team, name)),
                }
            }
            (Some(id), Some((over, version))) if id == over => {
                let theirs = find(tx, user, id, now).await?;
                check_version(version, theirs.row.version)?;
                keep_version(tx, id, None, now).await?;
                // Who published it first stays, and can still delete it for good.
                sqlx::query(
                "UPDATE notes n SET title = own.title, text = own.text, version = n.version + 1,
                     by_user = own.by_user, by_agent = own.by_agent, changed_at = $3
                 FROM notes own WHERE n.id = $2 AND own.id = $1",
            )
            .bind(seen.id)
            .bind(id)
            .bind(now)
            .execute(&mut **tx)
            .await
            .context("cannot publish a note over another")?;
                Changed {
                    id,
                    version: version + 1,
                    team: Some((seen.team, name)),
                }
            }
            (Some(_), None) => return Err(ApiError::Conflict(
                "the team has a note with this title by now, so nothing was published. Look at \
                 both first"
                    .into(),
            )),
            _ => return Err(ApiError::changed()),
        };
    check_size(tx, owner, before).await?;
    put_away(tx, seen.id, now).await?;
    Ok(published)
}

/// Says no to a proposal. The note stays the person's own. It says so also if they said
/// that before.
pub async fn decline(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    seen: Proposal,
    now: DateTime<Utc>,
) -> Result<(), ApiError> {
    hold(tx, Owner::Person(user)).await?;
    let note = find(tx, user, seen.id, now).await?;
    if note.deleted_at.is_none() && note.proposed_id.is_none() {
        return check_version(seen.version, note.row.version);
    }
    let note = proposal(tx, user, seen, now).await?;
    sqlx::query("UPDATE notes SET proposed_for = NULL WHERE id = $1")
        .bind(note.row.id)
        .execute(&mut **tx)
        .await
        .context("cannot decline a proposal")?;
    Ok(())
}
