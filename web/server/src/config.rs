//! Service configuration, read from `TCW_*` variables.

use std::cell::RefCell;
use std::ffi::OsString;
use std::fmt;
use std::net::SocketAddr;
use std::ops::RangeInclusive;
use std::path::PathBuf;

use base64::{engine::general_purpose::STANDARD, Engine};
use chrono::TimeDelta;
use ipnet::IpNet;
use url::Url;
use zeroize::Zeroizing;

use crate::aws::EcsPath;
use crate::backends::is_private;
use crate::hosts::PortsDomain;
use crate::push::hosts;

/// Where the makers of the editor have it.
const EDITOR_URL: &str = "https://github.com/coder/code-server/releases/download";
const REDACTED: &str = "<redacted>";
/// How long a session lasts unless `TCW_SESSION_MAX_HOURS` says otherwise.
const SESSION_HOURS: u32 = 24;
/// The same for `TCW_TOKEN_SIGN_IN_DAYS`.
const TOKEN_SIGN_IN_DAYS: u32 = 30;
/// How long the secret of a container can be. The containers refuse a shorter one too.
const SECRET: RangeInclusive<usize> = 16..=500;

pub struct Config {
    pub public_url: Url,
    pub listen: SocketAddr,
    pub database_url: String,
    pub oidc: OidcConfig,
    pub master_key: Zeroizing<[u8; 32]>,
    /// A session this old has expired, however much it is used.
    pub session_max_age: TimeDelta,
    /// An API token works only while whoever made it has signed in within this time.
    pub token_sign_in_age: TimeDelta,
    pub trusted_proxies: Vec<IpNet>,
    /// Where people get the browser extension. The page leads there.
    pub extension_chromium_url: Option<Url>,
    pub extension_firefox_url: Option<Url>,
    /// Hosts that notifications may be sent to beside those of the browsers' makers.
    pub push_hosts: Vec<String>,
    /// The name below which ports of systems have theirs. `None`: they have none.
    pub ports_domain: Option<PortsDomain>,
    /// Where systems get the editor from: below it is all as at GitHub.
    pub editor_url: Url,
    /// Where the speech container is. `None`: nobody can dictate.
    pub dictation_url: Option<Url>,
    /// What it asks for, if it is not only within reach of this service.
    pub dictation_token: Option<Zeroizing<String>>,
    /// The same of the container that reads aloud. `None`: devices and voice services do.
    pub speech_url: Option<Url>,
    pub speech_token: Option<Zeroizing<String>>,
    /// The certificates by which both are known, as PEM. `None`: those that everybody trusts.
    pub voice_ca: Option<String>,
    /// Where this service finds its role at AWS, on ECS. `None`: it is not there, or has none.
    pub ecs_path: Option<EcsPath>,
    /// Where the helper that wakes the computers of backends listens. `None`: nobody can.
    pub wake_socket: Option<PathBuf>,
    /// Whether copies from the desktop app can bring the files of the project too. They can,
    /// unless it is switched off. See "Whether a service offers it" in
    /// `docs/superpowers/specs/2026-12-29-web-move-format-2.md`.
    pub copies_files: bool,
}

pub struct OidcConfig {
    /// Kept exactly as configured: it must match the provider's `iss` to the
    /// byte, and `Url` would add a slash to a bare host.
    pub issuer: String,
    pub client_id: String,
    pub client_secret: String,
    pub groups_claim: String,
    pub allowed_group: Option<String>,
    pub admin_group: Option<String>,
    pub admin_subject: Option<String>,
    pub allow_all_users: bool,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The database URL carries a password, so none of it is printed.
        f.debug_struct("Config")
            .field("public_url", &self.public_url.as_str())
            .field("listen", &self.listen)
            .field("database_url", &REDACTED)
            .field("oidc", &self.oidc)
            .field("master_key", &REDACTED)
            .field("session_max_age", &self.session_max_age)
            .field("token_sign_in_age", &self.token_sign_in_age)
            .field("trusted_proxies", &self.trusted_proxies)
            .field(
                "extension_chromium_url",
                &self.extension_chromium_url.as_ref().map(Url::as_str),
            )
            .field(
                "extension_firefox_url",
                &self.extension_firefox_url.as_ref().map(Url::as_str),
            )
            .field("push_hosts", &self.push_hosts)
            .field("ports_domain", &self.ports_domain)
            .field("editor_url", &self.editor_url.as_str())
            .field(
                "dictation_url",
                &self.dictation_url.as_ref().map(Url::as_str),
            )
            .field(
                "dictation_token",
                &self.dictation_token.as_ref().map(|_| REDACTED),
            )
            .field("speech_url", &self.speech_url.as_ref().map(Url::as_str))
            .field(
                "speech_token",
                &self.speech_token.as_ref().map(|_| REDACTED),
            )
            .field("voice_ca", &self.voice_ca.is_some())
            .field("ecs_path", &self.ecs_path)
            .field("wake_socket", &self.wake_socket)
            .finish()
    }
}

impl fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcConfig")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("client_secret", &REDACTED)
            .field("groups_claim", &self.groups_claim)
            .field("allowed_group", &self.allowed_group)
            .field("admin_group", &self.admin_group)
            .field("admin_subject", &self.admin_subject)
            .field("allow_all_users", &self.allow_all_users)
            .finish()
    }
}

