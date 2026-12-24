//! What a new machine begins with: its owner's repositories and script. They
//! run in a terminal of their own, where the owner can see them.
//!
//! That is a help and no more. The machine is ready before it, and whatever
//! goes wrong here changes nothing about that.

use std::collections::HashSet;

use anyhow::Context;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgPool, Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use super::work::{internal, note, noted, MachineWork, Tried};
use crate::activity::{self, Entry, Outcome};
use crate::error::ApiError;
use crate::jobs::{Next, Running, StepError, To};
use crate::systems::{System, SystemId};
use crate::terminals::{self, Kind, TerminalId};
use crate::{git_access, injection};

/// The step's name.
pub const SET_UP: &str = "set_up";
/// What the terminal is called.
const NAME: &str = "Setup";
/// How often starting it is tried.
const MOST_TRIES: u32 = 3;
/// How many tries there were, in the job.
const TRIES: &str = "set_up_tries";

/// The longest script, in bytes.
pub const MAX_SCRIPT: usize = 32 * 1024;
const MOST_REPOS: usize = 20;
const MAX_URL: usize = 1000;
const MAX_BRANCH: usize = 200;
const MAX_FOLDER: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repo {
    pub url: String,
    /// The repository's own choice if there is none.
    pub branch: Option<String>,
    /// Where it goes in `/workspace`.
    pub folder: String,
}

/// Kept in the clear. No secret belongs in it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetUp {
    pub repos: Vec<Repo>,
    pub script: Option<String>,
}

impl SetUp {
    /// As it is to be saved. An error names the field, and does not quote it.
    pub fn checked(mut self) -> Result<SetUp, ApiError> {
        if self.repos.len() > MOST_REPOS {
            return invalid(format!("there can be at most {MOST_REPOS} repositories"));
        }
        let mut folders = HashSet::new();
        for repo in &self.repos {
            repo.check()?;
            if !folders.insert(&repo.folder) {
                return invalid("two repositories cannot have the same folder");
            }
        }
        self.script = self.script.filter(|script| !script.trim().is_empty());
        if let Some(script) = &self.script {
            if script.len() > MAX_SCRIPT {
                return invalid(format!("script must be at most {} KiB", MAX_SCRIPT / 1024));
            }
            if script.contains('\0') {
                return invalid("script must not contain a NUL character");
            }
        }
        Ok(self)
    }

    fn is_empty(&self) -> bool {
        self.repos.is_empty() && self.script.is_none()
    }

    pub async fn save(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        system: SystemId,
    ) -> anyhow::Result<()> {
        sqlx::query("UPDATE systems SET repos = $2, setup_script = $3 WHERE id = $1")
            .bind(system)
            .bind(Json(&self.repos))
            .bind(&self.script)
            .execute(&mut **tx)
            .await
            .context("cannot save how a system is set up")?;
        Ok(())
    }

    /// `None` if there is no such system.
    async fn find(pool: &PgPool, system: SystemId) -> anyhow::Result<Option<(System, SetUp)>> {
        type Row = (Uuid, String, Json<Vec<Repo>>, Option<String>);
        let row: Option<Row> =
            sqlx::query_as("SELECT owner_id, name, repos, setup_script FROM systems WHERE id = $1")
                .bind(system)
                .fetch_optional(pool)
                .await
                .context("cannot look up how a system is set up")?;
        Ok(row.map(|(owner_id, name, Json(repos), script)| {
            let system = System {
                id: system,
                owner_id,
                name,
            };
            (system, SetUp { repos, script })
        }))
    }
}

impl Repo {
    /// The image's `clone_repos` leaves out what it does not like. Here
    /// somebody still reads why.
    fn check(&self) -> Result<(), ApiError> {
        let is_plain = |text: &str, most: usize| {
            let is_odd = |c: char| c.is_control() || c.is_whitespace();
            (1..=most).contains(&text.len()) && !text.contains(is_odd)
        };
        let url = Url::parse(&self.url).ok().filter(|url| {
            url.scheme() == "https"
                && url.has_host()
                && url.username().is_empty()
                && url.password().is_none()
        });
        // The parser forgives much that git takes otherwise.
        let is_whole = self.url.starts_with("https://") && !self.url.contains(['\\', '@']);
        if url.is_none() || !is_whole || !is_plain(&self.url, MAX_URL) {
            return invalid(
                "a repository's url must begin with https:// and hold no user name or password: \
                 choose a git secret for the system instead",
            );
        }
        if let Some(branch) = &self.branch {
            if !is_plain(branch, MAX_BRANCH) || branch.starts_with('-') {
                return invalid("branch is no name of a branch");
            }
        }
        let folder = &self.folder;
        let is_name = !folder.contains(['/', '\\']) && !folder.chars().any(char::is_control);
        let is_reserved = matches!(&**folder, "." | ".." | ".triple-c-clone");
        if folder.trim() != folder
            || !(1..=MAX_FOLDER).contains(&folder.len())
            || !is_name
            || is_reserved
        {
            return invalid("folder must be the name of a folder in /workspace");
        }
        Ok(())
    }
}

fn invalid<T>(message: impl Into<String>) -> Result<T, ApiError> {
    Err(ApiError::Invalid(message.into()))
}

