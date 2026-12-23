//! Which certificates the service can have.

use std::io;
use std::sync::Arc;

use rustls::pki_types::CertificateDer;
use rustls::{ClientConfig, RootCertStore};

/// The one the service uses. Unlike `ring` it has post-quantum key exchange.
fn provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::aws_lc_rs::default_provider()
}

/// Trusts what the system trusts, and `ca`. The system's certificates are read
/// each time, so that a change to them needs no restart.
pub fn client(ca: &[CertificateDer<'static>]) -> io::Result<Arc<ClientConfig>> {
    let roots = roots(ca);
    if roots.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "the system has no certificates to check the service's with",
        ));
    }
    let config = ClientConfig::builder_with_provider(Arc::new(provider()))
        .with_safe_default_protocol_versions()
        .map_err(io::Error::other)?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(Arc::new(config))
}

fn roots(ca: &[CertificateDer<'static>]) -> RootCertStore {
    let mut roots = RootCertStore::empty();
    // Those that cannot be read are left out. If the one that matters is among
    // them, the error is that the service's certificate has an unknown issuer.
    roots.add_parsable_certificates(rustls_native_certs::load_native_certs().certs);
    roots.add_parsable_certificates(ca.iter().cloned());
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_quantum_key_exchange_is_offered_first() {
        let first = provider().kx_groups[0].name();
        assert_eq!(first, rustls::NamedGroup::X25519MLKEM768);
    }

    #[test]
    fn a_private_ca_is_added_to_the_systems() {
        let systems = roots(&[]).len();
        assert!(systems > 0, "this machine has no certificates");
        let key = rcgen::KeyPair::generate().unwrap();
        let ca = rcgen::CertificateParams::new([]).unwrap();
        let ca = ca.self_signed(&key).unwrap().der().clone();
        assert_eq!(roots(&[ca]).len(), systems + 1);
    }
}
