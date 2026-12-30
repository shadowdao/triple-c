//! How Claude Code works in the terminals of a system: what is set for
//! everybody, for a user and for a system, and what of it an admin enforces.
//!
//! [`decide`] alone says what applies and why. It reaches a system in two ways:
//!
//! - What is enforced, and the instructions, in files of root's that Claude Code
//!   ranks above everything else: a `claude` that is typed in a shell follows it
//!   too. See `settings/write.sh`.
//! - The rest as arguments of the `claude` that a terminal starts, made from
//!   closed lists alone. Git's name and the time zone are variables of the
//!   terminal.
//!
//! Whoever uses a system can become root there and undo this.

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::types::Json;
use sqlx::{PgExecutor, PgPool, Postgres, Transaction};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::agent::{AgentClient, AgentError};
use crate::backends::is_unseen;
use crate::bedrock;
use crate::error::ApiError;
use crate::injection::{json_size, RESERVED_BY_BACKEND, RESERVED_BY_BEDROCK};
use crate::notes;
use crate::systems::SystemId;
use crate::terminals;

/// The longest instructions of each level, as JSON writes them. The three go to
/// the system together in each of two variables, for which Linux has 128 KiB.
const MAX_INSTRUCTIONS: usize = 32 * 1024;
const MAX_GIT: usize = 200;
const MAX_ZONE: usize = 64;

/// Claude Code's own modes, from the one that lets it do least.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    Plan,
    DontAsk,
    Default,
    AcceptEdits,
    Auto,
    BypassPermissions,
}

impl Mode {
    const ALL: [Mode; 6] = [
        Mode::Plan,
        Mode::DontAsk,
        Mode::Default,
        Mode::AcceptEdits,
        Mode::Auto,
        Mode::BypassPermissions,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Mode::Plan => "plan",
            Mode::DontAsk => "dontAsk",
            Mode::Default => "default",
            Mode::AcceptEdits => "acceptEdits",
            Mode::Auto => "auto",
            Mode::BypassPermissions => "bypassPermissions",
        }
    }

    /// As the pages call it.
    pub fn title(self) -> &'static str {
        match self {
            Mode::Plan => "Plan",
            Mode::DontAsk => "Don't ask",
            Mode::Default => "Manual",
            Mode::AcceptEdits => "Accept edits",
            Mode::Auto => "Auto",
            Mode::BypassPermissions => "Bypass",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tui {
    Default,
    Fullscreen,
}

/// What agents may do with the shared memory.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SharedMemory {
    Off,
    Read,
    #[default]
    Write,
}

/// Whether what listens on ports of systems can have an address.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WebPorts {
    Off,
    /// Whoever runs the service has switched the feature on.
    #[default]
    Allowed,
}

/// What the service does with the files of systems for whoever owns them. No lock: a
/// terminal can do all of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Files {
    Off,
    /// Names can be seen, but nothing that is in a file.
    Upload,
    /// Nothing can be changed.
    Download,
    #[default]
    Allowed,
}

/// The name of a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    PermissionMode,
    Instructions,
    Tui,
    Effort,
    AutoScroll,
    FocusView,
    ThinkingSummaries,
    Recap,
    #[serde(rename = "prompt_caching_1h")]
    PromptCaching1h,
    GitName,
    GitEmail,
    TimeZone,
    AgentMessages,
    NotificationNames,
    SpellCheck,
    SharedMemory,
    WebPorts,
    Files,
}

/// What is set at one level. `None` leaves it to the next wider one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Values {
    pub permission_mode: Option<Mode>,
    pub instructions: Option<String>,
    pub tui: Option<Tui>,
    pub effort: Option<Effort>,
    pub auto_scroll: Option<bool>,
    pub focus_view: Option<bool>,
    pub thinking_summaries: Option<bool>,
    pub recap: Option<bool>,
    pub prompt_caching_1h: Option<bool>,
    pub git_name: Option<String>,
    pub git_email: Option<String>,
    pub time_zone: Option<String>,
    /// Whether the overview of agents shows how their last message begins.
    pub agent_messages: Option<bool>,
    /// Whether a notification says which terminal and system it is about.
    pub notification_names: Option<bool>,
    /// Whether the writing box asks the browser to check the spelling.
    pub spell_check: Option<bool>,
    /// Asked at each use too, so a change applies to terminals that are open.
    pub shared_memory: Option<SharedMemory>,
    /// The same, for addresses that are open.
    pub web_ports: Option<WebPorts>,
    /// The same, at each request.
    pub files: Option<Files>,
}

fn invalid<T>(message: impl Into<String>) -> Result<T, ApiError> {
    Err(ApiError::Invalid(message.into()))
}

impl Values {
    /// Each setting by its name, `null` if it is not set.
    pub fn to_map(&self) -> Map<String, Value> {
        match json!(self) {
            Value::Object(map) => map,
            _ => unreachable!("a struct is an object"),
        }
    }

    /// Those of a request. All have to be there, so that nothing goes because
    /// somebody forgot it. An error names the setting and does not quote it.
    pub fn from_map(map: Map<String, Value>) -> Result<Values, ApiError> {
        let known = Values::default().to_map();
        if let Some(name) = known.keys().find(|name| !map.contains_key(*name)) {
            return invalid(format!("settings must have {name}, or null for it"));
        }
        if map.len() != known.len() {
            return invalid("settings has one that does not exist");
        }
        for (name, value) in &map {
            let one = json!({ name: value });
            if serde_json::from_value::<Values>(one).is_err() {
                return invalid(format!("{name} cannot have this value"));
            }
        }
        let values: Values = serde_json::from_value(map.into()).context("cannot read settings")?;
        values.checked()
    }