impl Config {
    /// As [`Config::from_vars`], for a lookup such as `std::env::var_os`. A
    /// value that is not UTF-8 is refused, not treated as unset: an access
    /// setting must not silently vanish.
    pub fn from_os_vars(get: impl Fn(&str) -> Option<OsString>) -> Result<Config, String> {
        let not_utf8 = RefCell::new(None);
        let result = Config::from_vars(|name| {
            get(name)?
                .into_string()
                .map_err(|_| {
                    not_utf8.borrow_mut().get_or_insert_with(|| name.to_owned());
                })
                .ok()
        });
        // A successful load has looked up every variable, so none is missed.
        match not_utf8.into_inner() {
            Some(name) => Err(format!("{name} is not valid UTF-8")),
            None => result,
        }
    }

    /// Builds the configuration from `get`, which looks up one variable.
    ///
    /// Any variable may instead be named by `<NAME>_FILE`, the path of a file
    /// holding its value. An empty value counts as unset. Errors name the
    /// variable and never quote a secret.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let vars = Vars(get);

        let (_, public_url) = vars.secure_url("TCW_PUBLIC_URL")?;
        // Only the origin is ever used, so the rest would be dropped unnoticed.
        // Not quoted: it may hold a password.
        if public_url.path() != "/"
            || public_url.query().is_some()
            || public_url.fragment().is_some()
            || !public_url.username().is_empty()
            || public_url.password().is_some()
        {
            return Err(
                "TCW_PUBLIC_URL must be only a scheme, a host and perhaps a port, such as \
                 https://triple-c.example.com"
                    .into(),
            );
        }

        let listen = vars.listen()?;

        let master_key = master_key(&Zeroizing::new(vars.required("TCW_MASTER_KEY")?))?;

        let allow_all_users = vars.is_on("TCW_ALLOW_ALL_USERS")?;

        // Not quoted, as below.
        let session_hours = match vars.optional("TCW_SESSION_MAX_HOURS")? {
            None => SESSION_HOURS,
            Some(hours) => hours
                .parse()
                .ok()
                .filter(|hours| (1..=168).contains(hours))
                .ok_or("TCW_SESSION_MAX_HOURS must be a whole number of hours from 1 to 168")?,
        };

        let token_days = match vars.optional("TCW_TOKEN_SIGN_IN_DAYS")? {
            None => TOKEN_SIGN_IN_DAYS,
            Some(days) => days
                .parse()
                .ok()
                .filter(|days| (1..=365).contains(days))
                .ok_or("TCW_TOKEN_SIGN_IN_DAYS must be a whole number of days from 1 to 365")?,
        };

        let session_max_age = TimeDelta::hours(session_hours.into());
        let token_sign_in_age = TimeDelta::days(token_days.into());
        // Else an old session could make a token that never works.
        if token_sign_in_age < session_max_age {
            return Err(
                "TCW_TOKEN_SIGN_IN_DAYS must not be shorter than TCW_SESSION_MAX_HOURS".into(),
            );
        }

        let trusted_proxies = vars
            .optional("TCW_TRUSTED_PROXIES")?
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                // Not quoted: it may be a secret put in the wrong variable.
                s.parse()
                    .ok()
                    .and_then(canonical)
                    .ok_or("TCW_TRUSTED_PROXIES must be a list of CIDRs")
            })
            .collect::<Result<_, _>>()?;

        let ports_domain = vars
            .optional("TCW_PORTS_DOMAIN")?
            .map(|given| PortsDomain::parse(&given, &public_url))
            .transpose()?;

        let ecs_path = "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI";
        let ecs_path = vars
            .optional(ecs_path)?
            .map(|path| EcsPath::parse(&path).ok_or(format!("{ecs_path} is not a path")))
            .transpose()?;

        let admin_group = vars.optional("TCW_ADMIN_GROUP")?;
        let admin_subject = vars.optional("TCW_ADMIN_SUBJECT")?;
        if admin_group.is_none() && admin_subject.is_none() {
            return Err("set TCW_ADMIN_GROUP or TCW_ADMIN_SUBJECT, or nobody is an admin".into());
        }

        Ok(Config {
            public_url,
            listen,
            database_url: vars.required("TCW_DATABASE_URL")?,
            oidc: OidcConfig {
                // The client secret is sent to the issuer.
                issuer: vars.secure_url("TCW_OIDC_ISSUER")?.0,
                client_id: vars.required("TCW_OIDC_CLIENT_ID")?,
                client_secret: vars.required("TCW_OIDC_CLIENT_SECRET")?,
                groups_claim: vars
                    .optional("TCW_OIDC_GROUPS_CLAIM")?
                    .unwrap_or_else(|| "groups".into()),
                allowed_group: vars.optional("TCW_ALLOWED_GROUP")?,
                admin_group,
                admin_subject,
                allow_all_users,
            },
            master_key,
            session_max_age,
            token_sign_in_age,
            trusted_proxies,
            extension_chromium_url: vars.link("TCW_EXTENSION_CHROMIUM_URL")?,
            extension_firefox_url: vars.link("TCW_EXTENSION_FIREFOX_URL")?,
            push_hosts: push_hosts(vars.optional("TCW_PUSH_HOSTS")?)?,
            ports_domain,
            editor_url: vars.editor_url()?,
            dictation_url: vars.container("TCW_DICTATION_URL", "http://stt:9876")?,
            dictation_token: vars.shared_secret("TCW_DICTATION_TOKEN")?,
            speech_url: vars.container("TCW_SPEECH_URL", "http://tts:9877")?,
            speech_token: vars.shared_secret("TCW_SPEECH_TOKEN")?,
            voice_ca: vars.certificates("TCW_VOICE_CA")?,
            ecs_path,
            wake_socket: vars.wake_socket()?,
            copies_files: vars.is_on_or("TCW_COPY_FILES", true)?,
        })
    }
}

