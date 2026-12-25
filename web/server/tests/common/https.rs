//! An HTTPS server inside the test process, with a certificate of its own
//! authority.

use std::future::Future;
use std::io;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, Response};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, IsCa, KeyPair};
use tokio::net::TcpListener;
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio_rustls::rustls::{self, ServerConfig};
use tokio_rustls::TlsAcceptor;
use url::Url;

/// A certificate for `name`, its key, and the authority it is from.
pub fn certificate(name: &str) -> (rcgen::Certificate, KeyPair, String) {
    certificate_for(&[name])
}

fn certificate_for(names: &[&str]) -> (rcgen::Certificate, KeyPair, String) {
    let names: Vec<String> = names.iter().map(|name| name.to_string()).collect();
    let mut ca = CertificateParams::new(Vec::new()).unwrap();
    ca.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    let ca = CertifiedIssuer::self_signed(ca, KeyPair::generate().unwrap()).unwrap();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(names).unwrap();
    let certificate = certificate.signed_by(&key, &ca).unwrap();
    (certificate, key, ca.pem())
}

pub struct Https {
    listener: TcpListener,
    tls: TlsAcceptor,
    pub url: Url,
    /// The CA of its certificate.
    pub ca: String,
}

impl Https {
    pub async fn listen() -> Https {
        Https::listen_as(&["127.0.0.1"]).await
    }

    /// With a certificate for these names.
    pub async fn listen_as(names: &[&str]) -> Https {
        let (certificate, key, ca) = certificate_for(names);
        let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls = ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![certificate.der().clone()], key)
            .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        Https {
            listener,
            tls: TlsAcceptor::from(Arc::new(tls)),
            url: Url::parse(&format!("https://{address}")).unwrap(),
            ca,
        }
    }

    /// Answers until the test ends. Connections are dropped at once while
    /// `is_away` says so, and by an error of `answer`.
    pub fn serve<F>(
        self,
        is_away: impl Fn() -> bool + Send + 'static,
        answer: impl Fn(Request<Incoming>) -> F + Clone + Send + Sync + 'static,
    ) where
        F: Future<Output = io::Result<Response<Body>>> + Send + 'static,
    {
        tokio::spawn(async move {
            while let Ok((connection, _)) = self.listener.accept().await {
                if is_away() {
                    continue;
                }
                let (tls, answer) = (self.tls.clone(), answer.clone());
                tokio::spawn(async move {
                    let Ok(connection) = tls.accept(connection).await else {
                        return;
                    };
                    let service = hyper::service::service_fn(answer);
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(connection), service)
                        .await;
                });
            }
        });
    }
}
