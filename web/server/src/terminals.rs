//! Terminals on a system. Each is a tmux session there, which goes on when
//! nobody is attached, so the system alone knows which there are.
//!
//! The commands are those of `app/src-tauri/src/host/persistent.rs`, where the
//! reasons for them are, except that creating a terminal does not attach to it.
//! What they print is the system's to choose, and so untrusted.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::OwnedMutexGuard;
use tokio::time::timeout;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::agent::{AgentClient, AgentError, Attached, ExecResult, ExecSpec};
use crate::conversations::Continued;
use crate::hub::TerminalRoom;
use crate::injection::Injected;
use crate::reports;
use crate::systems::SystemId;

/// How many terminals a system can have.
pub const MOST_PER_SYSTEM: usize = 20;
/// How many terminals a user can be attached to, on all systems together.
pub const MOST_ATTACHED: usize = 20;
/// The longest name, in characters.
pub const MAX_NAME: usize = 80;

const TMUX_CONF: &str = "/etc/triple-c/tmux.conf";
const SOCKET_PREFIX: &str = "triple-c-";
/// The terminal that tmux draws on: xterm.js.
const OUTER_TERM: &str = "TERM=xterm-256color";
/// The session that a terminal is: tmux counts them from the start of its server, and never
/// gives one again. What runs in a terminal can begin others beside it, and where nobody
/// says which one is meant, tmux takes the newest.
const OURS: &str = "$0";
/// tmux says in this language why it cannot do something.
const PLAIN: &str = "LC_ALL=C.UTF-8";
/// The tmux option that holds a terminal's name.
const NAME_OPTION: &str = "@triple_c_name";
/// And the one that holds the name of its backend, if that is not Claude.
const BACKEND_OPTION: &str = "@triple_c_backend";
/// The longest of those, in characters: as long as a backend's name can be.
const MAX_BACKEND: usize = 100;
/// How long each of the commands may take, but for attaching.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// The most sessions and bytes of a listing that are read.
const MOST_LISTED: usize = 100;
const MAX_LISTING: usize = 64 * 1024;
/// The most output of a command that has little to say.
const MAX_SMALL: usize = 1024;

/// Run before `claude`, which is then up to date. The lock keeps two of these
/// from working on the same files.
const UPDATE_PRELUDE: &str = concat!(
    "flock -w 90 -E 0 /tmp/.triple-c-claude-update.lock ",
    r#"timeout 60 claude update 2>&1 || echo "(update skipped — continuing)""#,
);