/// `TCW_LISTEN` alone, for the health check, which needs nothing else.
pub fn listen_address(get: impl Fn(&str) -> Option<String>) -> Result<SocketAddr, String> {
    Vars(get).listen()
}

/// The variable lookup, with `<NAME>_FILE` support.
struct Vars<F>(F);

impl<F: Fn(&str) -> Option<String>> Vars<F> {
    fn optional(&self, name: &str) -> Result<Option<String>, String> {
        let get = |name: &str| (self.0)(name).filter(|v| !v.is_empty());
        let file_name = format!("{name}_FILE");
        match (get(name), get(&file_name)) {
            (Some(_), Some(_)) => Err(format!("set only one of {name} and {file_name}")),
            (value, None) => Ok(value),
            (None, Some(path)) => {
                // The path is not reported: it may be the secret itself, put
                // in the wrong variable.
                let contents = std::fs::read_to_string(path)
                    .map_err(|e| format!("{file_name}: cannot read the file: {e}"))?;
                let value = Zeroizing::new(contents);
                let value = value.trim();
                Ok((!value.is_empty()).then(|| value.to_string()))
            }
        }
    }

    /// What is off if nothing is said.
    fn is_on(&self, name: &str) -> Result<bool, String> {
        self.is_on_or(name, false)
    }

    fn is_on_or(&self, name: &str, unset: bool) -> Result<bool, String> {
        match self.optional(name)?.as_deref() {
            None => Ok(unset),
            Some("false") => Ok(false),
            Some("true") => Ok(true),
            Some(_) => Err(format!("{name} must be true or false")),
        }
    }

    fn listen(&self) -> Result<SocketAddr, String> {
        self.optional("TCW_LISTEN")?
            .unwrap_or_else(|| "0.0.0.0:8080".into())
            .parse()
            .map_err(|_| "TCW_LISTEN must be an IP address and port".into())
    }

    fn required(&self, name: &str) -> Result<String, String> {
        self.optional(name)?
            .ok_or_else(|| format!("{name} is required"))
    }

    /// A required URL that secrets may travel to: HTTPS, or HTTP on this
    /// machine. Returns the value as given, and parsed.
    fn secure_url(&self, name: &str) -> Result<(String, Url), String> {
        let value = self.required(name)?;
        let url = Url::parse(&value).map_err(|e| format!("{name} is not a valid URL: {e}"))?;
        let local_http =
            url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1"));
        if url.scheme() != "https" && !local_http {
            return Err(format!(
                "{name} must use https (http is allowed only on localhost and 127.0.0.1)"
            ));
        }
        Ok((value, url))
    }

    /// Where a container is. What people say or what is read to them travels there: only an
    /// address of a private network may be without TLS.
    fn container(&self, name: &str, such_as: &str) -> Result<Option<Url>, String> {
        let Some(value) = self.optional(name)? else {
            return Ok(None);
        };
        // Not quoted: it may be a secret put in the wrong variable.
        Url::parse(&value)
            .ok()
            .filter(|url| url.scheme() == "https" || (url.scheme() == "http" && is_private(url)))
            .filter(|url| url.username().is_empty() && url.password().is_none())
            .filter(|url| url.path() == "/" && url.query().is_none() && url.fragment().is_none())
            .map(Some)
            .ok_or(format!(
                "{name} must be only https://, a host and perhaps a port, or the same with \
                 http:// in a private network, such as {such_as}"
            ))
    }

    /// As PEM, of an authority of one's own.
    fn certificates(&self, name: &str) -> Result<Option<String>, String> {
        let Some(value) = self.optional(name)? else {
            return Ok(None);
        };
        // Not quoted: it may be the key instead.
        let known = reqwest::Certificate::from_pem_bundle(value.as_bytes());
        match known.is_ok_and(|known| !known.is_empty()) {
            true => Ok(Some(value)),
            false => Err(format!("{name} must have a certificate as PEM")),
        }
    }

    /// What a container knows this service by.
    fn shared_secret(&self, name: &str) -> Result<Option<Zeroizing<String>>, String> {
        let Some(value) = self.optional(name)?.map(Zeroizing::new) else {
            return Ok(None);
        };
        let is_good = SECRET.contains(&value.len()) && value.bytes().all(|b| b.is_ascii_graphic());
        is_good.then_some(Some(value)).ok_or(format!(
            "{name} must have {} to {} letters, digits or signs, and no blanks",
            SECRET.start(),
            SECRET.end()
        ))
    }

