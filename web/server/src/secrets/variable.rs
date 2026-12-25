//! Which environment variables a secret may set. Many make programs run code
//! or send their traffic elsewhere, and so would hand every system that gets
//! them to whoever set them. No list of those can be complete, so in shared
//! secrets a variable is for admins unless its name says that it is harmless.

use serde_json::{json, Value};

/// Who may set a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableRule {
    /// Whoever may change the secret, so a team's manager too.
    Anyone,
    /// For others only an admin; for themselves anyone.
    AdminIfShared,
    /// The service sets it, or needs it left alone.
    Nobody,
}

/// `TMUX_TMPDIR` would hide a terminal from this service.
const NOBODY: [&str; 5] = ["PATH", "HOME", "TERM", "TMUX", "TMUX_TMPDIR"];
const NOBODY_PREFIXES: [&str; 3] = ["LD_", "TRIPLEC_", "TRIPLE_C_"];

/// What the name of a variable must end in, after something else, for
/// [`VariableRule::Anyone`]. Never add an ending such as `_URL`, `_HOST`,
/// `_OPTIONS` or `_PATH`: those redirect or load things.
pub const CREDENTIAL_ENDINGS: [&str; 7] = [
    "_TOKEN",
    "_KEY",
    "_SECRET",
    "_PASSWORD",
    "_PASSPHRASE",
    "_USERNAME",
    "_USER",
];

/// For admins whatever the ending: a second check, on names that programs are
/// known to act on.
const ADMIN: [&str; 27] = [
    "BASH_ENV",
    "ENV",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "BASHOPTS",
    "IFS",
    "PS0",
    "PS1",
    "PS2",
    "PS3",
    "PS4",
    "ZDOTDIR",
    "SHELL",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "MANPAGER",
    "BROWSER",
    "RUBYOPT",
    "RUBYLIB",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
    "MAKEFLAGS",
    "GNUMAKEFLAGS",
    "TAR_OPTIONS",
    "REQUESTS_CA_BUNDLE",
];
const ADMIN_PREFIXES: [&str; 29] = [
    "NODE_",
    "NPM_CONFIG_",
    "YARN_",
    "BUN_",
    "PYTHON",
    "PIP_",
    "UV_",
    "PERL5",
    "BUNDLE_",
    "GEM_",
    "PHP",
    "LUA_",
    "GO",
    "CARGO_",
    "RUSTC",
    "MAVEN_",
    "GRADLE_",
    "DOTNET_",
    "DOCKER_",
    "GIT_",
    "SSH_",
    "SSL_CERT_",
    "OPENSSL_",
    "CURL_",
    "XDG_",
    "LESS",
    "ANTHROPIC_",
    "CLAUDE_",
    "AWS_",
];
const ADMIN_SUFFIX: &str = "PROXY";

/// The rule for the variable `name`, in whichever case it is written: some
/// programs read `http_proxy`, and others `HTTP_PROXY`.
///
/// Saving a secret applies it. Whoever hands variables to a system applies it
/// again, for secrets saved under older rules.
pub fn variable_rule(name: &str) -> VariableRule {
    let name = name.to_ascii_uppercase();
    let name = name.as_str();
    let has_prefix = |prefixes: &[&str]| prefixes.iter().any(|prefix| name.starts_with(prefix));
    if NOBODY.contains(&name) || has_prefix(&NOBODY_PREFIXES) {
        return VariableRule::Nobody;
    }
    let is_listed =
        ADMIN.contains(&name) || has_prefix(&ADMIN_PREFIXES) || name.ends_with(ADMIN_SUFFIX);
    let is_credential = CREDENTIAL_ENDINGS
        .iter()
        .filter_map(|ending| name.strip_suffix(ending))
        .any(|start| !start.is_empty());
    if is_credential && !is_listed {
        VariableRule::Anyone
    } else {
        VariableRule::AdminIfShared
    }
}