    /// Those of a row. A later version of the service may have saved more than this
    /// one knows: that is left out, so that it can be taken back to this one.
    fn from_saved(mut map: Map<String, Value>) -> Result<Values> {
        let known = Values::default().to_map();
        map.retain(|name, _| known.contains_key(name));
        serde_json::from_value(map.into()).context("cannot read settings")
    }

    /// What was given as a text, checked: on saving, and again for each terminal.
    pub fn checked(mut self) -> Result<Values, ApiError> {
        if let Some(text) = &self.instructions {
            let text = text.replace("\r\n", "\n").replace('\r', "\n");
            check_instructions(&text)?;
            self.instructions = Some(text).filter(|text| !text.trim().is_empty());
        }
        for (field, value) in [("git_name", &self.git_name), ("git_email", &self.git_email)] {
            // git takes these signs out, and would refuse what is left of some.
            let is_odd = |c: char| c.is_control() || is_unseen(c) || matches!(c, '<' | '>');
            let Some(value) = value else { continue };
            let has_letter = value.contains(char::is_alphanumeric);
            if value.contains(is_odd) || !has_letter || value.chars().count() > MAX_GIT {
                return invalid(format!(
                    "{field} must be 1 to {MAX_GIT} characters on one line, with a letter or \
                     digit, and without <, > and invisible characters"
                ));
            }
        }
        if self.time_zone.as_deref().is_some_and(|zone| !is_zone(zone)) {
            return invalid("time_zone must be the name of a time zone, such as Europe/Berlin");
        }
        Ok(self)
    }
}

fn check_instructions(text: &str) -> Result<(), ApiError> {
    if json_size(text) > MAX_INSTRUCTIONS {
        return invalid(format!(
            "instructions are too long: they can be {} KiB, where a line break, a quote and a \
             backslash count twice",
            MAX_INSTRUCTIONS / 1024
        ));
    }
    // Some languages and emojis need these three.
    let is_needed = |c| matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe0f}');
    let is_odd =
        |c: char| c.is_control() && c != '\n' && c != '\t' || is_unseen(c) && !is_needed(c);
    if let Some(at) = text.lines().position(|line| line.contains(is_odd)) {
        return invalid(format!(
            "instructions have an invisible or control character in line {}: nobody could see \
             what they say",
            at + 1
        ));
    }
    Ok(())
}

/// Whether it can be the name of a time zone. Not whether there is one: only
/// the system knows its own. It becomes a variable and part of a path.
fn is_zone(zone: &str) -> bool {
    let is_part = |part: &str| {
        part.starts_with(|c: char| c.is_ascii_alphabetic())
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_+-".contains(&byte))
    };
    zone.len() <= MAX_ZONE && zone.split('/').all(is_part)
}

/// What an admin sets for everybody.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Everybody {
    pub values: Values,
    /// Those that nobody can change.
    pub enforced: BTreeSet<Key>,
    /// The most that a permission mode can allow.
    pub max_permission_mode: Option<Mode>,
}

impl Everybody {
    /// Whether what it says goes together.
    pub fn checked(self) -> Result<Everybody, ApiError> {
        let values = self.values.checked()?;
        if let Some((mode, max)) = values.permission_mode.zip(self.max_permission_mode) {
            if mode > max {
                return invalid("permission_mode allows more than max_permission_mode");
            }
        }
        let set = values.to_map();
        for key in &self.enforced {
            if set[key_name(*key)].is_null() {
                return invalid(format!("{} is enforced without a value", key_name(*key)));
            }
        }
        Ok(Everybody { values, ..self })
    }

    /// The most that a permission mode can allow: an enforced one is that too.
    pub fn most(&self) -> Mode {
        let enforced = self.enforced.contains(&Key::PermissionMode);
        let enforced = self.values.permission_mode.filter(|_| enforced);
        let most = enforced.or(self.max_permission_mode);
        most.unwrap_or(Mode::BypassPermissions)
    }

    /// Whether somebody may replace `old`, of their own, by `new`. What they had
    /// before may stay, though it has no effect any more.
    pub fn check_change(&self, old: &Values, new: &Values) -> Result<(), ApiError> {
        let (before, after) = (old.to_map(), new.to_map());
        // Instructions add up.
        let others = self
            .enforced
            .iter()
            .filter(|key| **key != Key::Instructions);
        for name in others.map(|key| key_name(*key)) {
            if before[name] != after[name] {
                let reason = format!("{name} is set by an admin, and nobody can change it");
                return Err(ApiError::Refused(reason));
            }
        }
        match new.permission_mode {
            Some(mode) if old.permission_mode != new.permission_mode => self.check_mode(mode),
            _ => Ok(()),
        }
    }

    fn check_mode(&self, mode: Mode) -> Result<(), ApiError> {
        let most = self.most();
        if mode > most {
            return Err(ApiError::Refused(format!(
                "an admin does not allow the permission mode {}; the most is {}",
                mode.title(),
                most.title()
            )));
        }
        Ok(())
    }
}

