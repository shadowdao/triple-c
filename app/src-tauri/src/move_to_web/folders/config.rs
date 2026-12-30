//! What of the settings of a repository comes, and what is lost. **No config
//! comes as it is**: it can name programs, and people have passwords in it. The
//! program in the system writes a new one from the few values here.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::names::{is_address, is_ref, is_rule};
use crate::move_to_web::keys::is_opaque;

const MOST_RULES: usize = 8;

/// One setting, as `git config --list --show-scope` tells it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setting {
    /// Of the repository or of one worktree, and not of the person.
    pub is_local: bool,
    /// Its parts, as in `remote`, `origin`, `url`. The one in the middle can be missing.
    pub section: String,
    pub of: Option<String>,
    pub name: String,
    /// None for one that only stands there, which means `true`.
    pub value: Option<String>,
}

impl Setting {
    pub fn parse(scope: &str, text: &str) -> Option<Setting> {
        let (key, value) = match text.split_once('\n') {
            Some((key, value)) => (key, Some(value.to_string())),
            None => (text, None),
        };
        let (section, rest) = key.split_once('.')?;
        let (of, name) = match rest.rsplit_once('.') {
            Some((of, name)) => (Some(of.to_string()), name),
            None => (None, rest),
        };
        Some(Setting {
            is_local: matches!(scope, "local" | "worktree"),
            section: section.to_string(),
            of,
            name: name.to_string(),
            value,
        })
    }

    fn is(&self, section: &str, name: &str) -> bool {
        self.section == section && self.name == name
    }

    fn is_true(&self) -> bool {
        let small = self.value.as_deref().map(str::to_ascii_lowercase);
        !matches!(small.as_deref(), Some("" | "false" | "no" | "off" | "0"))
    }
}