/// The names for the page, which says before anything is sent what [`variable_rule`] will
/// say: `isReserved` and `isOnlyForAdmins` in `static/variables.js`.
pub fn rules() -> Value {
    json!({
        "nobody": { "names": NOBODY, "beginnings": NOBODY_PREFIXES },
        "admins": { "names": ADMIN, "beginnings": ADMIN_PREFIXES, "endings": [ADMIN_SUFFIX] },
        "endings": CREDENTIAL_ENDINGS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_in_both_cases() {
        for (rule, names) in [
            (
                VariableRule::Nobody,
                "PATH HOME TERM TMUX TMUX_TMPDIR LD_PRELOAD LD_LIBRARY_PATH LD_ TRIPLEC_A TRIPLE_C_A",
            ),
            (
                VariableRule::AdminIfShared,
                "BASH_ENV ENV PROMPT_COMMAND SHELLOPTS BASHOPTS IFS SHELL EDITOR VISUAL PAGER \
                 BROWSER NODE_OPTIONS NODE_EXTRA_CA_CERTS NPM_CONFIG_REGISTRY PYTHONPATH \
                 PYTHONSTARTUP PIP_INDEX_URL PERL5OPT PERL5LIB RUBYOPT RUBYLIB JAVA_TOOL_OPTIONS \
                 _JAVA_OPTIONS JDK_JAVA_OPTIONS GIT_SSH_COMMAND SSH_ASKPASS CARGO_HOME RUSTC \
                 RUSTC_WRAPPER HTTP_PROXY HTTPS_PROXY ALL_PROXY NO_PROXY SSL_CERT_FILE \
                 SSL_CERT_DIR CURL_CA_BUNDLE ANTHROPIC_BASE_URL CLAUDE_CONFIG_DIR AWS_PROFILE",
            ),
            // The ending is allowed, and the name is listed.
            (
                VariableRule::AdminIfShared,
                "AWS_SECRET_ACCESS_KEY ANTHROPIC_API_KEY NODE_AUTH_TOKEN DOCKER_AUTH_TOKEN GO_KEY \
                 GOOGLE_TOKEN MAVEN_PASSWORD GRADLE_KEY DOTNET_TOKEN UV_PUBLISH_TOKEN YARN_TOKEN \
                 BUN_TOKEN BUNDLE_KEY GEM_TOKEN PHP_USER PHPRC_KEY LUA_KEY XDG_USER OPENSSL_KEY \
                 LESS_KEY LESSKEY_USER GIT_PASSWORD SSH_PASSPHRASE CLAUDE_TOKEN PIP_USER",
            ),
            // The rest of the list.
            (
                VariableRule::AdminIfShared,
                "MAKEFLAGS GNUMAKEFLAGS MANPAGER ZDOTDIR PS0 PS1 PS2 PS3 PS4 TAR_OPTIONS \
                 REQUESTS_CA_BUNDLE PROXY HTTPPROXY",
            ),
            // On no list, and not allowed for that alone.
            (
                VariableRule::AdminIfShared,
                "SOME_NEW_TOOL_OPTS A MY_PATH PATHS TRIPLEC ENVIRONMENT DATABASE_URL DB_HOST \
                 PROXY_HOST MY_OPTIONS TOKEN KEY USER MYTOKEN TOKEN_ APP_TOKEN_FILE APP_TOKENS \
                 _TOKEN _KEY _SECRET _PASSWORD _PASSPHRASE _USERNAME _USER",
            ),
            (
                VariableRule::Anyone,
                "A_TOKEN MY_KEY MY_SECRET DB_PASSWORD MY_PASSPHRASE DB_USERNAME DB_USER NPM_TOKEN \
                 GITHUB_TOKEN GITLAB_TOKEN MY_AWS_KEY __TOKEN OLD_PRELOAD_KEY",
            ),
        ] {
            for name in names.split_whitespace() {
                for name in [name.to_owned(), name.to_lowercase()] {
                    assert_eq!(variable_rule(&name), rule, "{name}");
                }
            }
        }
    }
}