/// Comes after [`UPDATE_PRELUDE`] if a conversation goes on, whose folder is `$1`. That
/// was there a moment ago, and somebody on the system may have put a link in its place
/// since: only where it really leads counts.
const GO_TO_FOLDER: &str = r#"cd -P -- "$1" 2>/dev/null && case $PWD/ in
/workspace/* | /home/claude/*) ;;
*) false ;;
esac || {
  cd /workspace
  echo "Triple-C: the folder of this conversation is not there or cannot be used, so it goes on in /workspace"
}
shift"#;

/// What the set-up terminal is to do, as variables: `repos` is a list in JSON,
/// and each may be empty. No secret can have one of these names.
const SET_UP_REPOS: &str = "TRIPLE_C_SETUP_REPOS";
const SET_UP_SCRIPT: &str = "TRIPLE_C_SETUP_SCRIPT";

/// Clones the repositories with the image's own `clone_repos`, which leaves a
/// folder alone that is there, runs the script, and stays as a shell. Ctrl+C
/// ends what runs, and not the terminal.
const SET_UP: &str = r#"trap : INT
repos=$TRIPLE_C_SETUP_REPOS
script=$TRIPLE_C_SETUP_SCRIPT
unset TRIPLE_C_SETUP_REPOS TRIPLE_C_SETUP_SCRIPT
cd /workspace
if [ -n "$repos" ]; then
  . /usr/local/lib/triple-c/entrypoint-lib.sh && clone_repos "$repos" /workspace ||
    echo "Triple-C: this image cannot clone the repositories"
fi
if [ -n "$script" ]; then
  echo "Triple-C: running the set-up script"
  file=$(mktemp) && printf '%s\n' "$script" > "$file" && bash -e "$file"
  echo "Triple-C: the set-up script ended with code $?"
  rm -f "$file"
fi
trap - INT
exec bash -l
"#;

/// See [`Kind::Setup`]: to be added to what that terminal is given.
pub(crate) fn set_up_variables(repos: &str, script: &str) -> [Zeroizing<String>; 2] {
    let pair = |name, value| Zeroizing::new(format!("{name}={value}"));
    [pair(SET_UP_REPOS, repos), pair(SET_UP_SCRIPT, script)]
}

/// Names a terminal among all there are. It is part of a command, and as a
/// UUID it can do no harm there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(transparent)]
pub struct TerminalId(pub Uuid);

impl TerminalId {
    fn socket(self) -> String {
        format!("{SOCKET_PREFIX}{}", self.0)
    }
}

/// What a terminal runs. Also the name of its tmux session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Claude,
    Bash,
    /// Sets a new machine up. Only this service starts one.
    #[serde(skip_deserializing)]
    Setup,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Claude, Kind::Bash, Kind::Setup];

    fn as_str(self) -> &'static str {
        match self {
            Kind::Claude => "claude",
            Kind::Bash => "bash",
            Kind::Setup => "setup",
        }
    }

    pub(crate) fn parse(text: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|kind| kind.as_str() == text)
    }

    fn command(self, continues: Option<&Continued>) -> Vec<String> {
        match (self, continues) {
            // Ends in a line end, because tmux would take a last `;` for the
            // end of its own command.
            (Kind::Claude, None) => {
                let script = format!("{UPDATE_PRELUDE}\nexec claude \"$@\"\n");
                // The last is what the script itself is called.
                vec!["bash".into(), "-c".into(), script, "claude".into()]
            }
            (Kind::Claude, Some(Continued { id, folder })) => {
                let script = format!("{UPDATE_PRELUDE}\n{GO_TO_FOLDER}\nexec claude \"$@\"\n");
                let mut command = vec!["bash".into(), "-c".into(), script, "claude".into()];
                // The name of a folder can end in a `;`.
                command.push(format!("{folder}/"));
                command.extend(["--resume".into(), id.to_string()]);
                command
            }
            (Kind::Bash, _) => vec!["bash".into(), "-l".into()],
            (Kind::Setup, _) => vec!["bash".into(), "-c".into(), SET_UP.into()],
        }
    }
}

/// A terminal as its system describes it. Without Debug, which would show the
/// name.
#[derive(Serialize)]
pub struct Terminal {
    pub id: TerminalId,
    pub kind: Kind,
    pub name: Option<String>,
    pub created_at: DateTime<Utc>,
    /// Whether anybody is, from here or elsewhere.
    pub attached: bool,
    /// What its backend was called when it was opened. `None` for Claude, or if
    /// it was opened without the one that was chosen.
    pub backend: Option<String>,
}

/// The terminals of a system.
pub async fn list(agent: &AgentClient) -> Result<Vec<Terminal>, AgentError> {
    let listing = run_for(agent, list_command(), &[], MAX_LISTING, COMMAND_TIMEOUT).await?;
    if listing.exit_code != 0 {
        return Err(AgentError::Broken);
    }
    Ok(read_listing(&String::from_utf8_lossy(&listing.stdout)))
}

/// What a terminal runs, or `None` if there is no such terminal. Only tmux itself can say
/// that: if it cannot be asked, or if the session has another name by now, that is an error.
pub async fn find(agent: &AgentClient, id: TerminalId) -> Result<Option<Kind>, AgentError> {
    let target = format!("{OURS}:");
    let command = ["display-message", "-p", "-t", &target, "#{session_name}"];
    let Some(said) = ask(agent, id, &command).await? else {
        return Ok(None);
    };
    match said.trim_end() {
        // It has ended, and others that were begun in it go on.
        "" => Ok(None),
        name => Kind::parse(name).map(Some).ok_or(AgentError::Broken),
    }
}

/// What the tmux of this terminal answers, or `None` if it says that it is gone.
async fn ask(
    agent: &AgentClient,
    id: TerminalId,
    command: &[&str],
) -> Result<Option<String>, AgentError> {
    let env = [Zeroizing::new(PLAIN.to_owned())];
    let done = run(agent, tmux(id, command), &env).await?;
    if done.exit_code == 0 {
        return Ok(Some(String::from_utf8_lossy(&done.stdout).into_owned()));
    }
    match String::from_utf8_lossy(&done.stderr).lines().any(is_gone) {
        true => Ok(None),
        false => Err(AgentError::Broken),
    }
}

/// Whether tmux says with this that it has no server there, as `reports/look.sh` reads it.
fn is_gone(line: &str) -> bool {
    line.starts_with("no server running on ")
        || (line.starts_with("error connecting to ")
            && line.ends_with("(No such file or directory)"))
}

/// Starts a terminal. The id must be a new one.
///
/// `given` becomes the environment of the terminal's tmux server, which all in
/// it inherits. Never pass it on in another way, such as with `tmux -e`: a
/// command and its arguments can be read by everybody on the system. `given.git`
/// is not for this: see [`crate::git_access::sync`]. Nor is the file of the
/// settings, which has to be there first: see [`crate::settings::Prepared::put`].
/// Of `given.settings` this takes how `claude` starts. Only that can go on with a
/// conversation.
pub async fn create(
    agent: &AgentClient,
    id: TerminalId,
    kind: Kind,
    continues: Option<&Continued>,
    name: &str,
    given: &Injected,
) -> Result<(), AgentError> {
    let arguments = match kind {
        Kind::Claude => {
            let mut start = given.settings.start.clone();
            reports::add_hooks(&mut start.settings, id, given.settings.shows_messages);
            start.arguments()
        }
        Kind::Bash | Kind::Setup => Vec::new(),
    };
    let inner = [kind.command(continues), arguments].concat();
    let command = create_command(id, kind, &inner, name, given.backend.as_deref());
    match run(agent, command, &given.env).await?.exit_code {
        0 => Ok(()),
        _ => Err(AgentError::NotStarted),
    }
}

/// Ends a terminal and all that runs in it. Says whether it was there; it is an error if
/// tmux does not say that.
pub async fn end(agent: &AgentClient, id: TerminalId) -> Result<bool, AgentError> {
    Ok(ask(agent, id, &["kill-server"]).await?.is_some())
}

/// Attaches to a terminal. If there is none, that ends at once and creates
/// nothing.
pub async fn attach(
    agent: &AgentClient,
    room: TerminalRoom,
    id: TerminalId,
    cols: u16,
    rows: u16,
) -> Result<Attached, AgentError> {
    let command = tmux(id, &["-f", TMUX_CONF, "attach-session", "-t", OURS]);
    agent.attach_in(room, &spec(command, &[]), cols, rows).await
}

/// Runs a command that has little to say, with `env` in its environment.
pub(crate) async fn run(
    agent: &AgentClient,
    command: Vec<String>,
    env: &[Zeroizing<String>],
) -> Result<ExecResult, AgentError> {
    run_for(agent, command, env, MAX_SMALL, COMMAND_TIMEOUT).await
}

/// The same as root, for what the user of the system is not to change by
/// accident. An agent that is not root itself refuses it.
pub(crate) async fn run_as_root(
    agent: &AgentClient,
    command: Vec<String>,
    env: &[Zeroizing<String>],
) -> Result<ExecResult, AgentError> {
    let mut spec = spec(command, env);
    spec.user = "root".into();
    run_spec(agent, &spec, MAX_SMALL, COMMAND_TIMEOUT).await
}

/// Runs a command that is no use of the system, and so does not keep it from
/// being stopped for want of any.
pub(crate) async fn run_in_background(
    agent: &AgentClient,
    command: Vec<String>,
    limit: usize,
    time: Duration,
) -> Result<ExecResult, AgentError> {
    let spec = spec(command, &[]);
    let done = timeout(time, agent.exec_in_background(&spec, limit)).await;
    done.unwrap_or(Err(AgentError::TimedOut))
}

/// The same with a time of its own.
pub(crate) async fn run_within(
    agent: &AgentClient,
    command: Vec<String>,
    env: &[Zeroizing<String>],
    limit: Duration,
) -> Result<ExecResult, AgentError> {
    run_for(agent, command, env, MAX_SMALL, limit).await
}

/// The same for one that may say up to `limit` bytes.
pub(crate) async fn run_for(
    agent: &AgentClient,
    command: Vec<String>,
    env: &[Zeroizing<String>],
    limit: usize,
    time: Duration,
) -> Result<ExecResult, AgentError> {
    run_spec(agent, &spec(command, env), limit, time).await
}

async fn run_spec(
    agent: &AgentClient,
    spec: &ExecSpec,
    limit: usize,
    time: Duration,
) -> Result<ExecResult, AgentError> {
    let done = timeout(time, agent.exec(spec, limit)).await;
    done.unwrap_or(Err(AgentError::TimedOut))
}

fn spec(cmd: Vec<String>, env: &[Zeroizing<String>]) -> ExecSpec {
    let env = env.iter().map(|pair| pair.to_string());
    ExecSpec {
        cmd,
        user: "claude".into(),
        working_dir: None,
        env: std::iter::once(OUTER_TERM.into()).chain(env).collect(),
    }
}

/// `tmux` for the server of this terminal: each has its own.
fn tmux(id: TerminalId, arguments: &[&str]) -> Vec<String> {
    let mut command = vec!["tmux".into(), "-L".into(), id.socket()];
    command.extend(arguments.iter().map(|argument| argument.to_string()));
    command
}

/// `inner` is what it runs. The arguments of `claude` in it are from closed lists:
/// everybody on the system can read them. None may end in a `;`, as for all here.
fn create_command(
    id: TerminalId,
    kind: Kind,
    inner: &[String],
    name: &str,
    backend: Option<&str>,
) -> Vec<String> {
    let start = ["-f", TMUX_CONF, "new-session", "-d", "-s", kind.as_str()];
    let mut command = tmux(id, &start);
    command.push("--".into());
    command.extend_from_slice(inner);
    let mut set = |option: &str, value: String| {
        command.extend([";", "set-option", "-q", option].map(String::from));
        command.push(value);
    };
    if let Some(name) = clean_name(name, MAX_NAME) {
        set(NAME_OPTION, name);
    }
    if let Some(backend) = backend {
        // Never none, which would say that it is Claude.
        let name = clean_name(backend, MAX_BACKEND);
        set(BACKEND_OPTION, name.unwrap_or_else(|| "?".into()));
    }
    command
}

/// Prints a line for each terminal: `id \t kind \t created \t attached \t
/// backend \t name`. A socket whose server is gone answers nothing and is left
/// out.
fn list_command() -> Vec<String> {
    let script = format!(
        r#"d="${{TMUX_TMPDIR:-/tmp}}/tmux-$(id -u)"
command -v tmux >/dev/null 2>&1 || exit 0
for s in "$d"/{SOCKET_PREFIX}*; do
  [ -S "$s" ] || continue
  n=${{s##*/}}
  line=$(tmux -L "$n" display-message -p -t '{OURS}:' '#{{session_name}}	#{{session_created}}	#{{session_attached}}	#{{{BACKEND_OPTION}}}	#{{{NAME_OPTION}}}' 2>/dev/null) || continue
  printf '%s\t%s\n' "${{n#{SOCKET_PREFIX}}}" "$line"
