//! Notes: what agents learned, for the other agents of their person, and of a team
//! once a person has published it. In people's words, the shared memory;
//! [`crate::memory`] is about something else.
//!
//! Every rule of who may do what is here. Who may read is part of each query, by what
//! the database says at that moment. An agent only ever changes notes of its own
//! person, and nothing here lets it do more.
//!
//! No error quotes a title, a text, a project or a search word, and what has them has
//! no `Debug` that shows them: errors are logged.

use std::fmt;

use anyhow::{Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use crate::auth::CurrentTerminal;
use crate::error::ApiError;
use crate::secrets::SHARED_FOR;
use crate::teams::{is_member, may_share};

mod history;
pub(crate) mod numbers;
pub mod page;
pub mod project;
mod room;
mod search;
mod start;
mod text;

pub(crate) use room::{busy_or, is_passing, to_the_end};
pub use room::{Room, Work};
pub use search::{search, Found, NoSearch, MOST};
pub(crate) use start::{give, VARIABLE};
pub use text::MAX_TEXT;

/// What the notes of one person may take, with old versions and deleted ones.
const ROOM: i64 = 20 * MIB;
/// The same for a team.
const TEAM_ROOM: i64 = 100 * MIB;
const MIB: i64 = 1024 * 1024;
/// What each note and each version counts beside its title and text.
const COST: i32 = 512;
/// How many proposals of one person can wait.
const MOST_PROPOSED: i64 = 20;
/// How many old versions of a note are kept, and for how long.
const VERSIONS: usize = 20;
const VERSIONS_KEPT: TimeDelta = TimeDelta::days(90);
/// How long a deleted note can be brought back.
const DELETED_KEPT: TimeDelta = TimeDelta::days(30);
/// What one terminal changes in this time leaves only the version before all of it.
const ONE_CHANGE: TimeDelta = TimeDelta::hours(1);

/// Whether the user `$1` may read the note `n`. A team's only if they signed in after
/// `$2`. The rule for members is the one for shared secrets.
macro_rules! may_read {
    () => {
        concat!(
            "(n.user_id = (SELECT u.id FROM users u WHERE u.id = $1 AND NOT u.blocked)
              OR n.team_id = ANY(ARRAY(
                  SELECT t.id FROM users u JOIN teams t ON ",
            $crate::teams::is_member!(),
            " WHERE u.id = $1 AND ",
            $crate::teams::may_share!("$2"),
            ")))"
        )
    };
}
use may_read;

/// The columns of a [`Row`], from `notes n` with [`joins`].
macro_rules! columns {
    () => {
        concat!(
            "n.id, n.user_id, n.project, n.title, n.text, n.version, n.by_agent, n.terminal,
             n.system_name, n.agent_since, n.changed_at, team.name AS team,
             proposed.name AS proposed_for, ",
            $crate::users::called!("author"),
            " AS person, ",
            $crate::users::called!("publisher"),
            " AS published_by"
        )
    };
}
use columns;

macro_rules! joins {
    () => {
        "LEFT JOIN teams team ON team.id = n.team_id
         LEFT JOIN teams proposed ON proposed.id = n.proposed_for
         LEFT JOIN users author ON author.id = n.by_user
         LEFT JOIN users publisher ON publisher.id = n.published_by"
    };
}
use joins;

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    user_id: Option<Uuid>,
    project: Option<String>,
    title: String,
    text: String,
    version: i32,
    by_agent: bool,
    terminal: Option<Uuid>,
    system_name: Option<String>,
    agent_since: Option<DateTime<Utc>>,
    changed_at: DateTime<Utc>,
    team: Option<String>,
    proposed_for: Option<String>,
    person: Option<String>,
    published_by: Option<String>,
}

/// A note as whoever may read it sees it. All but `title`, `text` and `project` is what
/// the service knows and not what the note says.
#[derive(Clone)]
pub struct Note {
    pub id: Uuid,
    pub project: Option<String>,
    pub title: String,
    pub text: String,
    pub version: i32,
    /// Its name if it is a team's. Else it is the reader's own.
    pub team: Option<String>,
    /// Who wrote this version, or whose agent.
    pub person: Option<String>,
    pub by_agent: bool,
    pub changed_at: DateTime<Utc>,
    pub published_by: Option<String>,
    /// Where the agent ran. Never known of a team's.
    pub terminal: Option<Uuid>,
    pub system: Option<String>,
    /// The team it is proposed for. Never known of a team's.
    pub proposed_for: Option<String>,
}

impl fmt::Debug for Note {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Note")
            .field("id", &self.id)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

impl From<Row> for Note {
    fn from(row: Row) -> Note {
        let shown = |name: Option<String>| name.map(|name| text::shown(&name));
        Note {
            id: row.id,
            project: row.project,
            title: row.title,
            text: row.text,
            version: row.version,
            team: shown(row.team),
            person: shown(row.person),
            by_agent: row.by_agent,
            changed_at: row.changed_at,
            published_by: shown(row.published_by),
            terminal: row.terminal,
            system: shown(row.system_name),
            proposed_for: shown(row.proposed_for),
        }
    }
}

/// Why nothing was done.
#[derive(Debug)]
pub enum Refused {
    /// In a sentence for whoever asked, which says what to do.
    Because(String),
    /// Somebody was faster. This is the note now.
    Changed(Box<Note>),
    Failed(ApiError),
}

impl From<anyhow::Error> for Refused {
    fn from(cause: anyhow::Error) -> Refused {
        Refused::Failed(cause.into())
    }
}

fn because<T>(why: impl Into<String>) -> Result<T, Refused> {
    Err(Refused::Because(why.into()))
}

/// What came of a change.
#[derive(Debug)]
pub struct Done {
    pub note: Note,
    /// Whether it was like that before.
    pub unchanged: bool,
}

/// Whose note it is and who writes it.
#[derive(Debug, Clone, Copy)]
pub struct Author<'a> {
    pub user: Uuid,
    /// Their agent in this terminal, if it is not they themselves.
    pub agent: Option<&'a CurrentTerminal>,
}

impl<'a> From<&'a CurrentTerminal> for Author<'a> {
    fn from(terminal: &'a CurrentTerminal) -> Author<'a> {
        Author {
            user: terminal.owner,
            agent: Some(terminal),
        }
    }
}

/// The note, if `user` may read it. One that is not theirs is no different from one
/// that is not there.
pub async fn read(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<Note>> {
    let row = row(tx, user, id, now).await?;
    Ok(row.map(Note::from))
}

async fn row(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Option<Row>> {
    sqlx::query_as(concat!(
        "SELECT ",
        columns!(),
        " FROM notes n ",
        joins!(),
        " WHERE n.id = $3 AND n.deleted_at IS NULL AND ",
        may_read!()
    ))
    .bind(user)
    .bind(now - SHARED_FOR)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot read a note")
}

/// Whose notes they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Person(Uuid),
    Team(Uuid),
}

impl Owner {
    /// For `user_id = … OR team_id = …`: one of them is null, which is equal to nothing.
    fn ids(self) -> (Option<Uuid>, Option<Uuid>) {
        match self {
            Owner::Person(id) => (Some(id), None),
            Owner::Team(id) => (None, Some(id)),
        }
    }

    fn room(self) -> i64 {
        match self {
            Owner::Person(_) => ROOM,
            Owner::Team(_) => TEAM_ROOM,
        }
    }
}

/// Until `tx` ends, nobody else changes any of the owner's notes. So whoever comes
/// second sees what the first one did, and sums and titles stay right. Whoever needs two
/// owners holds the person first.
async fn hold(tx: &mut Transaction<'_, Postgres>, owner: Owner) -> Result<()> {
    let key = match owner {
        Owner::Person(id) => format!("notes:{id}"),
        Owner::Team(id) => format!("notes of team:{id}"),
    };
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(key)
        .execute(&mut **tx)
        .await
        .context("cannot hold somebody's notes")?;
    Ok(())
}

/// The author's own note, held for a change.
async fn own(
    tx: &mut Transaction<'_, Postgres>,
    author: Author<'_>,
    id: Uuid,
    now: DateTime<Utc>,
) -> Result<Row, Refused> {
    hold(tx, Owner::Person(author.user)).await?;
    match row(tx, author.user, id, now).await? {
        Some(row) if row.user_id == Some(author.user) => Ok(row),
        Some(_) => because(
            "This note belongs to a team. Agents can only read it: a member changes it on the \
             Memory page. Write a note of your person's own instead, or tell your person.",
        ),
        None => because(NOT_THERE),
    }
}

/// Said of whatever cannot be read, whatever the reason.
pub const NOT_THERE: &str = "There is no note with this ID. Search for it: it may have been \
                             deleted, or the ID is incomplete.";

/// Adds a note to the author's own. If the very same is there already, it stays.
pub async fn add(
    tx: &mut Transaction<'_, Postgres>,
    author: Author<'_>,
    title: &str,
    text: &str,
    project: Option<&str>,
    now: DateTime<Utc>,
) -> Result<Done, Refused> {
    let title = text::title(title).map_err(Refused::Because)?;
    let text = text::text(text).map_err(Refused::Because)?;
    let project = project.map(project::label).transpose();
    let project = project.map_err(Refused::Because)?;
    hold(tx, Owner::Person(author.user)).await?;
    if let Some(id) = titled(
        tx,
        Owner::Person(author.user),
        project.as_deref(),
        &title,
        None,
    )
    .await?
    {
        let there = row(tx, author.user, id, now).await?;
        return match there {
            Some(row) if row.title == title && row.text == text => Ok(Done {
                note: row.into(),
                unchanged: true,
            }),
            _ => because(taken(id)),
        };
    }
    let before = size(tx, Owner::Person(author.user)).await?;
    let id = Uuid::new_v4();
    let agent = author.agent;
    sqlx::query(
        "INSERT INTO notes (id, user_id, project, title, text, by_user, by_agent, terminal,
             system_name, created_at, changed_at)
         VALUES ($1, $2, $3, $4, $5, $2, $6, $7, $8, $9, $9)",
    )
    .bind(id)
    .bind(author.user)
    .bind(project)
    .bind(title)
    .bind(text)
    .bind(agent.is_some())
    .bind(agent.map(|agent| agent.terminal.0))
    .bind(agent.map(|agent| &agent.system_name))
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot add a note")?;
    check_size(tx, author.user, before).await?;
    done(tx, author, id, now, false).await
}

/// What to change in a note.
#[derive(Clone, Copy)]
pub enum Change<'a> {
    /// All of its text, and its title if there is one, made from this version.
    Whole {
        version: i32,
        title: Option<&'a str>,
        text: &'a str,
    },
    /// One passage that is in its text exactly once.
    Passage { old: &'a str, new: &'a str },
}

/// Changes one of the author's own notes and keeps what it said before. If it says that
/// already, it stays as it is, whatever version the change was made from.
pub async fn change(
    tx: &mut Transaction<'_, Postgres>,
    author: Author<'_>,
    id: Uuid,
    change: Change<'_>,
    now: DateTime<Utc>,
) -> Result<Done, Refused> {
    // What would be refused anyway need not wait for others.
    let whole = match change {
        Change::Whole { title, text, .. } => {
            let title = title.map(text::title).transpose();
            let text = text::text(text).map_err(Refused::Because)?;
            Some((title.map_err(Refused::Because)?, text))
        }
        Change::Passage { old, new } => {
            // Together they must fit into a request, as one text does.
            if old.len() + new.len() > MAX_TEXT + 1024 {
                return because(
                    "The two passages are too long together. Replace a shorter one, or give the \
                     whole text with write_note.",
                );
            }
            None
        }
    };
    let row = own(tx, author, id, now).await?;
    let (title, text) = match (whole, change) {
        (Some((title, text)), _) => (title.unwrap_or_else(|| row.title.clone()), text),
        (None, Change::Passage { old, new }) => {
            let changed = replaced(&row.text, &text::lines(old), &text::lines(new));
            let text = changed.map_err(|why| Refused::Because(why.into()))?;
            (
                row.title.clone(),
                text::text(&text).map_err(Refused::Because)?,
            )
        }
        (None, Change::Whole { .. }) => unreachable!("its text was checked"),
    };
    if (&title, &text) == (&row.title, &row.text) {
        return Ok(Done {
            note: row.into(),
            unchanged: true,
        });
    }
    if matches!(change, Change::Whole { version, .. } if version != row.version) {
        return Err(Refused::Changed(Box::new(row.into())));
    }
    let project = row.project.as_deref();
    if let Some(other) = titled(tx, Owner::Person(author.user), project, &title, Some(id)).await? {
        return because(taken(other));
    }
    let before = size(tx, Owner::Person(author.user)).await?;
    let agent = author.agent;
    // Whether this is one more of the changes that the same terminal just made.
    let same_agent = agent.is_some() && agent.map(|agent| agent.terminal.0) == row.terminal;
    let since = row
        .agent_since
        .filter(|since| same_agent && now - *since < ONE_CHANGE);
    if since.is_none() {
        keep_version(tx, id, agent.map(|agent| agent.terminal.0), now).await?;
    }
    sqlx::query(
        "UPDATE notes SET title = $2, text = $3, version = version + 1, by_user = $4,
             by_agent = $5, terminal = $6, system_name = $7, agent_since = $8, changed_at = $9
         WHERE id = $1",
    )
    .bind(id)
    .bind(title)
    .bind(text)
    .bind(author.user)
    .bind(agent.is_some())
    .bind(agent.map(|agent| agent.terminal.0))
    .bind(agent.map(|agent| &agent.system_name))
    .bind(agent.map(|_| since.unwrap_or(now)))
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot change a note")?;
    check_size(tx, author.user, before).await?;
    done(tx, author, id, now, false).await
}

/// Puts what a note says into its history, now that the agent in `terminal` changes it, or
/// a person. If there are too many then, [`history::goes_first`] says which one goes.
async fn keep_version(
    tx: &mut Transaction<'_, Postgres>,
    id: Uuid,
    terminal: Option<Uuid>,
    now: DateTime<Utc>,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO note_versions (note_id, version, title, text, by_user, by_agent, terminal,
             system_name, changed_at, replaced_at)
         SELECT id, version, title, text, by_user, by_agent, terminal, system_name, changed_at, $2
         FROM notes WHERE id = $1",
    )
    .bind(id)
    .bind(now)
    .execute(&mut **tx)
    .await
    .context("cannot keep a version of a note")?;
    let mut versions: Vec<history::Version> = sqlx::query_as(
        "SELECT version, by_agent, terminal, replaced_at FROM note_versions
         WHERE note_id = $1 ORDER BY version",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await
    .context("cannot list the versions of a note")?;
    let mut gone = Vec::new();
    while versions.len() > VERSIONS {
        let first = history::goes_first(&versions, terminal);
        gone.extend(first);
        versions.retain(|one| Some(one.version) != first);
    }
    sqlx::query("DELETE FROM note_versions WHERE note_id = $1 AND version = ANY($2)")
        .bind(id)
        .bind(gone)
        .execute(&mut **tx)
        .await
        .context("cannot remove old versions of a note")?;
    Ok(())
}

/// Deletes one of the author's own notes if it is still at `version`. It can be brought
/// back for a while, but is no proposal any more.
pub async fn delete(
    tx: &mut Transaction<'_, Postgres>,
    author: Author<'_>,
    id: Uuid,
    version: i32,
    now: DateTime<Utc>,
) -> Result<(), Refused> {
    let row = own(tx, author, id, now).await?;
    if row.version != version {
        return Err(Refused::Changed(Box::new(row.into())));
    }
    sqlx::query("UPDATE notes SET deleted_at = $2, proposed_for = NULL WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(&mut **tx)
        .await
        .context("cannot delete a note")?;
    Ok(())
}

/// Proposes one of the author's own notes for the team with this name, whose member they
/// are. That changes nothing for the team: only its person sees it.
pub async fn propose(
    tx: &mut Transaction<'_, Postgres>,
    author: Author<'_>,
    id: Uuid,
    team: &str,
    now: DateTime<Utc>,
) -> Result<Done, Refused> {
    let row = own(tx, author, id, now).await?;
    let teams: Vec<(Uuid, String)> = sqlx::query_as(concat!(
        "SELECT t.id, t.name FROM users u JOIN teams t ON ",
        is_member!(),
        " WHERE u.id = $1 AND ",
        may_share!("$2"),
        " ORDER BY t.name, t.id"
    ))
    .bind(author.user)
    .bind(now - SHARED_FOR)
    .fetch_all(&mut **tx)
    .await
    .context("cannot list the teams of a user")?;
    // As they are shown, since that is what an agent has.
    let teams: Vec<(Uuid, String)> = teams
        .into_iter()
        .map(|(id, name)| (id, text::shown(&name)))
        .collect();
    if teams.is_empty() {
        return because(
            "Your person is in no team now. Somebody who is in one may have to sign in again.",
        );
    }
    let asked = team.trim();
    let list = |teams: &[&(Uuid, String)]| {
        let names: Vec<&str> = teams.iter().map(|(_, name)| &**name).take(20).collect();
        names.join(", ")
    };
    let mut named: Vec<_> = teams.iter().filter(|(_, name)| name == asked).collect();
    if named.is_empty() {
        let lower = asked.to_lowercase();
        let is_named = |name: &str| name.to_lowercase() == lower;
        named = teams.iter().filter(|(_, name)| is_named(name)).collect();
    }
    let (team, name) = match named[..] {
        [team] => team,
        [] => {
            let all: Vec<_> = teams.iter().collect();
            return because(format!(
                "Your person is in no team of that name. Theirs are: {}.",
                list(&all)
            ));
        }
        _ => {
            return because(format!(
                "More than one team of your person has that name. Give it exactly as it is \
                 written here: {}. If they are the same, an admin has to rename one.",
                list(&named)
            ));
        }
    };
    if row
        .proposed_for
        .as_ref()
        .map(|name| text::shown(name))
        .as_ref()
        == Some(name)
    {
        return done(tx, author, id, now, true).await;
    }
    let waiting: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notes
         WHERE user_id = $1 AND proposed_for IS NOT NULL AND deleted_at IS NULL AND id <> $2",
    )
    .bind(author.user)
    .bind(id)
    .fetch_one(&mut **tx)
    .await
    .context("cannot count the proposals of a user")?;
    if waiting >= MOST_PROPOSED {
        return because(format!(
            "{MOST_PROPOSED} proposals are waiting for your person already. Tell them: they \
             decide on the Memory page."
        ));
    }
    sqlx::query("UPDATE notes SET proposed_for = $2 WHERE id = $1")
        .bind(id)
        .bind(team)
        .execute(&mut **tx)
        .await
        .context("cannot propose a note")?;
    done(tx, author, id, now, false).await
}

async fn done(
    tx: &mut Transaction<'_, Postgres>,
    author: Author<'_>,
    id: Uuid,
    now: DateTime<Utc>,
    unchanged: bool,
) -> Result<Done, Refused> {
    match read(tx, author.user, id, now).await? {
        Some(note) => Ok(Done { note, unchanged }),
        // Their owner was blocked in the meantime.
        None => because(NOT_THERE),
    }
}

/// Which of the owner's notes about this project has the title already.
async fn titled(
    tx: &mut Transaction<'_, Postgres>,
    owner: Owner,
    project: Option<&str>,
    title: &str,
    but: Option<Uuid>,
) -> Result<Option<Uuid>> {
    let (user, team) = owner.ids();
    sqlx::query_scalar(
        "SELECT id FROM notes WHERE (user_id = $1 OR team_id = $5)
             AND project IS NOT DISTINCT FROM $2
             AND lower(title) = lower($3) AND deleted_at IS NULL AND id IS DISTINCT FROM $4",
    )
    .bind(user)
    .bind(project)
    .bind(title)
    .bind(but)
    .bind(team)
    .fetch_optional(&mut **tx)
    .await
    .context("cannot look for a title")
}

fn taken(id: Uuid) -> String {
    format!(
        "There is a note with this title already, with the ID {id}. Read it and change that one, \
         or choose another title."
    )
}

/// `text` with `new` in place of `old`.
fn replaced(text: &str, old: &str, new: &str) -> Result<String, &'static str> {
    if old.is_empty() {
        return Err("The old passage is empty. Copy it from the note.");
    }
    // One that overlaps itself is there more than once too.
    let first = text.find(old).ok_or(
        "The old passage is not in the note as it is now. Read the note again and copy the \
         passage exactly.",
    )?;
    if text.rfind(old) != Some(first) {
        return Err(
            "The old passage is in the note more than once. Give more of what is around it.",
        );
    }
    Ok([&text[..first], new, &text[first + old.len()..]].concat())
}

