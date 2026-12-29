//! What a new machine begins with: its owner's repositories and script. They
//! run in a terminal of their own, where the owner can see them.
//!
//! That is a help and no more. The machine is ready before it, and whatever
//! goes wrong here changes nothing about that.

use std::collections::HashSet;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::types::Json;
use sqlx::{PgExecutor, Postgres, Transaction};
use url::Url;
use uuid::Uuid;

use super::work::{internal, note, noted, MachineWork, Tried};
use crate::activity::{self, Entry, Outcome};
use crate::agent::AgentError;
use crate::auth;
use crate::bedrock;
use crate::error::ApiError;
use crate::git_access;
use crate::injection::{self, Choice};
use crate::jobs::{self, Job, JobKind, Next, Running, StepError, To};
use crate::pages;
use crate::ssh_keys::on_system;
use crate::systems::{System, SystemId};
use crate::terminals::{self, Kind, TerminalId, MOST_PER_SYSTEM};

/// The step's name.
pub const SET_UP: &str = "set_up";
/// What the terminal is called.
const NAME: &str = "Setup";
/// How often starting it is tried.
const MOST_TRIES: u32 = 3;
/// How many tries there were, in the job.
const TRIES: &str = "set_up_tries";
/// The terminal that they were to start.
const TERMINAL: &str = "set_up_terminal";
/// What it goes without, for the case that the answer to its start is lost.
const GIT_PROBLEM: &str = "set_up_git_problem";
const SSH_KEY_PROBLEM: &str = "set_up_ssh_key_problem";
const BACKEND_PROBLEM: &str = "set_up_backend_problem";
const SETTINGS_PROBLEM: &str = "set_up_settings_problem";
/// What the log of activity says of one that was not waited for.
const GAVE_WAY: &str = "something else was asked for, so the set-up was not waited for";
/// Why the last of them failed.
const PROBLEM: &str = "set_up_problem";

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
#[derive(Debug, Clone, Default, PartialEq, Eq)]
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

    pub fn is_empty(&self) -> bool {
        self.repos.is_empty() && self.script.is_none()
    }

    pub async fn save(&self, tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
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
    pub async fn find(
        db: impl PgExecutor<'_>,
        system: SystemId,
    ) -> Result<Option<(System, SetUp)>> {
        type Row = (Uuid, String, Json<Vec<Repo>>, Option<String>);
        let row: Option<Row> =
            sqlx::query_as("SELECT owner_id, name, repos, setup_script FROM systems WHERE id = $1")
                .bind(system)
                .fetch_optional(db)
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
        let is_whole =
            self.url.starts_with("https://") && !self.url.contains(['\\', '@', '?', '#']);
        if url.is_none() || !is_whole || !is_plain(&self.url, MAX_URL) {
            return invalid(
                "a repository's url must begin with https:// and hold no user name, password or \
                 query: choose a git secret for the system instead",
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

/// What is known of the last set-up terminal. How its commands ended is only
/// in the terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Last {
    pub at: DateTime<Utc>,
    /// The one that was started. `None` if it was given up.
    pub terminal: Option<Uuid>,
    /// Why it was given up, or why it goes without the git secrets.
    pub problem: Option<String>,
    /// Why `ssh` goes without the SSH keys.
    #[serde(default)]
    pub ssh_key_problem: Option<String>,
    /// Why it goes without the system's backend.
    #[serde(default)]
    pub backend_problem: Option<String>,
    /// What it goes without of the settings.
    #[serde(default)]
    pub settings_problem: Option<String>,
    /// It was never tried, because of `problem`.
    #[serde(default)]
    pub was_left_out: bool,
}

impl Last {
    async fn save(&self, tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
        sqlx::query("UPDATE systems SET setup_last = $2 WHERE id = $1")
            .bind(system)
            .bind(Json(self))
            .execute(&mut **tx)
            .await
            .context("cannot save what became of a set-up")?;
        Ok(())
    }

    pub async fn find(db: impl PgExecutor<'_>, system: SystemId) -> Result<Option<Last>> {
        let last: Option<Option<Json<Last>>> =
            sqlx::query_scalar("SELECT setup_last FROM systems WHERE id = $1")
                .bind(system)
                .fetch_optional(db)
                .await
                .context("cannot look up what became of a set-up")?;
        Ok(last.flatten().map(|Json(last)| last))
    }
}

/// Whether all that is left of the job is to start the set-up terminal.
pub fn is_for(job: &Job) -> bool {
    job.kind == JobKind::SetUp || job.step == SET_UP
}

/// Lets something else begin on a system that only waits for its set-up
/// terminal: that job ends here, and the machine is as ready as it was. A
/// terminal whose start was asked for already may still appear. Call it before
/// [`jobs::enqueue`], which refuses any other job. The caller has locked the
/// system.
pub(crate) async fn go_ahead(tx: &mut Transaction<'_, Postgres>, system: SystemId) -> Result<()> {
    let job = jobs::unfinished(&mut **tx, system).await?;
    match job.filter(is_for) {
        Some(job) => jobs::end_early(tx, &job, GAVE_WAY).await,
        None => Ok(()),
    }
}

/// The system has another machine. What ran on the one before says nothing about it.
pub(super) async fn forget_last(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<()> {
    sqlx::query("UPDATE systems SET setup_last = NULL WHERE id = $1")
        .bind(system)
        .execute(&mut **tx)
        .await
        .context("cannot forget what became of a set-up")?;
    Ok(())
}

/// Its set-up does not run by itself any more, so the owner has to be told, if there is one.
pub(super) async fn was_left_out(
    tx: &mut Transaction<'_, Postgres>,
    system: SystemId,
) -> Result<()> {
    let found = SetUp::find(&mut **tx, system).await?;
    if found.is_none_or(|(_, set_up)| set_up.is_empty()) {
        return Ok(());
    }
    let last = Last {
        at: Utc::now(),
        terminal: None,
        problem: Some("the system was stopped during its first updates".into()),
        ssh_key_problem: None,
        backend_problem: None,
        settings_problem: None,
        was_left_out: true,
    };
    last.save(tx, system).await
}

/// Why there is no set-up terminal yet.
struct NotYet {
    /// Whether the try counts. One that did not reach the system does not.
    counts: bool,
    /// Whether something may still take effect there, so that the next try has
    /// to look first.
    is_open: bool,
    /// Whether there was a last look after the last try.
    is_last: bool,
    error: ApiError,
}

/// The set-up terminal, and why it goes without the git secrets, the backend or the
/// settings.
struct Started {
    terminal: TerminalId,
    git: Option<String>,
    ssh_keys: Option<String>,
    backend: Option<String>,
    settings: Option<String>,
}

impl NotYet {
    /// Nothing was changed on the system.
    fn unsent(error: impl Into<ApiError>) -> NotYet {
        NotYet {
            counts: false,
            is_open: false,
            is_last: false,
            error: error.into(),
        }
    }

    fn asked(error: AgentError) -> NotYet {
        NotYet {
            counts: !error.is_out_of_reach(),
            is_open: true,
            is_last: false,
            error: error.into(),
        }
    }

    /// For the owner.
    fn reason(&self) -> String {
        match &self.error {
            ApiError::Unavailable(reason)
            | ApiError::Starting(reason)
            | ApiError::Absent(reason)
            | ApiError::Busy(reason) => (*reason).into(),
            ApiError::Conflict(reason) => reason.clone(),
            ApiError::Full => "the service is full".into(),
            _ => "the terminal could not be started".into(),
        }
    }
}

impl MachineWork {
    /// Starts the set-up terminal, if the system has anything to set up, and
    /// goes on with `next`. For a machine that is ready, after the commit that
    /// says so, and only past the point of no return ([`To::StepForGood`]).
    /// It never fails for good: after a few tries, or some minutes in which the
    /// system could not be asked, the job goes on without, and the owner is
    /// told.
    pub(super) async fn set_up(&self, job: &mut Running, next: To) -> Tried {
        let found = SetUp::find(&self.state().pool, job.system).await;
        let Some((system, wanted)) = found.map_err(internal)? else {
            return Ok(next.into());
        };
        if wanted.is_empty() {
            return Ok(next.into());
        }
        let tries: u32 = noted(job, TRIES).unwrap_or(0);
        let (terminal, problem, ssh_key_problem, backend_problem, settings_problem) =
            match self.start_set_up(job, &system, &wanted).await {
                Ok(started) => (
                    Some(started.terminal),
                    started.git,
                    started.ssh_keys,
                    started.backend,
                    started.settings,
                ),
                Err(why) => {
                    let timing = self.state().machine_timing;
                    let mut reason = why.reason();
                    if why.is_last {
                        reason = noted(job, PROBLEM).unwrap_or(reason);
                    } else if why.counts {
                        note(job, PROBLEM, &reason);
                    } else {
                        note(job, TRIES, &tries);
                    }
                    // Those that count are few, whatever the time.
                    let is_over = why.is_last || !why.counts && job.step_age() >= timing.set_up;
                    if !is_over {
                        job.save().await?;
                        return match why.error {
                            ApiError::Internal(_) => Err(internal(why.error)),
                            _ if why.is_open => Err(StepError::Retry(reason)),
                            _ => Ok(To::Again(timing.look).into()),
                        };
                    }
                    let (job, system) = (job.id.0, job.system.0);
                    tracing::warn!("job {job}: system {system} goes without its set-up terminal");
                    (None, Some(reason), None, None, None)
                }
            };
        let entry = Entry {
            actor: job.actor.clone(),
            action: "create_terminal",
            target: Some(system.target()),
            result: match terminal {
                Some(_) => Outcome::Ok,
                None => Outcome::Failed,
            },
            detail: json!({ "terminal": terminal, "kind": Kind::Setup }),
        };
        let last = Last {
            at: Utc::now(),
            terminal: terminal.map(|terminal| terminal.0),
            problem,
            ssh_key_problem,
            backend_problem,
            settings_problem,
            was_left_out: false,
        };
        let mut tx = self.begin().await?;
        last.save(&mut tx, system.id).await.map_err(internal)?;
        let recorded = activity::record(&mut tx, entry).await;
        recorded.map_err(internal)?;
        Ok(Next {
            tx: Some(tx),
            ..next.into()
        })
    }

    /// The set-up terminal, which an earlier try may have started without an
    /// answer, and what it goes without.
    async fn start_set_up(
        &self,
        job: &mut Running,
        system: &System,
        wanted: &SetUp,
    ) -> Result<Started, NotYet> {
        let state = self.state();
        let _turn = state.terminals.turn(system.id).await;
        let agent = state.hub.agent_behind(system.id).map_err(NotYet::unsent)?;
        let there = terminals::list(&agent).await.map_err(NotYet::unsent)?;
        let earlier: Option<Uuid> = noted(job, TERMINAL);
        if let Some(earlier) = earlier.map(TerminalId) {
            if there.iter().any(|terminal| terminal.id == earlier) {
                return Ok(Started {
                    terminal: earlier,
                    git: noted(job, GIT_PROBLEM),
                    ssh_keys: noted(job, SSH_KEY_PROBLEM),
                    backend: noted(job, BACKEND_PROBLEM),
                    settings: noted(job, SETTINGS_PROBLEM),
                });
            }
        }
        let tries: u32 = noted(job, TRIES).unwrap_or(0);
        if tries >= MOST_TRIES {
            return Err(NotYet {
                is_last: true,
                ..NotYet::unsent(AgentError::NotStarted)
            });
        }
        if there.len() >= MOST_PER_SYSTEM {
            let reason = format!("there are already {MOST_PER_SYSTEM} terminals on this system");
            return Err(NotYet::unsent(ApiError::Conflict(reason)));
        }
        let (owner, kind, now) = (system.owner_id, Kind::Setup, Utc::now());
        let choice = Choice::OfSystem;
        let given = injection::for_terminal(state, owner, system.id, kind, choice, None, now);
        let mut given = given.await.map_err(NotYet::unsent)?;
        let repos = match wanted.repos.is_empty() {
            true => String::new(),
            false => json!(wanted.repos).to_string(),
        };
        let script = wanted.script.as_deref().unwrap_or_default();
        let variables = terminals::set_up_variables(&repos, script);
        given.env.extend(variables);
        // Before the try: it may end in the middle of it.
        let terminal = TerminalId(earlier.unwrap_or_else(Uuid::new_v4));
        note(job, TERMINAL, &terminal);
        note(job, TRIES, &(tries + 1));
        // The job may be somebody else's.
        let lost = |_| NotYet::unsent(ApiError::Internal(anyhow!("a job's lease is gone")));
        job.act_now().await.map_err(lost)?;
        let problem = git_access::sync(&agent, &given.git).await;
        let problem = problem.map_err(NotYet::asked)?.map(String::from);
        note(job, GIT_PROBLEM, &problem);
        let ssh_keys = on_system::sync(&agent, &given.ssh_keys).await;
        let ssh_keys = ssh_keys.map_err(NotYet::asked)?.map(String::from);
        note(job, SSH_KEY_PROBLEM, &ssh_keys);
        let settings = given.settings.put(&agent, &mut given.env).await;
        let settings = settings.map_err(NotYet::asked)?.map(String::from);
        note(job, SETTINGS_PROBLEM, &settings);
        pages::put(&agent).await;
        // Before its script runs, which must not run twice.
        let still = given.settings.check_still(&state.pool).await;
        still.map_err(NotYet::unsent)?;
        // An earlier try may have left one. It is not there, so nobody needs it.
        auth::terminal::ended(&state.pool, system.id, terminal).await;
        let more = bedrock::give(state, system, terminal, Kind::Setup, &mut given).await;
        more.map_err(NotYet::unsent)?;
        let backend = given.backend_problem.map(String::from);
        note(job, BACKEND_PROBLEM, &backend);
        job.act_now().await.map_err(lost)?;
        let created = terminals::create(&agent, terminal, Kind::Setup, None, NAME, &given).await;
        created.map_err(NotYet::asked)?;
        job.answered();
        Ok(Started {
            terminal,
            git: problem,
            ssh_keys,
            backend,
            settings,
        })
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
            (false, repo("https://git.example.com/a?t=x", None, "app")),
            (false, repo("https://git.example.com/a#x", None, "app")),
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