done
exit 0"#
    );
    vec!["sh".into(), "-c".into(), script]
}

/// What [`list_command`] printed. Lines that describe no terminal of ours are
/// left out.
fn read_listing(listing: &str) -> Vec<Terminal> {
    let mut terminals: Vec<Terminal> = Vec::new();
    for line in listing.split('\n') {
        if terminals.len() == MOST_LISTED {
            break;
        }
        let Some(terminal) = read_line(line) else {
            continue;
        };
        if terminals.iter().all(|other| other.id != terminal.id) {
            terminals.push(terminal);
        }
    }
    terminals
}

fn read_line(line: &str) -> Option<Terminal> {
    let mut fields = line.splitn(6, '\t');
    let key = fields.next()?;
    // Only as this service writes them.
    let id = Uuid::parse_str(key)
        .ok()
        .filter(|id| id.to_string() == key)?;
    let kind = Kind::parse(fields.next()?)?;
    let created: u32 = fields.next()?.parse().ok()?;
    let clients: u32 = fields.next()?.parse().ok()?;
    Some(Terminal {
        id: TerminalId(id),
        kind,
        backend: clean_name(fields.next()?, MAX_BACKEND),
        name: clean_name(fields.next()?, MAX_NAME),
        created_at: DateTime::from_timestamp(created.into(), 0)?,
        attached: clients > 0,
    })
}

