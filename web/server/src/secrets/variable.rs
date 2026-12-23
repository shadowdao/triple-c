//! Which environment variables a secret may set. Some make programs run code
//! or send their traffic elsewhere, and so would hand every system that gets
//! them to whoever set them.

/// Who may set a variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableRule {
    Anyone,
    /// For others only an admin; for themselves anyone.
    AdminIfShared,
    /// The service sets it, or needs it left alone.
    Nobody,
}

const NOBODY: [&str; 2] = ["PATH", "HOME"];
const NOBODY_PREFIXES: [&str; 3] = ["LD_", "TRIPLEC_", "TRIPLE_C_"];

const ADMIN: [&str; 16] = [
    "BASH_ENV",
    "ENV",
    "PROMPT_COMMAND",
    "SHELLOPTS",
    "BASHOPTS",
    "IFS",
    "SHELL",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "BROWSER",
    "RUBYOPT",
    "RUBYLIB",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "JDK_JAVA_OPTIONS",
];
const ADMIN_PREFIXES: [&str; 14] = [
    "NODE_",
    "NPM_CONFIG_",
    "PYTHON",
    "PIP_",
    "PERL5",
    "GIT_",
    "SSH_",
    "CARGO_",
    "RUSTC",
    "SSL_CERT_",
    "CURL_",
    "ANTHROPIC_",
    "CLAUDE_",
    "AWS_",
];
const ADMIN_SUFFIX: &str = "_PROXY";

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
        VariableRule::Nobody
    } else if ADMIN.contains(&name) || has_prefix(&ADMIN_PREFIXES) || name.ends_with(ADMIN_SUFFIX) {
        VariableRule::AdminIfShared
    } else {
        VariableRule::Anyone
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_in_both_cases() {
        for (rule, names) in [
            (
                VariableRule::Nobody,
                "PATH HOME LD_PRELOAD LD_LIBRARY_PATH LD_ TRIPLEC_A TRIPLE_C_A",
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
            (
                VariableRule::Anyone,
                "A MY_PATH PATHS HOMEPAGE OLD_PRELOAD TRIPLEC ENVIRONMENT MY_ENV NODE NPM_TOKEN \
                 GITHUB_TOKEN GITLAB PROXY PROXY_HOST MY_AWS_KEY DATABASE_URL",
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
