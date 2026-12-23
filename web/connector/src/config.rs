//! What whoever set the system up says about it: `config.json`.

use std::fs;
use std::net::SocketAddr;
use std::path::Path;

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::CertificateDer;
use rustls::RootCertStore;
use serde::Deserialize;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use url::{Host, Url};

/// A configuration that can work. It has no `Debug`, because a URL can have a
/// secret in it.
#[derive(Clone)]
pub struct Config {
    pub(crate) url: Url,
    /// Certificates to trust besides the system's.
    pub(crate) ca: Vec<CertificateDer<'static>>,
    pub(crate) agent: SocketAddr,
}

#[derive(Deserialize)]
struct File {
    url: String,
    ca: Option<String>,
    agent: String,
}

impl Config {
    /// Reads the file. The error says what is wrong, and does not quote it.
    pub fn load(path: &Path) -> Result<Config, String> {
        fs::read_to_string(path)
            .map_err(|error| error.to_string())
            .and_then(|text| Config::parse(&text))
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config, String> {
        // The parser's own message can quote a value.
        let file: File = serde_json::from_str(text).map_err(|error| {
            let (line, column) = (error.line(), error.column());
            format!("not the JSON it should be, at line {line} column {column}")
        })?;
        Ok(Config {
            url: service(&file.url)?,
            ca: file
                .ca
                .as_deref()
                .map(certificates)
                .transpose()?
                .unwrap_or_default(),
            agent: agent(&file.agent)?,
        })
    }

    /// Host and port of the service, for the log.
    pub(crate) fn host(&self) -> String {
        let host = self.url.host_str().unwrap_or_default();
        format!("{host}:{}", self.port())
    }

    pub(crate) fn port(&self) -> u16 {
        self.url.port_or_known_default().unwrap_or(443)
    }
}

/// The credential goes to this URL, so it must be one with TLS.
fn service(url: &str) -> Result<Url, String> {
    let url = Url::parse(url).map_err(|error| format!("url: {error}"))?;
    let is_local = url.host() == Some(Host::Ipv4(std::net::Ipv4Addr::LOCALHOST));
    match url.scheme() {
        "wss" => {}
        "ws" if cfg!(feature = "insecure-test") && is_local => {}
        _ => return Err("url: it must begin with wss://".into()),
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err("url: it must have no user name or password".into());
    }
    if url.fragment().is_some() || url.port() == Some(0) {
        return Err("url: it is not the address of a service".into());
    }
    url.as_str()
        .into_client_request()
        .map_err(|_| "url: it is not the address of a service")?;
    Ok(url)
}

fn certificates(pem: &str) -> Result<Vec<CertificateDer<'static>>, String> {
    let certificates = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "ca: it is not PEM")?;
    if certificates.is_empty() {
        return Err("ca: there is no certificate in it".into());
    }
    let mut roots = RootCertStore::empty();
    for certificate in &certificates {
        roots
            .add(certificate.clone())
            .map_err(|_| "ca: a certificate in it cannot be read")?;
    }
    Ok(certificates)
}

/// The agent gives whoever knows its token the whole system, over plain HTTP.
fn agent(address: &str) -> Result<SocketAddr, String> {
    let address: SocketAddr = address
        .parse()
        .map_err(|_| "agent: it is not an IP address and a port")?;
    if !address.ip().is_loopback() || address.port() == 0 {
        return Err("agent: it must be a port of a loopback address".into());
    }
    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(url: &str, agent: &str) -> Result<Config, String> {
        Config::parse(&format!(r#"{{"url": "{url}", "agent": "{agent}"}}"#))
    }

    const AGENT: &str = "127.0.0.1:47900";

    #[test]
    fn a_service_with_tls_is_accepted() {
        for (url, host) in [
            ("wss://tcw.example.com/connect", "tcw.example.com:443"),
            ("wss://192.0.2.1:8443/connect", "192.0.2.1:8443"),
            ("wss://[2001:db8::1]/connect", "[2001:db8::1]:443"),
        ] {
            assert_eq!(
                with(url, AGENT).unwrap_or_else(|e| panic!("{e}")).host(),
                host
            );
        }
    }

    #[test]
    fn a_service_without_tls_is_refused() {
        let mut urls = vec![
            "http://tcw.example.com/connect",
            "https://tcw.example.com/connect",
            "ws://tcw.example.com/connect",
            "ws://localhost/connect",
            "ws://127.0.0.2/connect",
            "ws://127.0.0.1.example.com/connect",
            "ws://[::1]/connect",
        ];
        if cfg!(feature = "insecure-test") {
            assert!(with("ws://127.0.0.1:8080/connect", AGENT).is_ok());
        } else {
            urls.push("ws://127.0.0.1:8080/connect");
        }
        for url in urls {
            assert!(with(url, AGENT).is_err(), "{url}");
        }
    }

    #[test]
    fn an_agent_elsewhere_is_refused() {
        for agent in ["127.0.0.1:47900", "127.1.2.3:1", "[::1]:47900"] {
            assert!(with("wss://a.example/", agent).is_ok(), "{agent}");
        }
        for agent in [
            "0.0.0.0:47900",
            "192.0.2.1:47900",
            "[::]:47900",
            "localhost:47900",
            "127.0.0.1",
            "127.0.0.1:0",
            "",
        ] {
            assert!(with("wss://a.example/", agent).is_err(), "{agent}");
        }
    }

    #[test]
    fn errors_quote_nothing() {
        let secret = "s3cret-value";
        for text in [
            format!(r#"{{"url": "wss://user:{secret}@a.example/", "agent": "{AGENT}"}}"#),
            format!(r#"{{"url": "wss://{secret}@a.example/", "agent": "{AGENT}"}}"#),
            format!(r#"{{"url": "http://a.example/{secret}", "agent": "{AGENT}"}}"#),
            format!(r#"{{"url": "wss://a.example/#{secret}", "agent": "{AGENT}"}}"#),
            format!(r#"{{"url": "wss://a.example/", "agent": "{secret}"}}"#),
            format!(r#"{{"url": "wss://a.example/", "agent": "{AGENT}", "ca": "{secret}"}}"#),
            format!(r#"{{"url": {{"{secret}": 1}}, "agent": "{AGENT}"}}"#),
            format!(r#"["{secret}"]"#),
            format!(r#""{secret}""#),
        ] {
            let error = Config::parse(&text).err().expect(&text);
            assert!(!error.contains(secret), "{error}");
        }
    }

    #[test]
    fn a_certificate_that_is_none_is_refused() {
        let pem = "-----BEGIN CERTIFICATE-----\\nAAAA\\n-----END CERTIFICATE-----";
        for ca in ["", pem] {
            let text =
                format!(r#"{{"url": "wss://a.example/", "agent": "{AGENT}", "ca": "{ca}"}}"#);
            assert!(Config::parse(&text).is_err(), "{ca}");
        }
    }
}