/// A name without control characters, no longer than `max`, and without a `;`
/// or `\` at its end: tmux takes an argument that ends in `;` for the end of a
/// command.
pub(crate) fn clean_name(name: &str, max: usize) -> Option<String> {
    let name: String = name.chars().filter(|c| !c.is_control()).take(max).collect();
    let is_end = |c: char| c == ';' || c == '\\' || c.is_whitespace();
    let name = name.trim_start().trim_end_matches(is_end);
    (!name.is_empty()).then(|| name.to_owned())
}

/// Keeps to the limits on terminals.
#[derive(Default)]
pub struct Places {
    /// How many terminals each user is attached to.
    attached: Mutex<HashMap<Uuid, usize>>,
    /// The systems on which a terminal is being created.
    creating: Mutex<HashMap<SystemId, Arc<tokio::sync::Mutex<()>>>>,
}

/// One of the terminals a user can be attached to, until it is dropped.
pub struct Place {
    places: Arc<Places>,
    user: Uuid,
}

impl Places {
    /// `None` if the user has none left.
    pub fn take(self: &Arc<Self>, user: Uuid) -> Option<Place> {
        let mut attached = self.attached.lock().unwrap_or_else(PoisonError::into_inner);
        let count = attached.entry(user).or_default();
        if *count >= MOST_ATTACHED {
            return None;
        }
        *count += 1;
        Some(Place {
            places: self.clone(),
            user,
        })
    }