impl MachineWork {
    /// Starts the set-up terminal, if the system has anything to set up, and
    /// goes on with `next`. For a machine that is ready, after the commit that
    /// says so, and only past the point of no return ([`To::StepForGood`]).
    /// It never fails for good: after a few tries the job goes on without.
    pub(super) async fn set_up(&self, job: &mut Running, next: To) -> Tried {
        let found = SetUp::find(&self.state().pool, job.system).await;
        let Some((system, wanted)) = found.map_err(internal)? else {
            return Ok(next.into());
        };
        if wanted.is_empty() {
            return Ok(next.into());
        }
        let tries = 1 + noted(job, TRIES).unwrap_or(0);
        if tries > MOST_TRIES {
            let (job, system) = (job.id.0, job.system.0);
            tracing::warn!("job {job}: system {system} goes without its set-up terminal");
            return Ok(next.into());
        }
        // Before the try: it may end in the middle of it.
        note(job, TRIES, &tries);
        job.save().await?;
        let terminal = self.start_set_up(job, &system, &wanted).await;
        let terminal = terminal.map_err(|error| match error {
            ApiError::Internal(_) => internal(error),
            _ => StepError::Retry("the set-up terminal could not be started yet".into()),
        })?;
        let entry = Entry {
            actor: job.actor.clone(),
            action: "create_terminal",
            target: Some(system.target()),
            result: Outcome::Ok,
            detail: json!({ "terminal": terminal, "kind": Kind::Setup }),
        };
        let mut tx = self.begin().await?;
        let recorded = activity::record(&mut tx, entry).await;
        recorded.map_err(internal)?;
        Ok(Next {
            tx: Some(tx),
            ..next.into()
        })
    }

    /// The set-up terminal, which an earlier try may have started without an
    /// answer.
    async fn start_set_up(
        &self,
        job: &mut Running,
        system: &System,
        wanted: &SetUp,
    ) -> Result<TerminalId, ApiError> {
        let state = self.state();
        let _turn = state.terminals.turn(system.id).await;
        let agent = state.hub.agent(system.id)?;
        let there = terminals::list(&agent).await?;
        if let Some(earlier) = there.iter().find(|terminal| terminal.kind == Kind::Setup) {
            return Ok(earlier.id);
        }
        let mut given =
            injection::for_terminal(state, system.owner_id, system.id, Utc::now()).await?;
        let repos = match wanted.repos.is_empty() {
            true => String::new(),
            false => json!(wanted.repos).to_string(),
        };
        let script = wanted.script.as_deref().unwrap_or_default();
        given
            .env
            .extend(terminals::set_up_variables(&repos, script));
        let lost = |_| ApiError::Unavailable("the job is somebody else's");
        job.act_now().await.map_err(lost)?;
        git_access::sync(&agent, &given.git).await?;
        job.act_now().await.map_err(lost)?;
        let terminal = TerminalId(Uuid::new_v4());
        terminals::create(&agent, terminal, Kind::Setup, NAME, &given).await?;
        job.answered();
        Ok(terminal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(url: &str, branch: Option<&str>, folder: &str) -> Repo {
        Repo {
            url: url.into(),
            branch: branch.map(String::from),
            folder: folder.into(),
        }
    }

    fn is_good(repos: Vec<Repo>, script: Option<&str>) -> bool {
        let script = script.map(String::from);
        SetUp { repos, script }.checked().is_ok()
    }

    #[test]
    fn only_https_without_a_password_and_a_plain_folder() {
        let url = "https://git.example.com:8443/team/app.git";
        for (is, repo) in [
            (true, repo(url, None, "app")),
            (true, repo(url, Some("feat/x"), ".dot files")),
            (false, repo("http://git.example.com/app", None, "app")),
            (false, repo("ssh://git.example.com/app", None, "app")),
            (false, repo("git@git.example.com:app", None, "app")),
            (false, repo("https:git.example.com/app", None, "app")),
            (false, repo("https://", None, "app")),
            (false, repo("https://bot@git.example.com/app", None, "app")),
            (false, repo("https://:pw@git.example.com/app", None, "app")),
            (false, repo("https://@git.example.com/app", None, "app")),
            (false, repo("https://git.example.com/a b", None, "app")),
            (false, repo("https://git.example.com/a\n", None, "app")),
            (false, repo("", None, "app")),
            (false, repo(url, Some(""), "app")),
            (false, repo(url, Some("--upload-pack=x"), "app")),
            (false, repo(url, Some("a b"), "app")),
            (false, repo(url, None, "")),
            (false, repo(url, None, ".")),
            (false, repo(url, None, "..")),
            (false, repo(url, None, "a/b")),
            (false, repo(url, None, "../a")),
            (false, repo(url, None, " a")),
            (false, repo(url, None, "a\tb")),
            (false, repo(url, None, ".triple-c-clone")),
            (false, repo(url, None, &"a".repeat(101))),
        ] {
            assert_eq!(is_good(vec![repo.clone()], None), is, "{repo:?}");
        }
        assert!(!is_good(
            vec![repo(url, None, "a"), repo(url, None, "a")],
            None
        ));
        let many = |count: usize| {
            let each = (0..count).map(|n| repo(url, None, &n.to_string()));
            is_good(each.collect(), None)
        };
        assert!(many(MOST_REPOS) && !many(MOST_REPOS + 1));
    }

    #[test]
    fn a_script_has_a_limit_and_a_blank_one_is_none() {
        assert!(is_good(vec![], Some(&"a".repeat(MAX_SCRIPT))));
        assert!(!is_good(vec![], Some(&"a".repeat(MAX_SCRIPT + 1))));
        assert!(!is_good(vec![], Some("a\0")));
        let blank = SetUp {
            repos: vec![],
            script: Some(" \n".into()),
        };
        assert_eq!(blank.checked().unwrap(), SetUp::default());
    }
}