/// How much the owner's notes take, with old versions and deleted ones.
async fn size(tx: &mut Transaction<'_, Postgres>, owner: Owner) -> Result<i64> {
    let (user, team) = owner.ids();
    sqlx::query_scalar(
        "SELECT coalesce(sum(octet_length(title) + octet_length(text) + $2), 0)::bigint FROM (
             SELECT title, text FROM notes WHERE user_id = $1 OR team_id = $3
             UNION ALL
             SELECT v.title, v.text FROM note_versions v JOIN notes n ON n.id = v.note_id
             WHERE n.user_id = $1 OR n.team_id = $3
         ) t",
    )
    .bind(user)
    .bind(COST)
    .bind(team)
    .fetch_one(&mut **tx)
    .await
    .context("cannot measure somebody's notes")
}

/// Whether they take more than they may, and more than the `before` of this change.
async fn is_too_much(
    tx: &mut Transaction<'_, Postgres>,
    owner: Owner,
    before: i64,
) -> Result<bool> {
    let after = size(tx, owner).await?;
    Ok(after > owner.room() && after > before)
}

/// Refuses an agent's change that takes more than there is, unless it took more before.
async fn check_size(
    tx: &mut Transaction<'_, Postgres>,
    user: Uuid,
    before: i64,
) -> Result<(), Refused> {
    if is_too_much(tx, Owner::Person(user), before).await? {
        return because(format!(
            "There is no room for this: the notes of your person can take {} MiB, with old \
             versions and deleted ones. Tell them: on the Memory page they can delete some for \
             good.",
            ROOM / MIB
        ));
    }
    Ok(())
}