    /// Waits for a turn to create a terminal on `system`. Between counting
    /// those there are and creating one, nobody else may.
    pub async fn turn(&self, system: SystemId) -> OwnedMutexGuard<()> {
        let turn = {
            let mut creating = self.creating.lock().unwrap_or_else(PoisonError::into_inner);
            creating.retain(|_, turn| Arc::strong_count(turn) > 1);
            creating.entry(system).or_default().clone()
        };
        turn.lock_owned().await
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let attached = self.places.attached.lock();
        let mut attached = attached.unwrap_or_else(PoisonError::into_inner);
        if let Some(count) = attached.get_mut(&self.user) {
            *count -= 1;
            if *count == 0 {
                attached.remove(&self.user);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_tmux_would_misread_are_changed() {
        for (name, expected) in [
            ("work", Some("work")),
            ("a;b", Some("a;b")),
            ("a ; ", Some("a")),
            ("a\\;", Some("a")),
            ("a\\ ;\\", Some("a")),
            (" \x1b[1m\u{9b}é ", Some("[1mé")),
            (";", None),
            (" \t", None),
        ] {
            assert_eq!(clean_name(name, MAX_NAME).as_deref(), expected, "{name:?}");
        }
        assert_eq!(clean_name(&"é".repeat(81), MAX_NAME), Some("é".repeat(80)));
    }

    #[test]
    fn no_argument_but_the_separator_ends_in_a_semicolon() {
        let id = TerminalId(Uuid::from_u128(1));
        let continued = Continued {
            id: Uuid::from_u128(2),
            folder: "/workspace/a;".into(),
        };
        let all = Kind::ALL.map(|kind| (kind, None));
        for (kind, continues) in all.into_iter().chain([(Kind::Claude, Some(&continued))]) {
            let inner = kind.command(continues);
            let command = create_command(id, kind, &inner, "x;", Some("y;"));
            let ends = command.iter().filter(|word| word.ends_with(';'));
            assert_eq!(ends.collect::<Vec<_>>(), [";", ";"]);
            let command = create_command(id, kind, &inner, ";", None);
            assert!(!command.contains(&NAME_OPTION.to_string()));
            assert!(!command.contains(&BACKEND_OPTION.to_string()));
            // It must not pass for Claude.
            let command = create_command(id, kind, &inner, "x", Some(";"));
            assert_eq!(command[command.len() - 2..], [BACKEND_OPTION, "?"]);
        }
    }

    /// What such a terminal runs, with a `claude` that says where it is and what it was
    /// told, in a workspace that has these folders.
    fn goes_on(folder: &str, prepare: impl FnOnce(&std::path::Path)) -> Vec<String> {
        let place = tempfile::tempdir().unwrap();
        let place = place.path().canonicalize().unwrap();
        for folder in ["bin", "workspace/a b;", "etc"] {
            std::fs::create_dir_all(place.join(folder)).unwrap();
        }
        for (name, does) in [
            // Each time that it would be updated.
            ("flock", "echo update in ${PWD##*/}"),
            ("claude", "printf '%s\\n' \"$PWD\" \"$@\""),
        ] {
            let program = place.join("bin").join(name);
            std::fs::write(&program, format!("#!/bin/sh\n{does}\n")).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(&program, mode).unwrap();
        }
        prepare(&place);
        let continued = Continued {
            id: Uuid::from_u128(1),
            folder: place.join(folder).to_str().unwrap().into(),
        };
        let mut command = Kind::Claude.command(Some(&continued));
        let workspace = place.join("workspace");
        let there = workspace.to_str().unwrap();
        assert_eq!(
            command[2].matches("/workspace").count(),
            3,
            "{}",
            command[2]
        );
        command[2] = command[2]
            .replace("/workspace/*", &format!("{there}/*"))
            .replace("cd /workspace", &format!("cd {there}"));
        let paths = format!("{}:/usr/bin:/bin", place.join("bin").display());
        let done = std::process::Command::new(&command[0])
            .args(&command[1..])
            .args(["--settings", "{}"])
            .env("PATH", paths)
            .current_dir(&workspace)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&done.stderr), "");
        let said = String::from_utf8(done.stdout).unwrap();
        let said = said.replace(place.to_str().unwrap(), "");
        said.lines().map(String::from).collect()
    }

    #[test]
    fn a_conversation_goes_on_in_its_folder_after_one_update() {
        let id = Uuid::from_u128(1).to_string();
        let told = ["--resume", &id, "--settings", "{}"];
        let there = [&["update in workspace", "/workspace/a b;"], &told[..]].concat();
        assert_eq!(goes_on("workspace/a b;", |_| {}), there);
        // Whatever was put in its place meanwhile.
        let is_link = |place: &std::path::Path| {
            std::os::unix::fs::symlink(place.join("etc"), place.join("workspace/link")).unwrap();
        };
        for (folder, prepare) in [
            (
                "workspace/gone",
                Box::new(|_: &std::path::Path| {}) as Box<dyn FnOnce(&std::path::Path)>,
            ),
            ("etc", Box::new(|_: &std::path::Path| {})),
            ("workspace/link", Box::new(is_link)),
            ("workspace/../etc", Box::new(|_: &std::path::Path| {})),
        ] {
            let said = goes_on(folder, prepare);
            assert_eq!(said[0], "update in workspace");
            assert!(said[1].ends_with("so it goes on in /workspace"), "{said:?}");
            assert_eq!(said[2..], [&["/workspace"], &told[..]].concat(), "{folder}");
        }
    }

    /// Turns that nobody waits for must not pile up.
    #[tokio::test]
    async fn turns_are_forgotten_and_places_given_back() {
        let places = Arc::<Places>::default();
        for n in 0..10 {
            let _turn = places.turn(SystemId(Uuid::from_u128(n))).await;
        }
        assert_eq!(places.creating.lock().unwrap().len(), 1);
        drop(places.take(Uuid::nil()));
        assert!(places.attached.lock().unwrap().is_empty());
    }
}
