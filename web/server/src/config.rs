//! Service configuration, read from `TCW_*` variables.

use std::fmt;
use std::net::SocketAddr;

use base64::{engine::general_purpose::STANDARD, Engine};
use ipnet::IpNet;
use url::Url;
use zeroize::Zeroizing;

const REDACTED: &str = "<redacted>";

pub struct Config {
    pub public_url: Url,
    pub listen: SocketAddr,
    pub database_url: String,
    pub oidc: OidcConfig,
    pub master_key: Zeroizing<[u8; 32]>,
    pub trusted_proxies: Vec<IpNet>,
}

pub struct OidcConfig {
    pub issuer: Url,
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
            .field("trusted_proxies", &self.trusted_proxies)
            .finish()
    }
}

impl fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcConfig")
            .field("issuer", &self.issuer.as_str())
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
    /// Builds the configuration from `get`, which looks up one variable.
    ///
    /// Any variable may instead be named by `<NAME>_FILE`, the path of a file
    /// holding its value. An empty value counts as unset. Errors name the
    /// variable and never quote a secret.
    pub fn from_vars(get: impl Fn(&str) -> Option<String>) -> Result<Config, String> {
        let vars = Vars(get);

        let public_url = vars.url("TCW_PUBLIC_URL")?;
        let local_http = public_url.scheme() == "http"
            && matches!(public_url.host_str(), Some("localhost" | "127.0.0.1"));
        if public_url.scheme() != "https" && !local_http {
            return Err("TCW_PUBLIC_URL must use https (http is allowed only on \
                        localhost and 127.0.0.1)"
                .into());
        }

        let listen = vars
            .optional("TCW_LISTEN")?
            .unwrap_or_else(|| "0.0.0.0:8080".into())
            .parse()
            .map_err(|_| "TCW_LISTEN must be an IP address and port")?;

        let master_key = master_key(&Zeroizing::new(vars.required("TCW_MASTER_KEY")?))?;

        let allow_all_users = match vars.optional("TCW_ALLOW_ALL_USERS")?.as_deref() {
            None | Some("false") => false,
            Some("true") => true,
            Some(_) => return Err("TCW_ALLOW_ALL_USERS must be true or false".into()),
        };

        let trusted_proxies = vars
            .optional("TCW_TRUSTED_PROXIES")?
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                s.parse()
                    .map_err(|_| format!("TCW_TRUSTED_PROXIES: {s:?} is not a CIDR"))
            })
            .collect::<Result<_, String>>()?;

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
                issuer: vars.url("TCW_OIDC_ISSUER")?,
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
            trusted_proxies,
        })
    }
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
                let contents = std::fs::read_to_string(&path)
                    .map_err(|e| format!("{file_name}: cannot read {path}: {e}"))?;
                let value = Zeroizing::new(contents);
                let value = value.trim();
                Ok((!value.is_empty()).then(|| value.to_string()))
            }
        }
    }

    fn required(&self, name: &str) -> Result<String, String> {
        self.optional(name)?
            .ok_or_else(|| format!("{name} is required"))
    }

    fn url(&self, name: &str) -> Result<Url, String> {
        Url::parse(&self.required(name)?).map_err(|e| format!("{name} is not a valid URL: {e}"))
    }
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
    fn defaults_apply_when_optional_variables_are_unset() {
        let c = load(&vars()).unwrap();
        assert_eq!(c.listen, "0.0.0.0:8080".parse().unwrap());
        assert_eq!(c.oidc.groups_claim, "groups");
        assert_eq!(c.oidc.allowed_group, None);
        assert_eq!(c.oidc.admin_group.as_deref(), Some("admins"));
        assert_eq!(c.oidc.admin_subject, None);
        assert!(!c.oidc.allow_all_users);
        assert!(c.trusted_proxies.is_empty());
        assert_eq!(*c.master_key, [7u8; 32]);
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

    #[test]
    fn malformed_values_are_refused_by_name() {
        for (name, value) in [
            ("TCW_PUBLIC_URL", "not a url"),
            ("TCW_OIDC_ISSUER", "not a url"),
            ("TCW_LISTEN", "8080"),
            ("TCW_ALLOW_ALL_USERS", "yes"),
            ("TCW_TRUSTED_PROXIES", "10.0.0.1"),
            ("TCW_MASTER_KEY", "!!!"),
        ] {
            let e = error(&with(name, value));
            assert!(e.contains(name), "{name}: {e}");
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
}