fn key_name(key: Key) -> &'static str {
    match key {
        Key::PermissionMode => "permission_mode",
        Key::Instructions => "instructions",
        Key::Tui => "tui",
        Key::Effort => "effort",
        Key::AutoScroll => "auto_scroll",
        Key::FocusView => "focus_view",
        Key::ThinkingSummaries => "thinking_summaries",
        Key::Recap => "recap",
        Key::PromptCaching1h => "prompt_caching_1h",
        Key::GitName => "git_name",
        Key::GitEmail => "git_email",
        Key::TimeZone => "time_zone",
        Key::AgentMessages => "agent_messages",
        Key::NotificationNames => "notification_names",
        Key::SpellCheck => "spell_check",
        Key::SharedMemory => "shared_memory",
        Key::WebPorts => "web_ports",
        Key::Files => "files",
    }
}

/// Where a value comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Everybody,
    /// Nobody chose it: the most that an admin allows is less than what was
    /// chosen, or than what Claude Code would start in.
    Limit,
    User,
    System,
    /// Chosen for one terminal alone.
    Terminal,
    /// Nobody set it: Claude Code decides, or the system.
    BuiltIn,
}

/// What applies of one setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Applied<T> {
    pub value: T,
    pub source: Source,
    pub enforced: bool,
}

/// What applies in a terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Effective {
    pub permission_mode: Applied<Option<Mode>>,
    /// `bypassPermissions` if there is no limit.
    pub max_permission_mode: Mode,
    /// From wide to narrow, those that are enforced first.
    pub instructions: Vec<Applied<String>>,
    pub tui: Applied<Option<Tui>>,
    pub effort: Applied<Option<Effort>>,
    pub auto_scroll: Applied<Option<bool>>,
    pub focus_view: Applied<Option<bool>>,
    pub thinking_summaries: Applied<Option<bool>>,
    pub recap: Applied<Option<bool>>,
    pub prompt_caching_1h: Applied<Option<bool>>,
    pub git_name: Applied<Option<String>>,
    pub git_email: Applied<Option<String>>,
    pub time_zone: Applied<Option<String>>,
    pub agent_messages: Applied<Option<bool>>,
    pub notification_names: Applied<Option<bool>>,
    pub spell_check: Applied<Option<bool>>,
    pub shared_memory: Applied<Option<SharedMemory>>,
    pub web_ports: Applied<Option<WebPorts>>,
    pub files: Applied<Option<Files>>,
}

/// Decides what applies, and nothing else does: pages show this, and terminals
/// get it. `chosen` is for one terminal, and has to be allowed already.
pub fn decide(
    everybody: &Everybody,
    user: &Values,
    system: &Values,
    chosen: Option<Mode>,
) -> Effective {
    let levels = [
        (Source::System, system),
        (Source::User, user),
        (Source::Everybody, &everybody.values),
    ];
    let is_enforced = |key| everybody.enforced.contains(&key);

    fn pick<T: Clone>(
        levels: &[(Source, &Values)],
        is_enforced: bool,
        of: impl Fn(&Values) -> &Option<T>,
    ) -> Applied<Option<T>> {
        let mut those = levels
            .iter()
            .filter(|(source, _)| !is_enforced || *source == Source::Everybody);
        let found = those.find_map(|(source, values)| Some((*source, of(values).clone()?)));
        let source = found
            .as_ref()
            .map_or(Source::BuiltIn, |(source, _)| *source);
        Applied {
            value: found.map(|(_, value)| value),
            source,
            enforced: is_enforced,
        }
    }

    let mut mode = pick(&levels, is_enforced(Key::PermissionMode), |v| {
        &v.permission_mode
    });
    if let Some(chosen) = chosen.filter(|_| !mode.enforced) {
        (mode.value, mode.source) = (Some(chosen), Source::Terminal);
    }
    let most = everybody.most();
    // Claude Code starts in "auto" by itself.
    let is_too_much = mode.value.unwrap_or(Mode::Auto) > most;
    if is_too_much {
        mode.source = match mode.enforced {
            true => Source::Everybody,
            false => Source::Limit,
        };
        mode.value = Some(match mode.value {
            Some(_) => most,
            None => most.min(Mode::Default),
        });
    }
    let instructions = levels.iter().rev().filter_map(|(source, values)| {
        Some(Applied {
            value: values.instructions.clone()?,
            source: *source,
            enforced: *source == Source::Everybody && is_enforced(Key::Instructions),
        })
    });
    Effective {
        permission_mode: mode,
        max_permission_mode: most,
        instructions: instructions.collect(),
        tui: pick(&levels, is_enforced(Key::Tui), |v| &v.tui),
        effort: pick(&levels, is_enforced(Key::Effort), |v| &v.effort),
        auto_scroll: pick(&levels, is_enforced(Key::AutoScroll), |v| &v.auto_scroll),
        focus_view: pick(&levels, is_enforced(Key::FocusView), |v| &v.focus_view),
        thinking_summaries: pick(&levels, is_enforced(Key::ThinkingSummaries), |v| {
            &v.thinking_summaries
        }),
        recap: pick(&levels, is_enforced(Key::Recap), |v| &v.recap),
        prompt_caching_1h: pick(&levels, is_enforced(Key::PromptCaching1h), |v| {
            &v.prompt_caching_1h
        }),
        git_name: pick(&levels, is_enforced(Key::GitName), |v| &v.git_name),
        git_email: pick(&levels, is_enforced(Key::GitEmail), |v| &v.git_email),
        time_zone: pick(&levels, is_enforced(Key::TimeZone), |v| &v.time_zone),
        agent_messages: pick(&levels, is_enforced(Key::AgentMessages), |v| {
            &v.agent_messages
        }),
        notification_names: pick(&levels, is_enforced(Key::NotificationNames), |v| {
            &v.notification_names
        }),
        spell_check: pick(&levels, is_enforced(Key::SpellCheck), |v| &v.spell_check),
        shared_memory: pick(&levels, is_enforced(Key::SharedMemory), |v| {
            &v.shared_memory
        }),
        web_ports: pick(&levels, is_enforced(Key::WebPorts), |v| &v.web_ports),
        files: pick(&levels, is_enforced(Key::Files), |v| &v.files),
    }
}