/// Removes old versions, and notes that were deleted long ago. Says how many of each.
pub async fn prune(pool: &PgPool, now: DateTime<Utc>) -> Result<(u64, u64)> {
    let versions = sqlx::query("DELETE FROM note_versions WHERE replaced_at <= $1")
        .bind(now - VERSIONS_KEPT)
        .execute(pool)
        .await
        .context("cannot remove old versions of notes")?;
    let deleted = sqlx::query("DELETE FROM notes WHERE deleted_at <= $1")
        .bind(now - DELETED_KEPT)
        .execute(pool)
        .await
        .context("cannot remove deleted notes")?;
    Ok((versions.rows_affected(), deleted.rows_affected()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_is_in_no_log_with_what_it_says() {
        let note = Note {
            id: Uuid::nil(),
            project: Some("marker".into()),
            title: "marker".into(),
            text: "marker".into(),
            version: 3,
            team: Some("marker".into()),
            person: Some("marker".into()),
            by_agent: true,
            changed_at: Utc::now(),
            published_by: None,
            terminal: None,
            system: Some("marker".into()),
            proposed_for: None,
        };
        let refused = Refused::Changed(Box::new(note));
        let debug = format!("{refused:?}");
        assert!(
            debug.contains("version: 3") && !debug.contains("marker"),
            "{debug}"
        );
    }

    #[test]
    fn a_passage_has_to_be_there_exactly_once() {
        assert_eq!(replaced("a b c", "b", "x").as_deref(), Ok("a x c"));
        assert_eq!(replaced("ä b", "ä", "").as_deref(), Ok(" b"));
        for old in ["", "x", "a"] {
            assert!(replaced("aaa", old, "y").is_err(), "{old}");
        }
        assert!(replaced("aaa", "aa", "y").is_err());
    }
}