    fn wake_socket(&self) -> Result<Option<PathBuf>, String> {
        let given = self.optional("TCW_WAKE_SOCKET")?.map(PathBuf::from);
        match given {
            Some(path) if !path.is_absolute() => {
                Err("TCW_WAKE_SOCKET must be a whole path, which begins with /".into())
            }
            given => Ok(given),
        }
    }

    /// Everybody on a system can read it there, so it has no secret in it.
    fn editor_url(&self) -> Result<Url, String> {
        let given = self.link("TCW_EDITOR_URL")?;
        let given = given.map_or_else(|| Url::parse(EDITOR_URL).map_err(|e| e.to_string()), Ok)?;
        match given.query().is_none() && given.fragment().is_none() {
            true => Ok(given),
            false => Err("TCW_EDITOR_URL must have nothing behind its path".into()),
        }
    }

    /// An address that the page leads people to.
    fn link(&self, name: &str) -> Result<Option<Url>, String> {
        let Some(value) = self.optional(name)? else {
            return Ok(None);
        };
        // Not quoted: it may be a secret put in the wrong variable.
        Url::parse(&value)
            .ok()
            .filter(|url| url.scheme() == "https")
            .filter(|url| url.username().is_empty() && url.password().is_none())
            .map(Some)
            .ok_or(format!(
                "{name} must be an address that begins with https://, without a user name or \
                 password in it"
            ))
    }
}

/// An IPv4-mapped network as the IPv4 network it stands for, since addresses
/// are compared in that form. `None` if it is wider than the mapped addresses,
/// as when an IPv4 prefix length is put on one: it would match none of them.
fn canonical(net: IpNet) -> Option<IpNet> {
    let IpNet::V6(v6) = net else {
        return Some(net);
    };
    match v6.addr().to_ipv4_mapped() {
        Some(v4) => IpNet::new(v4.into(), v6.prefix_len().checked_sub(96)?).ok(),
        None => Some(net),
    }
}

fn push_hosts(given: Option<String>) -> Result<Vec<String>, String> {
    let given = given.unwrap_or_default();
    let names = given.split(',').map(str::trim).filter(|s| !s.is_empty());
    let mut hosts: Vec<String> = Vec::new();
    for name in names {
        // Not quoted: it may be a secret put in the wrong variable.
        let host = hosts::added(name);
        let host = host.ok_or("TCW_PUSH_HOSTS must be a list of names such as push.example.org")?;
        if !hosts.contains(&host) {
            hosts.push(host);
        }
    }
    if hosts.len() > hosts::MOST_ADDED {
        let most = hosts::MOST_ADDED;
        return Err(format!("TCW_PUSH_HOSTS can have {most} hosts at most"));
    }
    Ok(hosts)
}