/// One of Claude Code's options as its settings have it, and the variables that
/// would have the last word about it, with what they are to say.
struct ClaudeOption {
    enforced: bool,
    setting: Option<(&'static str, Value)>,
    /// Set in any case: Claude Code has no setting for it.
    variable: Option<(&'static str, &'static str)>,
    pins: Vec<(&'static str, &'static str)>,
}

impl Effective {
    fn options(&self) -> Vec<ClaudeOption> {
        let mut options = Vec::new();
        let mut add = |enforced, setting, variable, pins: &[_]| {
            options.push(ClaudeOption {
                enforced,
                setting,
                variable,
                pins: pins.to_vec(),
            })
        };
        if let Some(tui) = self.tui.value {
            let (off, on) = match tui {
                Tui::Default => ("1", "0"),
                Tui::Fullscreen => ("0", "1"),
            };
            let pins = [
                ("CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN", off),
                ("CLAUDE_CODE_NO_FLICKER", on),
            ];
            add(self.tui.enforced, Some(("tui", json!(tui))), None, &pins);
        }
        if let Some(effort) = self.effort.value {
            let name = match effort {
                Effort::Low => "low",
                Effort::Medium => "medium",
                Effort::High => "high",
                Effort::Xhigh => "xhigh",
            };
            let setting = Some(("effortLevel", json!(effort)));
            let pins = [("CLAUDE_CODE_EFFORT_LEVEL", name)];
            add(self.effort.enforced, setting, None, &pins);
        }
        if let Some(is_on) = self.auto_scroll.value {
            let setting = Some(("autoScrollEnabled", json!(is_on)));
            add(self.auto_scroll.enforced, setting, None, &[]);
        }
        if let Some(is_on) = self.focus_view.value {
            let view = if is_on { "focus" } else { "default" };
            let setting = Some(("viewMode", json!(view)));
            add(self.focus_view.enforced, setting, None, &[]);
        }
        if let Some(is_on) = self.thinking_summaries.value {
            let setting = Some(("showThinkingSummaries", json!(is_on)));
            add(self.thinking_summaries.enforced, setting, None, &[]);
        }
        if let Some(is_on) = self.recap.value {
            let setting = Some(("awaySummaryEnabled", json!(is_on)));
            let pins = [("CLAUDE_CODE_ENABLE_AWAY_SUMMARY", switch(is_on))];
            add(self.recap.enforced, setting, None, &pins);
        }
        if let Some(is_on) = self.prompt_caching_1h.value {
            let variable = Some(("ENABLE_PROMPT_CACHING_1H", switch(is_on)));
            let ttl = if is_on { "1h" } else { "5m" };
            let pins = [
                ("CLAUDE_CODE_PROMPT_CACHE_TTL", ttl),
                ("FORCE_PROMPT_CACHING_5M", switch(!is_on)),
            ];
            add(self.prompt_caching_1h.enforced, None, variable, &pins);
        }
        options
    }

    /// The variables of the terminal itself, with whether each is enforced.
    pub(crate) fn variables(&self) -> Vec<(&'static str, &str, bool)> {
        let mut variables = Vec::new();
        for (names, applied) in [
            (
                &["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"][..],
                &self.git_name,
            ),
            (
                &["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"],
                &self.git_email,
            ),
            (&["TZ"], &self.time_zone),
        ] {
            if let Some(value) = &applied.value {
                let each = names.iter();
                variables.extend(each.map(|name| (*name, value.as_str(), applied.enforced)));
            }
        }
        variables
    }

    /// The variables that no secret may set beside these settings, in capitals:
    /// one of the two would not apply, and nobody would see which.
    pub fn reserved(&self) -> Vec<&'static str> {
        let mut names: Vec<&str> = Vec::new();
        names.extend(self.variables().iter().map(|(name, ..)| *name));
        for option in self.options() {
            names.extend(option.variable.iter().map(|(name, _)| *name));
            names.extend(option.pins.iter().map(|(name, _)| *name));
        }
        if !self.instructions.is_empty() {
            names.extend(WITHOUT_INSTRUCTIONS);
        }
        if self.permission_mode.value.is_some() {
            // Claude Code starts in "default" with it, whatever is chosen.
            names.push("CLAUDE_CODE_SUBPROCESS_ENV_SCRUB");
        }
        if self.needs_guard() {
            names.push(AROUND_HOOKS);
        }
        names
    }

    /// Whether the overview of agents shows how their last message begins. It does
    /// if nobody says anything about it.
    pub fn shows_messages(&self) -> bool {
        self.agent_messages.value.unwrap_or(true)
    }