/// What people have to be told before anything is sent. **Only these words are
/// shown**, never a setting itself: a stranger wrote it, and it can be secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Lost {
    /// `user.name` and its like: commits get the author of the system.
    Author,
    /// `core.symlinks`, `core.eol`, `core.precomposeunicode`.
    Usual,
    /// Git no longer knows which files were left out on purpose.
    Sparse,
    /// Settings of one worktree alone.
    OfWorktree,
    /// `git worktree prune` may remove it if its folder is gone.
    Locked,
    Hooks,
    Filter,
    Alias,
    Include,
    Credential,
    /// `url.….insteadOf`: other names for addresses.
    InsteadOf,
    /// `info/attributes`.
    Attributes,
    /// The address of a remote has a user, a password or a token, or is a path or a
    /// program. The remote stays.
    Remote,
    /// There was a user or a password in the address of a remote. The remote
    /// comes, without that.
    Password,
    /// What a branch follows, or a rule or a further address of a remote.
    Follows,
    Submodule,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Remote {
    pub remote: String,
    pub of: String,
    pub url: String,
    pub push: Option<String>,
    pub fetch: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Follows {
    pub follows: String,
    pub of: String,
    pub remote: String,
    pub merge: String,
    pub rebase: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Module {
    pub module: String,
    pub of: String,
    pub url: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Values {
    pub remotes: Vec<Remote>,
    pub follows: Vec<Follows>,
    pub modules: Vec<Module>,
    pub lost: BTreeSet<Lost>,
    /// Its objects are fetched when they are needed.
    pub is_partial: bool,
    /// Its branches are not in files.
    pub has_other_form: bool,
}

/// An address that may come, and whether something was taken out of it. A user
/// is only needed with `ssh`; with others it is often a token.
fn address(text: &str) -> Option<(String, bool)> {
    let mut url = text.to_string();
    for scheme in ["https://", "http://", "git://"] {
        if let Some(rest) = text.strip_prefix(scheme) {
            let host = rest.split('/').next().unwrap_or("");
            if let Some((user, _)) = host.rsplit_once('@') {
                url = format!("{scheme}{}", &rest[user.len() + 1..]);
            }
        }
    }
    // Whatever is before a further `@` can be a password with a `/` in it, or a token.
    let is_web = url.contains("://") && !url.starts_with("ssh://");
    if is_web && url.contains('@') {
        return None;
    }
    // Some services take a token as a folder.
    let is_fine = is_address(&url) && !url.split('/').any(is_opaque);
    let is_other = url != text;
    is_fine.then_some((url, is_other))
}

/// `of` is the place of the repository.
pub fn values(settings: &[Setting], of: &str) -> Values {
    let mut found = Values::default();
    let mut remotes: BTreeMap<&str, Vec<&Setting>> = BTreeMap::new();
    let mut branches: BTreeMap<&str, Vec<&Setting>> = BTreeMap::new();
    let mut modules: BTreeMap<&str, Vec<&Setting>> = BTreeMap::new();
    // Those of the person are true for all repositories, and never came.
    for one in settings.iter().filter(|one| one.is_local) {
        let name = one.name.as_str();
        let lost = match (one.section.as_str(), one.of.as_deref()) {
            ("remote", Some(of)) => {
                remotes.entry(of).or_default().push(one);
                None
            }
            ("branch", Some(of)) => {
                branches.entry(of).or_default().push(one);
                None
            }
            ("submodule", Some(of)) => {
                modules.entry(of).or_default().push(one);
                None
            }
            ("user" | "author" | "committer", _) => Some(Lost::Author),
            ("core", None) => match name {
                "repositoryformatversion"
                | "filemode"
                | "bare"
                | "logallrefupdates"
                | "ignorecase"
                | "autocrlf"
                | "worktree" => None,
                "symlinks" | "eol" | "precomposeunicode" => Some(Lost::Usual),
                "sparsecheckout" | "sparsecheckoutcone" => one.is_true().then_some(Lost::Sparse),
                "hookspath" => Some(Lost::Hooks),
                _ => Some(Lost::Other),
            },
            ("extensions", None) => match name {
                "objectformat" => None,
                "worktreeconfig" => one.is_true().then_some(Lost::OfWorktree),
                "partialclone" => {
                    found.is_partial = true;
                    None
                }
                "refstorage" => {
                    found.has_other_form |= one.value.as_deref() != Some("files");
                    None
                }
                _ => Some(Lost::Other),
            },
            ("filter", _) => Some(Lost::Filter),
            ("alias", _) => Some(Lost::Alias),
            ("include" | "includeif", _) => Some(Lost::Include),
            ("credential", _) => Some(Lost::Credential),
            ("url", _) => Some(Lost::InsteadOf),
            // The submodules that are active, by a pattern.
            ("submodule", None) => Some(Lost::Submodule),
            _ => Some(Lost::Other),
        };
        found.lost.extend(lost);
    }

    for (name, settings) in remotes {
        found.is_partial |= settings
            .iter()
            .any(|one| one.name == "promisor" && one.is_true());
        let all = |what: &str| -> Vec<&str> {
            let those = settings.iter().filter(|one| one.name == what);
            those.filter_map(|one| one.value.as_deref()).collect()
        };
        let (urls, pushes) = (all("url"), all("pushurl"));
        // One that has only settings, such as those of a remote that is gone.
        let Some(first) = urls.first() else {
            found.lost.insert(Lost::Other);
            continue;
        };
        let Some((url, was_cut)) = address(first).filter(|_| is_ref(name)) else {
            found.lost.insert(Lost::Remote);
            continue;
        };
        let push = pushes.first().and_then(|push| address(push));
        if was_cut || push.as_ref().is_some_and(|(_, was_cut)| *was_cut) {
            found.lost.insert(Lost::Password);
        }
        let rules = all("fetch");
        let fetch: Vec<String> = rules
            .iter()
            .filter(|rule| is_rule(rule))
            .take(MOST_RULES)
            .map(|rule| rule.to_string())
            .collect();
        if urls.len() > 1
            || pushes.len() > 1
            || (push.is_none() && !pushes.is_empty())
            || fetch.len() < rules.len()
        {
            found.lost.insert(Lost::Follows);
        }
        let is_known =
            |one: &&Setting| matches!(one.name.as_str(), "url" | "pushurl" | "fetch" | "promisor");
        if !settings.iter().all(is_known) {
            found.lost.insert(Lost::Other);
        }
        found.remotes.push(Remote {
            remote: name.to_string(),
            of: of.to_string(),
            url,
            push: push.map(|(push, _)| push),
            fetch,
        });
    }
    for (name, settings) in branches {
        let last = |what: &str| {
            let one = settings.iter().rev().find(|one| one.name == what)?;
            one.value.as_deref()
        };
        let merges = settings.iter().filter(|one| one.name == "merge").count();
        if let (Some(remote), Some(merge)) = (last("remote"), last("merge")) {
            let is_there = remote == "." || found.remotes.iter().any(|one| one.remote == remote);
            let fits = is_ref(name) && is_ref(merge) && merge.starts_with("refs/") && is_there;
            if fits && merges == 1 {
                found.follows.push(Follows {
                    follows: name.to_string(),
                    of: of.to_string(),
                    remote: remote.to_string(),
                    merge: merge.to_string(),
                    rebase: match last("rebase") {
                        Some("true") => Some(true),
                        Some("false") => Some(false),
                        _ => None,
                    },
                });
            } else {
                found.lost.insert(Lost::Follows);
            }
        }
        let is_known = |one: &&&Setting| matches!(one.name.as_str(), "remote" | "merge" | "rebase");
        if settings.iter().filter(is_known).count() < settings.len() {
            found.lost.insert(Lost::Other);
        }
    }
    for (name, settings) in modules {
        let url = settings.iter().rev().find(|one| one.name == "url");
        let is_active = settings
            .iter()
            .rev()
            .find(|one| one.name == "active")
            .is_none_or(|one| one.is_true());
        let Some(url) = url.filter(|_| is_active) else {
            continue;
        };
        match address(url.value.as_deref().unwrap_or("")).filter(|_| is_ref(name)) {
            Some((url, was_cut)) => {
                if was_cut {
                    found.lost.insert(Lost::Password);
                }
                found.modules.push(Module {
                    module: name.to_string(),
                    of: of.to_string(),
                    url,
                });
            }
            None => {
                found.lost.insert(Lost::Submodule);
            }
        }
    }
    found
}

/// `core.autocrlf` as it may come, from its last value and from what git says of
/// it as a yes or a no.
pub fn autocrlf(settings: &[Setting], said: &str) -> Option<&'static str> {
    let last = settings
        .iter()
        .rev()
        .find(|one| one.is("core", "autocrlf"))?;
    if last
        .value
        .as_deref()
        .is_some_and(|value| value.eq_ignore_ascii_case("input"))
    {
        return Some("input");
    }
    match said {
        "true" => Some("true"),
        "false" => Some("false"),
        _ => None,
    }
}