/// Decodes the base64 master key. The decoder's own error is dropped because
/// it quotes bytes of the key.
fn master_key(encoded: &str) -> Result<Zeroizing<[u8; 32]>, String> {
    let bytes = Zeroizing::new(
        STANDARD
            .decode(encoded)
            .map_err(|_| "TCW_MASTER_KEY must be base64 of exactly 32 bytes")?,
    );
    let mut key = Zeroizing::new([0u8; 32]);
    if bytes.len() != key.len() {
        return Err("TCW_MASTER_KEY must be base64 of exactly 32 bytes".into());
    }
    key.copy_from_slice(&bytes);
    Ok(key)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::io::Write;

    use super::*;

    const CLIENT_SECRET: &str = "s3cret-client-value";
    const DB_PASSWORD: &str = "s3cret-db-password";

    fn vars() -> HashMap<String, String> {
        let database_url = format!("postgres://tcw:{DB_PASSWORD}@db/tcw");
        let master_key = STANDARD.encode([7u8; 32]);
        [
            ("TCW_PUBLIC_URL", "https://tcw.example.com"),
            ("TCW_DATABASE_URL", database_url.as_str()),
            ("TCW_OIDC_ISSUER", "https://id.example.com"),
            ("TCW_OIDC_CLIENT_ID", "triple-c"),
            ("TCW_OIDC_CLIENT_SECRET", CLIENT_SECRET),
            ("TCW_MASTER_KEY", master_key.as_str()),
            ("TCW_ADMIN_GROUP", "admins"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    fn load(vars: &HashMap<String, String>) -> Result<Config, String> {
        Config::from_vars(|name| vars.get(name).cloned())
    }

    fn with(name: &str, value: &str) -> HashMap<String, String> {
        let mut v = vars();
        v.insert(name.into(), value.into());
        v
    }

    fn error(vars: &HashMap<String, String>) -> String {
        load(vars).expect_err("configuration should be refused")
    }

    #[test]
    fn the_editor_comes_from_its_makers_or_from_a_mirror() {
        let url = |vars: &HashMap<String, String>| load(vars).map(|c| c.editor_url.to_string());
        let makers = "https://github.com/coder/code-server/releases/download";
        assert_eq!(url(&vars()).as_deref(), Ok(makers));
        let mirror = "https://mirror.example.com/editor";
        assert_eq!(url(&with("TCW_EDITOR_URL", mirror)).as_deref(), Ok(mirror));
        for bad in [
            "http://mirror.example.com",
            "https://me:s3cret@mirror.example.com",
            "https://mirror.example.com/?token=s3cret",
            "https://mirror.example.com/#s3cret",
        ] {
            let error = error(&with("TCW_EDITOR_URL", bad));
            assert!(error.contains("TCW_EDITOR_URL"), "{error}");
            assert!(!error.contains("s3cret"), "{error}");
        }
    }

    #[test]
    fn computers_are_woken_only_where_somebody_has_set_that_up() {
        assert_eq!(load(&vars()).unwrap().wake_socket, None);
        let given = load(&with("TCW_WAKE_SOCKET", "/run/wake.sock")).unwrap();
        assert_eq!(given.wake_socket, Some("/run/wake.sock".into()));
        let error = error(&with("TCW_WAKE_SOCKET", "wake.sock"));
        assert!(error.contains("TCW_WAKE_SOCKET"), "{error}");
    }

    #[test]
    fn defaults_apply_when_optional_variables_are_unset() {
        let c = load(&vars()).unwrap();
        assert_eq!(c.listen, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(c.oidc.groups_claim, "groups");
        assert_eq!(c.oidc.allowed_group, None);
        assert_eq!(c.oidc.admin_group.as_deref(), Some("admins"));
        assert_eq!(c.oidc.admin_subject, None);
        assert!(!c.oidc.allow_all_users);
        assert!(c.trusted_proxies.is_empty());
        assert_eq!(c.session_max_age, TimeDelta::hours(24));
        assert_eq!(*c.master_key, [7u8; 32]);
        assert_eq!(c.extension_chromium_url, None);
        assert_eq!(c.extension_firefox_url, None);
    }

    #[test]
    fn containers_may_be_unencrypted_only_in_a_private_network() {
        let of_dictation: fn(Config) -> Option<Url> = |config| config.dictation_url;
        let of_speech: fn(Config) -> Option<Url> = |config| config.speech_url;
        for (name, of) in [
            ("TCW_DICTATION_URL", of_dictation),
            ("TCW_SPEECH_URL", of_speech),
        ] {
            check_container(name, of);
        }
    }

    fn check_container(name: &str, of: fn(Config) -> Option<Url>) {
        assert_eq!(of(load(&vars()).unwrap()), None);
        for good in [
            "http://stt:9876/",
            "http://10.0.0.7:9876/",
            "http://[fd00::7]/",
            "https://stt.example.com/",
        ] {
            for given in [good, good.strip_suffix('/').unwrap()] {
                let url = of(load(&with(name, given)).unwrap());
                assert_eq!(url.unwrap().as_str(), good);
            }
        }
        for wrong in [
            "http://stt.example.com:9876",
            "http://192.0.2.7:9876",
            "http://s3cret@stt:9876",
            "http://:s3cret@stt:9876",
            "http://stt:9876/transcribe",
            "http://stt:9876/?s3cret",
            "http://stt:9876/#s3cret",
            "ftp://stt",
            "s3cret",
        ] {
            let e = error(&with(name, wrong));
            assert!(e.starts_with(name), "{wrong}: {e}");
            assert!(!e.contains("s3cret") && !e.contains("192.0.2.7"), "{e}");
        }
    }

    #[test]
    fn the_secret_of_a_container_is_long_enough_and_never_shown() {
        for name in ["TCW_DICTATION_TOKEN", "TCW_SPEECH_TOKEN"] {
            let of = |config: Config| match name {
                "TCW_SPEECH_TOKEN" => config.speech_token,
                _ => config.dictation_token,
            };
            assert!(of(load(&vars()).unwrap()).is_none());
            let good = "s3cret-s3cret-s3";
            let config = load(&with(name, good)).unwrap();
            assert!(!format!("{config:?}").contains("s3cret"));
            assert_eq!(of(config).unwrap().as_str(), good);
            for wrong in [
                "s3cret-s3cret-s",
                "s3cret s3cret s3cret",
                "s3cret-s3cret-\u{e9}s3",
            ] {
                let e = error(&with(name, wrong));
                assert!(e.starts_with(name) && !e.contains("s3cret"), "{e}");
            }
        }
    }

    #[test]
    fn a_certificate_is_one_and_never_quoted() {
        let name = "TCW_VOICE_CA";
        assert_eq!(load(&vars()).unwrap().voice_ca, None);
        for wrong in [
            "secret",
            "-----BEGIN RSA KEY-----\nc2VjcmV0\n-----END RSA KEY-----",
        ] {
            let e = error(&with(name, wrong));
            assert!(
                e.starts_with(name) && !e.contains("c2Vj") && !e.contains("secret"),
                "{e}"
            );
        }
    }

    #[test]
    fn hosts_for_notifications_are_names_and_few() {
        assert!(load(&vars()).unwrap().push_hosts.is_empty());
        let c = load(&with(
            "TCW_PUSH_HOSTS",
            " push.example.org, Two.example.org,,push.example.org",
        ));
        assert_eq!(
            c.unwrap().push_hosts,
            ["push.example.org", "two.example.org"]
        );
        let many = (0..5)
            .map(|n| format!("p{n}.example.org"))
            .collect::<Vec<_>>()
            .join(",");
        for wrong in [
            "s3cret",
            "192.0.2.1",
            "https://push.example.org",
            "*.example.org",
            &many,
        ] {
            let e = error(&with("TCW_PUSH_HOSTS", wrong));
            assert!(e.starts_with("TCW_PUSH_HOSTS") && !e.contains(wrong), "{e}");
        }
    }

    #[test]
    fn the_links_to_the_extension_are_https_only() {
        let link = "https://store.example/detail/abc?hl=en";
        let names = ["TCW_EXTENSION_CHROMIUM_URL", "TCW_EXTENSION_FIREFOX_URL"];
        for name in names {
            let c = load(&with(name, link)).unwrap();
            let links = [c.extension_chromium_url, c.extension_firefox_url];
            let given = links.map(|url| url.map(String::from));
            let expected = names.map(|other| (other == name).then(|| link.to_owned()));
            assert_eq!(given, expected);
            for wrong in [
                "http://store.example/x",
                // Allowed for the service itself, but others are to open this.
                "http://localhost/x",
                "store.example/x",
                "javascript:alert(1)",
                "https://",
                "https://ann@store.example/x",
                "https://:s3cret@store.example/x",
            ] {
                let e = error(&with(name, wrong));
                assert!(
                    e.starts_with(name) && e.contains("https://"),
                    "{wrong}: {e}"
                );
                // It may be a secret put in the wrong variable.
                assert!(!e.contains("store.example"), "{e}");
            }
        }
    }

    #[test]
    fn optional_variables_are_parsed() {
        let mut v = vars();
        for (name, value) in [
            ("TCW_LISTEN", "127.0.0.1:9000"),
            ("TCW_OIDC_GROUPS_CLAIM", "roles"),
            ("TCW_ALLOWED_GROUP", "staff"),
            ("TCW_ADMIN_SUBJECT", "abc"),
            ("TCW_ALLOW_ALL_USERS", "true"),
            ("TCW_TRUSTED_PROXIES", "10.0.0.0/8, fd00::/8"),
        ] {
            v.insert(name.into(), value.into());
        }
        let c = load(&v).unwrap();
        assert_eq!(c.listen, "127.0.0.1:9000".parse().unwrap());
        assert_eq!(c.oidc.groups_claim, "roles");
        assert_eq!(c.oidc.allowed_group.as_deref(), Some("staff"));
        assert_eq!(c.oidc.admin_subject.as_deref(), Some("abc"));
        assert!(c.oidc.allow_all_users);
        assert_eq!(
            c.trusted_proxies,
            ["10.0.0.0/8", "fd00::/8"].map(|n| n.parse::<IpNet>().unwrap())
        );
    }

    /// ECS sets it by itself, so its name is not ours.
    #[test]
    fn the_path_of_a_role_on_ecs_is_only_a_path() {
        let name = "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI";
        assert!(load(&vars()).unwrap().ecs_path.is_none());
        let config = load(&with(name, "/v2/credentials/fake-1234")).unwrap();
        assert!(config.ecs_path.is_some());
        assert!(!format!("{config:?}").contains("fake-1234"));
        let error = error(&with(name, "//192.0.2.1/x"));
        assert!(error.contains(name) && !error.contains("192"), "{error}");
    }

    #[test]
    fn malformed_values_are_refused_by_name() {
        for (name, value) in [
            ("TCW_PUBLIC_URL", "not a url"),
            ("TCW_OIDC_ISSUER", "not a url"),
            ("TCW_LISTEN", "8080"),
            ("TCW_ALLOW_ALL_USERS", "yes"),
            ("TCW_COPY_FILES", "yes"),
            ("TCW_TRUSTED_PROXIES", "10.0.0.1"),
            ("TCW_MASTER_KEY", "!!!"),
            ("TCW_SESSION_MAX_HOURS", "0"),
            ("TCW_SESSION_MAX_HOURS", "169"),
            ("TCW_SESSION_MAX_HOURS", "-1"),
            ("TCW_SESSION_MAX_HOURS", "1.5"),
            ("TCW_SESSION_MAX_HOURS", "7d"),
        ] {
            let e = error(&with(name, value));
            assert!(e.contains(name), "{name}: {e}");
        }
    }

    #[test]
    fn copies_bring_files_unless_that_is_switched_off() {
        assert!(load(&vars()).unwrap().copies_files);
        // As Compose passes on what is not in `.env`.
        assert!(load(&with("TCW_COPY_FILES", "")).unwrap().copies_files);
        assert!(!load(&with("TCW_COPY_FILES", "false")).unwrap().copies_files);
        assert!(load(&with("TCW_COPY_FILES", "true")).unwrap().copies_files);
    }

    #[test]
    fn sessions_last_1_to_168_hours() {
        for hours in [1, 168] {
            let c = load(&with("TCW_SESSION_MAX_HOURS", &hours.to_string())).unwrap();
            assert_eq!(c.session_max_age, TimeDelta::hours(hours));
        }
        // It may be a secret put in the wrong variable.
        let e = error(&with("TCW_SESSION_MAX_HOURS", CLIENT_SECRET));
        assert!(!e.contains(CLIENT_SECRET), "{e}");
    }

    #[test]
    fn tokens_last_1_to_365_days_without_a_sign_in() {
        assert_eq!(
            load(&vars()).unwrap().token_sign_in_age,
            TimeDelta::days(30)
        );
        for days in [1, 365] {
            let c = load(&with("TCW_TOKEN_SIGN_IN_DAYS", &days.to_string())).unwrap();
            assert_eq!(c.token_sign_in_age, TimeDelta::days(days));
        }
        for wrong in ["0", "366", "-1", "1.5", "30d", CLIENT_SECRET] {
            let e = error(&with("TCW_TOKEN_SIGN_IN_DAYS", wrong));
            assert!(e.contains("TCW_TOKEN_SIGN_IN_DAYS must be"), "{e}");
            assert!(!e.contains(CLIENT_SECRET), "{e}");
        }
        // Else a session could make tokens that never work.
        for (hours, days, is_good) in [(48, 2, true), (49, 2, false), (168, 6, false)] {
            let mut vars = with("TCW_SESSION_MAX_HOURS", &hours.to_string());
            vars.insert("TCW_TOKEN_SIGN_IN_DAYS".into(), days.to_string());
            match is_good {
                true => drop(load(&vars).unwrap()),
                false => assert!(error(&vars).contains("TCW_SESSION_MAX_HOURS"), "{hours}"),
            }
        }
    }

    #[test]
    fn missing_required_variables_are_named() {
        for name in [
            "TCW_PUBLIC_URL",
            "TCW_DATABASE_URL",
            "TCW_OIDC_ISSUER",
            "TCW_OIDC_CLIENT_ID",
            "TCW_OIDC_CLIENT_SECRET",
            "TCW_MASTER_KEY",
        ] {
            let mut v = vars();
            v.remove(name);
            assert!(error(&v).contains(name), "{name}");
            // An empty value (`NAME=` in a compose file) is the same as unset.
            assert!(error(&with(name, "")).contains(name), "{name} empty");
        }
    }

    #[test]
    fn rejects_http_public_url() {
        for url in [
            "http://example.com",
            "http://localhost.example.com",
            "ftp://localhost",
        ] {
            assert!(
                error(&with("TCW_PUBLIC_URL", url)).contains("https"),
                "{url}"
            );
        }
        for url in ["http://localhost:8080", "http://127.0.0.1:8080"] {
            assert!(load(&with("TCW_PUBLIC_URL", url)).is_ok(), "{url}");
        }
    }

    #[test]
    fn the_public_url_is_only_an_origin() {
        for url in [
            "https://tcw.example.com/triple-c",
            "https://tcw.example.com/?a=1",
            "https://tcw.example.com?",
            "https://tcw.example.com/#top",
            "https://s3cret-user@tcw.example.com",
            "https://:s3cret-password@tcw.example.com",
        ] {
            let e = error(&with("TCW_PUBLIC_URL", url));
            assert!(e.contains("TCW_PUBLIC_URL"), "{url}: {e}");
            assert!(e.contains("such as https://"), "{url}: {e}");
            assert!(!e.contains("s3cret"), "{e}");
        }
        for url in [
            "https://tcw.example.com/",
            "https://tcw.example.com:8443",
            "https://[2001:db8::1]/",
        ] {
            assert!(load(&with("TCW_PUBLIC_URL", url)).is_ok(), "{url}");
        }
    }

    #[test]
    fn ipv4_mapped_proxies_are_ipv4_proxies() {
        // Addresses are compared as IPv4, so an entry kept as it is would
        // never match.
        for (given, meant) in [
            ("::ffff:10.0.0.0/104", "10.0.0.0/8"),
            ("::ffff:192.0.2.10/128", "192.0.2.10/32"),
            ("::ffff:0:0/96", "0.0.0.0/0"),
            ("fd00::/8", "fd00::/8"),
            ("::/0", "::/0"),
        ] {
            let c = load(&with("TCW_TRUSTED_PROXIES", given)).unwrap();
            assert_eq!(c.trusted_proxies, [meant.parse::<IpNet>().unwrap()]);
        }
        // An IPv4 length on an IPv6 address: a mistake that would not match
        // either.
        let e = error(&with("TCW_TRUSTED_PROXIES", "::ffff:10.0.0.0/8"));
        assert!(e.contains("TCW_TRUSTED_PROXIES"), "{e}");
    }

    #[test]
    fn master_key_must_be_32_bytes() {
        for len in [31, 33] {
            let key = STANDARD.encode(vec![9u8; len]);
            let e = error(&with("TCW_MASTER_KEY", &key));
            assert!(e.contains("32 bytes"), "{e}");
            assert!(!e.contains(&key), "{e}");
        }
    }

    #[test]
    fn file_variant_is_read_and_trimmed() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        writeln!(file, "from-a-file").unwrap();
        let mut v = vars();
        v.remove("TCW_OIDC_CLIENT_SECRET");
        v.insert(
            "TCW_OIDC_CLIENT_SECRET_FILE".into(),
            file.path().to_str().unwrap().into(),
        );
        assert_eq!(load(&v).unwrap().oidc.client_secret, "from-a-file");
    }

    #[test]
    fn unreadable_file_is_an_error() {
        let mut v = vars();
        v.remove("TCW_OIDC_CLIENT_SECRET");
        v.insert(
            "TCW_OIDC_CLIENT_SECRET_FILE".into(),
            "/nonexistent/tcw".into(),
        );
        let e = error(&v);
        assert!(e.contains("TCW_OIDC_CLIENT_SECRET_FILE"), "{e}");
    }

    #[test]
    fn both_plain_and_file_is_an_error() {
        // An optional variable too: the conflict must not be silently ignored.
        for name in ["TCW_OIDC_CLIENT_SECRET", "TCW_ADMIN_GROUP"] {
            let e = error(&with(&format!("{name}_FILE"), "/nonexistent/tcw"));
            assert!(e.contains(&format!("{name} ")), "{e}");
            assert!(e.contains(&format!("{name}_FILE")), "{e}");
        }
    }

    #[test]
    fn requires_an_admin() {
        let mut v = vars();
        v.remove("TCW_ADMIN_GROUP");
        let e = error(&v);
        assert!(e.contains("TCW_ADMIN_GROUP"), "{e}");
        assert!(e.contains("TCW_ADMIN_SUBJECT"), "{e}");
        v.insert("TCW_ADMIN_SUBJECT".into(), "abc".into());
        assert!(load(&v).is_ok());
    }

    #[test]
    fn debug_hides_secrets() {
        let config = load(&vars()).unwrap();
        let out = format!("{config:?} {:?}", config.oidc);
        assert!(!out.contains(CLIENT_SECRET), "{out}");
        assert!(!out.contains(DB_PASSWORD), "{out}");
        assert!(!out.contains("7, 7, 7"), "{out}");
        assert!(out.contains("triple-c"), "{out}");
    }

    #[test]
    fn a_bad_trusted_proxy_is_not_quoted() {
        // It may be a secret put in the wrong variable.
        let e = error(&with(
            "TCW_TRUSTED_PROXIES",
            &format!("10.0.0.0/8,{CLIENT_SECRET}"),
        ));
        assert!(e.contains("TCW_TRUSTED_PROXIES"), "{e}");
        assert!(!e.contains(CLIENT_SECRET), "{e}");
    }

    #[test]
    fn the_listen_address_can_be_read_alone() {
        let listen = |vars: &[(&str, &str)]| {
            listen_address(|name| {
                let found = vars.iter().find(|(key, _)| *key == name)?;
                Some(found.1.into())
            })
        };
        assert_eq!(listen(&[]).unwrap(), "0.0.0.0:8080".parse().unwrap());
        assert_eq!(
            listen(&[("TCW_LISTEN", "[::]:9000")]).unwrap(),
            "[::]:9000".parse().unwrap()
        );
        let e = listen(&[("TCW_LISTEN", "8080")]).unwrap_err();
        assert!(e.contains("TCW_LISTEN"), "{e}");
    }

    #[test]
    fn file_errors_do_not_quote_the_value() {
        // An operator may put the secret itself where its path belongs.
        for name in [
            "TCW_MASTER_KEY",
            "TCW_OIDC_CLIENT_SECRET",
            "TCW_DATABASE_URL",
        ] {
            let mut v = vars();
            v.remove(name);
            v.insert(format!("{name}_FILE"), CLIENT_SECRET.into());
            let e = error(&v);
            assert!(e.contains(&format!("{name}_FILE")), "{e}");
            assert!(!e.contains(CLIENT_SECRET), "{e}");
        }
    }

    #[test]
    fn oidc_issuer_must_be_https_or_local() {
        for url in ["http://id.example.com", "ftp://localhost"] {
            let e = error(&with("TCW_OIDC_ISSUER", url));
            assert!(e.contains("TCW_OIDC_ISSUER"), "{e}");
            assert!(e.contains("https"), "{e}");
        }
        for url in ["http://localhost:9000/o/x/", "http://127.0.0.1:9000"] {
            assert!(load(&with("TCW_OIDC_ISSUER", url)).is_ok(), "{url}");
        }
    }

    #[test]
    fn oidc_issuer_is_kept_exactly_as_given() {
        for url in [
            "https://auth.example.com/application/o/triple-c/",
            "https://login.microsoftonline.com/tenant-id/v2.0",
            "https://accounts.example.com",
        ] {
            let config = load(&with("TCW_OIDC_ISSUER", url)).unwrap();
            assert_eq!(config.oidc.issuer.as_str(), url);
        }
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_values_are_refused_by_name() {
        use std::os::unix::ffi::OsStringExt;

        let load = |bad: &str| {
            let v = vars();
            Config::from_os_vars(|name| {
                if name == bad {
                    Some(OsString::from_vec(b"hidden\xff".to_vec()))
                } else {
                    v.get(name).map(OsString::from)
                }
            })
        };
        assert!(load("").is_ok());
        // Optional and required variables alike.
        for name in ["TCW_ALLOWED_GROUP", "TCW_ADMIN_SUBJECT", "TCW_DATABASE_URL"] {
            let e = load(name).expect_err("a non-UTF-8 value should be refused");
            assert!(e.contains(name), "{e}");
            assert!(e.contains("UTF-8"), "{e}");
            assert!(!e.contains("hidden"), "{e}");
        }
    }
}