    /// What agents may do with the shared memory: all if nobody says anything about
    /// it. No terminal has to be told, since the service asks this at each use.
    pub fn shared_memory(&self) -> SharedMemory {
        self.shared_memory.value.unwrap_or_default()
    }

    /// Whether ports can have addresses: yes if nobody says anything about it. No
    /// terminal has to be told of this either.
    pub fn web_ports(&self) -> WebPorts {
        self.web_ports.value.unwrap_or_default()
    }

    /// Whether any of it may not be missing in a terminal.
    fn is_enforced(&self) -> bool {
        self.max_permission_mode < Mode::BypassPermissions
            || self.permission_mode.enforced
            || self.instructions.iter().any(|part| part.enforced)
            || self.options().iter().any(|option| option.enforced)
            || self.variables().iter().any(|(.., enforced)| *enforced)
    }

    /// What the `claude` that a terminal starts is told, for what is not enforced.
    /// Nothing in it is a text that somebody wrote.
    pub fn start(&self) -> Start {
        let (mut settings, mut env) = (Map::new(), Map::new());
        for option in self.options().into_iter().filter(|option| !option.enforced) {
            settings.extend(option.setting.map(|(name, value)| (name.into(), value)));
            let variable = option.variable;
            env.extend(variable.map(|(name, value)| (name.into(), value.into())));
        }
        if !env.is_empty() {
            settings.insert("env".into(), env.into());
        }
        Start {
            mode: self.permission_mode.value,
            settings,
            memory: None,
            aws: None,
        }
    }

    /// Whether a hook has to look at the permission mode: Claude Code has no
    /// setting to turn off those below "auto".
    fn needs_guard(&self) -> bool {
        self.max_permission_mode < Mode::AcceptEdits
    }

    /// The text of the file that Claude Code ranks above everything else, empty
    /// if there is nothing for it. The instructions are beside it.
    pub fn file(&self) -> String {
        let (mut file, mut env) = (Map::new(), Map::new());
        for option in self.options().into_iter().filter(|option| option.enforced) {
            file.extend(option.setting.map(|(name, value)| (name.into(), value)));
            let pins = option.variable.into_iter().chain(option.pins);
            env.extend(pins.map(|(name, value)| (name.into(), value.into())));
        }
        for (name, value, _) in self.variables().into_iter().filter(|(.., is)| *is) {
            env.insert(name.into(), value.into());
        }
        if !self.instructions.is_empty() {
            env.extend(WITHOUT_INSTRUCTIONS.map(|name| (name.into(), "0".into())));
        }
        self.restrict_modes(&mut file);
        if self.needs_guard() {
            env.insert(AROUND_HOOKS.into(), "".into());
        }
        if !env.is_empty() {
            file.insert("env".into(), env.into());
        }
        match file.is_empty() {
            true => String::new(),
            false => Value::from(file).to_string(),
        }
    }

    /// What Claude is told besides, empty if there is nothing.
    pub fn instructions(&self) -> String {
        let each: Vec<&str> = self.instructions.iter().map(|p| &*p.value).collect();
        each.join("\n\n")
    }

    fn restrict_modes(&self, file: &mut Map<String, Value>) {
        let most = self.max_permission_mode;
        let mut permissions = Map::new();
        if self.permission_mode.enforced {
            permissions.insert("defaultMode".into(), json!(self.permission_mode.value));
        } else if most < Mode::Default {
            // What it would start in is not allowed.
            permissions.insert("defaultMode".into(), json!(most));
        }
        if most < Mode::BypassPermissions {
            permissions.insert("disableBypassPermissionsMode".into(), json!("disable"));
        }
        if most < Mode::Auto {
            file.insert("disableAutoMode".into(), json!("disable"));
        }
        if self.needs_guard() {
            // Before each use of a tool.
            let hook = json!({ "type": "command", "command": guard(most), "timeout": 10 });
            let hooks = json!({ "PreToolUse": [{ "matcher": "*", "hooks": [hook] }] });
            file.insert("hooks".into(), hooks);
        }
        if !permissions.is_empty() {
            file.insert("permissions".into(), permissions.into());
        }
    }
}

/// Each of them makes Claude Code start without any instructions.
const WITHOUT_INSTRUCTIONS: [&str; 3] = [
    "CLAUDE_CODE_DISABLE_CLAUDE_MDS",
    "CLAUDE_CODE_SAFE_MODE",
    "CLAUDE_CODE_SIMPLE",
];

/// What this names runs instead of each hook, and is given the hook to run.
const AROUND_HOOKS: &str = "CLAUDE_CODE_SHELL_PREFIX";

fn switch(is_on: bool) -> &'static str {
    match is_on {
        true => "1",
        false => "0",
    }
}

/// Refuses a tool in a mode that allows more than `most`, and in one that it
/// does not know. In what Claude Code says about the tool a quote is escaped, so
/// that no text there can pass for the mode. A tool of somebody else can have a
/// field with this name, so any mode that is refused counts first.
fn guard(most: Mode) -> String {
    let pattern = |mode: &str| format!(r#"*'"permission_mode":"{mode}"'*"#);
    let of = |is_wanted: &dyn Fn(Mode) -> bool| {
        let modes = Mode::ALL.into_iter().filter(|mode| is_wanted(*mode));
        let mut patterns: Vec<String> = modes.map(|mode| pattern(mode.as_str())).collect();
        if is_wanted(Mode::Default) {
            // Its other name.
            patterns.push(pattern("manual"));
        }
        patterns.join("|")
    };
    // As the screen calls them. "dontAsk" cannot be reached there.
    let switch = match most {
        Mode::Plan => "Switch to plan mode with Shift+Tab",
        Mode::DontAsk => "Switch to plan mode with Shift+Tab, or open another terminal",
        _ => "Switch to manual or plan mode with Shift+Tab",
    };
    include_str!("settings/guard.sh")
        .replace("REFUSED", &of(&|mode| mode > most))
        .replace("ALLOWED", &of(&|mode| mode <= most))
        .replace("SWITCH", switch)
}

/// How a terminal starts `claude`.
#[derive(Clone, Default)]
pub struct Start {
    mode: Option<Mode>,
    /// As a settings file of Claude Code has them. What else is to be in them has
    /// to be added here: of two `--settings` Claude Code drops the first without a
    /// word.
    pub settings: Map<String, Value>,
    /// Where the shared memory is, if the terminal has its credential.
    pub memory: Option<Url>,
    /// What `env` of the settings says about a backend on Amazon Bedrock, but for what is
    /// secret.
    pub aws: Option<Vec<(&'static str, String)>>,
}

/// An empty one of these is there for the AWS CLI, which then finds no credentials. The last
/// is the secret itself. Claude Code looks at none of them, since it has a command.
const NOT_IN_SETTINGS: [&str; 3] = [
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE",
    "AWS_CONTAINER_AUTHORIZATION_TOKEN",
];

/// Makes `settings` say where Claude Code gets credentials of AWS and what it talks to.
/// **These rank above the files of a user and of a project**, so nothing in one of those
/// leads the credentials or the code to another place: what is not set is there as nothing.
fn add_aws(settings: &mut Map<String, Value>, variables: &[(&'static str, String)]) {
    settings.insert("awsCredentialExport".into(), bedrock::COMMAND.into());
    // Before it runs one, Claude Code asks AWS who the person is, with a key of theirs.
    settings.insert("awsAuthRefresh".into(), "".into());
    let env = settings.entry("env").or_insert_with(|| json!({}));
    let Some(env) = env.as_object_mut() else {
        return;
    };
    let empty = RESERVED_BY_BACKEND.iter().chain(&RESERVED_BY_BEDROCK);
    // A secret may set the last, for other programs.
    let empty = empty.chain(&["AWS_ENDPOINT_URL"]);
    let empty = empty.filter(|name| !NOT_IN_SETTINGS.contains(name));
    env.extend(empty.map(|name| (name.to_string(), "".into())));
    let set = variables.iter();
    env.extend(set.map(|(name, value)| (name.to_string(), value.as_str().into())));
}

/// What Claude Code calls the shared memory.
pub(crate) const MEMORY: &str = "triple-c-memory";

impl Start {
    /// The arguments. Only this makes them, once, right before the start.
    pub fn arguments(&self) -> Vec<String> {
        let mut arguments = Vec::new();
        if let Some(mode) = self.mode {
            arguments.extend(["--permission-mode", mode.as_str()].map(String::from));
        }
        let mut settings = self.settings.clone();
        if let Some(url) = &self.memory {
            // Claude Code puts the value in. Here everybody on the system can read it.
            let token = format!("Bearer ${{{}}}", notes::VARIABLE);
            let headers = json!({ "Authorization": token });
            let server = json!({ "type": "http", "url": url, "headers": headers });
            let servers = json!({ "mcpServers": { MEMORY: server } });
            arguments.extend(["--mcp-config".into(), servers.to_string()]);
            // Looking needs no question. Whether changing does is for the mode to say.
            let allowed = ["search_notes", "read_note"];
            let allowed = allowed.map(|tool| format!("mcp__{MEMORY}__{tool}"));
            settings.insert("permissions".into(), json!({ "allow": allowed }));
        }
        if let Some(variables) = &self.aws {
            add_aws(&mut settings, variables);
        }
        if !settings.is_empty() {
            let settings = Value::from(settings).to_string();
            arguments.extend(["--settings".into(), settings]);
        }
        arguments
    }
}

/// What a terminal is given of the settings. Without Debug, which would show the
/// instructions.
#[derive(Clone, Default)]
pub struct Prepared {
    /// Those of everybody that it was made from.
    everybody: Everybody,
    pub start: Start,
    file: String,
    /// As a settings file has them, and as a rule.
    claude_md: String,
    instructions: String,
    zone: Option<String>,
    is_zone_enforced: bool,
    is_enforced: bool,
    /// See [`Effective::shows_messages`].
    pub shows_messages: bool,
    /// See [`Effective::shared_memory`].
    pub shared_memory: SharedMemory,
}

/// They hold what goes into the files, and the time zone. No secret can have such
/// a name.
const TEXT: &str = "TRIPLE_C_SETTINGS";
const CLAUDE_MD: &str = "TRIPLE_C_CLAUDE_MD";
const INSTRUCTIONS: &str = "TRIPLE_C_INSTRUCTIONS";
const ZONE: &str = "TRIPLE_C_TIME_ZONE";
const WRITE: &str = include_str!("settings/write.sh");

const NOT_WRITTEN: &str = "the settings of Claude Code could not be put in place: \
                           /etc/claude-code on the system cannot be written, or not be read";
const NOT_ROOT: &str = "the settings of Claude Code could not be put in place: this service is \
                        not allowed to act as root on the system";
const NO_ZONE: &str = "the system does not know the time zone that is set: choose another";

impl Prepared {
    pub fn new(everybody: Everybody, effective: &Effective) -> Prepared {
        let instructions = effective.instructions();
        let (claude_md, instructions) = match instructions.is_empty() {
            true => (String::new(), instructions),
            false => (
                json!({ "claudeMd": instructions }).to_string(),
                // Its first line could say that the rest is only for some files.
                format!("\n{instructions}"),
            ),
        };
        Prepared {
            everybody,
            start: effective.start(),
            file: effective.file(),
            claude_md,
            instructions,
            zone: effective.time_zone.value.clone(),
            is_zone_enforced: effective.time_zone.enforced,
            is_enforced: effective.is_enforced(),
            shows_messages: effective.shows_messages(),
            shared_memory: effective.shared_memory(),
        }
    }

    /// How long the texts are that go to the system.
    pub fn size(&self) -> usize {
        self.file.len() + self.claude_md.len() + self.instructions.len()
    }

    /// Makes these all the settings that Claude Code gets from this service on
    /// the system, also in shells and terminals that are open. Says what a
    /// terminal goes without, and takes that out of its `env`. It fails instead if
    /// that may leave out something that is enforced.
    pub async fn put(
        &self,
        agent: &AgentClient,
        env: &mut Vec<Zeroizing<String>>,
    ) -> Result<Option<&'static str>, AgentError> {
        let zone = self.zone.as_deref().unwrap_or_default();
        let variables = [
            (TEXT, &*self.file),
            (CLAUDE_MD, &self.claude_md),
            (INSTRUCTIONS, &self.instructions),
            (ZONE, zone),
        ];
        let variables = variables.map(|(name, value)| Zeroizing::new(format!("{name}={value}")));
        // With its path: the user can put another one before it.
        let command = ["/bin/sh", "-c", WRITE, "triple-c-settings"].map(String::from);
        let done = terminals::run_as_root(agent, command.to_vec(), &variables).await;
        let mut is_enforced = self.is_enforced;
        let problem = match done.map(|done| done.exit_code) {
            Ok(0) => return Ok(None),
            Ok(4) => {
                env.retain(|pair| !pair.starts_with("TZ="));
                // All else is in place.
                is_enforced = self.is_zone_enforced;
                NO_ZONE
            }
            Ok(_) => NOT_WRITTEN,
            // There cannot be older ones either.
            Err(AgentError::Refused(_)) if self.size() == 0 && zone.is_empty() => return Ok(None),
            Err(AgentError::Refused(_)) => {
                // Nobody looked whether there is such a zone.
                env.retain(|pair| !pair.starts_with("TZ="));
                NOT_ROOT
            }
            Err(error) => return Err(error),
        };
        match is_enforced {
            true => Err(AgentError::NoSettings(problem)),
            false => Ok(Some(problem)),
        }
    }

    /// Fails if an admin changed something since this was made.
    pub async fn check_still(&self, db: impl PgExecutor<'_>) -> Result<(), ApiError> {
        let now = find(db, None, None).await?.everybody;
        match now.set == self.everybody {
            true => Ok(()),
            false => Err(ApiError::Conflict(
                "an admin changed the settings meanwhile; open the terminal again".into(),
            )),
        }
    }
}

/// What is saved at one level.
#[derive(Debug, Clone, Default)]
pub struct Saved<T> {
    pub set: T,
    /// Another one after each change, and 0 before the first.
    pub version: i32,
}

/// What is saved at each level that was asked for.
#[derive(Debug, Clone, Default)]
pub struct Levels {
    pub everybody: Saved<Everybody>,
    pub user: Saved<Values>,
    pub system: Saved<Values>,
}

impl Levels {
    pub fn effective(&self) -> Effective {
        let (user, system) = (&self.user.set, &self.system.set);
        decide(&self.everybody.set, user, system, None)
    }

    /// What applies in a new terminal, with the mode that was chosen for it. All
    /// is checked again: the rules may be newer than what was saved.
    pub fn for_terminal(&self, chosen: Option<Mode>) -> Result<Effective, ApiError> {
        let of = |whose: &str, error: ApiError| match error {
            ApiError::Invalid(reason) => ApiError::Conflict(format!(
                "the settings {whose} cannot be used any more, and have to be saved again: {reason}"
            )),
            error => error,
        };
        let everybody = self.everybody.set.clone().checked();
        let everybody = everybody.map_err(|error| of("for everybody", error))?;
        let user = self.user.set.clone().checked();
        let user = user.map_err(|error| of("of your account", error))?;
        let system = self.system.set.clone().checked();
        let system = system.map_err(|error| of("of the system", error))?;
        if let Some(mode) = chosen {
            let is_enforced = everybody.enforced.contains(&Key::PermissionMode);
            if is_enforced && everybody.values.permission_mode != chosen {
                return Err(ApiError::Refused(
                    "the permission mode is set by an admin, and nobody can change it".into(),
                ));
            }
            everybody.check_mode(mode)?;
        }
        Ok(decide(&everybody, &user, &system, chosen))
    }
}

/// The settings of everybody, and of this user and system, in one look.
pub async fn find(
    db: impl PgExecutor<'_>,
    user: Option<Uuid>,
    system: Option<SystemId>,
) -> Result<Levels> {
    #[derive(sqlx::FromRow)]
    struct Row {
        scope: String,
        chosen: Json<Map<String, Value>>,
        enforced: Json<Vec<Value>>,
        max_permission_mode: Option<String>,
        version: i32,
    }
    let rows: Vec<Row> = sqlx::query_as(
        "SELECT scope, chosen, enforced, max_permission_mode, version FROM settings
         WHERE scope = 'everybody' OR user_id = $1 OR system_id = $2",
    )
    .bind(user)
    .bind(system.map(|system| system.0))
    .fetch_all(db)
    .await
    .context("cannot look up settings")?;
    let mut levels = Levels::default();
    for row in rows {
        let (values, version) = (Values::from_saved(row.chosen.0)?, row.version);
        match &*row.scope {
            "everybody" => {
                let max = row.max_permission_mode.map(|mode| {
                    let mode = serde_json::from_value(mode.into());
                    mode.context("cannot read the most that a permission mode can allow")
                });
                let enforced = row.enforced.0.into_iter();
                let set = Everybody {
                    values,
                    // As with the values: one that is not known.
                    enforced: enforced
                        .filter_map(|key| serde_json::from_value(key).ok())
                        .collect(),
                    max_permission_mode: max.transpose()?,
                };
                levels.everybody = Saved { set, version };
            }
            "user" => {
                levels.user = Saved {
                    set: values,
                    version,
                }
            }
            _ => {
                levels.system = Saved {
                    set: values,
                    version,
                }
            }
        }
    }
    Ok(levels)
}

/// Locks the settings of everybody until `tx` ends.
pub async fn lock_everybody(tx: &mut Transaction<'_, Postgres>) -> Result<()> {
    sqlx::query("SELECT 1 FROM settings WHERE scope = 'everybody' FOR UPDATE")
        .execute(&mut **tx)
        .await
        .context("cannot lock the settings")?;
    Ok(())
}

/// Replaces those of everybody, which must be locked.
pub async fn save_everybody(tx: &mut Transaction<'_, Postgres>, new: &Everybody) -> Result<()> {
    sqlx::query(
        "UPDATE settings SET chosen = $1, enforced = $2, max_permission_mode = $3,
                version = version + 1, updated_at = now()
         WHERE scope = 'everybody'",
    )
    .bind(Json(&new.values))
    .bind(Json(&new.enforced))
    .bind(new.max_permission_mode.map(Mode::as_str))
    .execute(&mut **tx)
    .await
    .context("cannot save the settings of everybody")?;
    Ok(())
}

/// Replaces those of a user or a system, whose row must be locked.
pub async fn save(tx: &mut Transaction<'_, Postgres>, whose: Whose, new: &Values) -> Result<()> {
    let (scope, user, system) = match whose {
        Whose::User(id) => ("user", Some(id), None),
        Whose::System(id) => ("system", None, Some(id.0)),
    };
    sqlx::query(
        "INSERT INTO settings (scope, user_id, system_id, chosen) VALUES ($1, $2, $3, $4)
         ON CONFLICT ON CONSTRAINT settings_one_per_owner DO UPDATE
         SET chosen = excluded.chosen, version = settings.version + 1, updated_at = now()",
    )
    .bind(scope)
    .bind(user)
    .bind(system)
    .bind(Json(new))
    .execute(&mut **tx)
    .await
    .context("cannot save settings")?;
    Ok(())
}

#[derive(Debug, Clone, Copy)]
pub enum Whose {
    User(Uuid),
    System(SystemId),
}

#[cfg(test)]
mod tests;

/// Those of these systems of `user` whose agents' messages may be shown.
pub async fn showing_messages(
    db: &PgPool,
    user: Uuid,
    systems: &[SystemId],
) -> Result<HashSet<SystemId>> {
    where_so(db, user, systems, Effective::shows_messages).await
}

/// Those of these systems of `user` that a notification may name, with their
/// terminals.
pub async fn naming_in_notifications(
    db: &PgPool,
    user: Uuid,
    systems: &[SystemId],
) -> Result<HashSet<SystemId>> {
    let is_so = |applied: &Effective| applied.notification_names.value.unwrap_or(true);
    where_so(db, user, systems, is_so).await
}

/// Those of these systems of `user` of which `is_so` says that by what applies.
async fn where_so(
    db: &PgPool,
    user: Uuid,
    systems: &[SystemId],
    is_so: impl Fn(&Effective) -> bool,
) -> Result<HashSet<SystemId>> {
    let wide = find(db, Some(user), None).await?;
    let ids: Vec<Uuid> = systems.iter().map(|system| system.0).collect();
    let own: Vec<(Uuid, Json<Map<String, Value>>)> =
        sqlx::query_as("SELECT system_id, chosen FROM settings WHERE system_id = ANY($1)")
            .bind(ids)
            .fetch_all(db)
            .await
            .context("cannot look up the settings of systems")?;
    let own = own.into_iter();
    let own = own.map(|(id, set)| Ok((id, Values::from_saved(set.0)?)));
    let own: HashMap<Uuid, Values> = own.collect::<Result<_>>()?;
    let none = Values::default();
    let shows = |system: &&SystemId| {
        let system = own.get(&system.0).unwrap_or(&none);
        is_so(&decide(&wide.everybody.set, &wide.user.set, system, None))
    };
    Ok(systems.iter().filter(shows).copied().collect())
}
