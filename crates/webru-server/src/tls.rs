//! HTTPS : TLS 1.3 seulement, avec un échange de clés **post-quantique hybride**.
//!
//! Le risque visé : quelqu'un enregistre le trafic aujourd'hui et le déchiffre dans des années
//! avec un ordinateur quantique. `X25519MLKEM768` combine un échange classique (X25519) et un
//! échange post-quantique (ML-KEM, norme FIPS 203) : il faudrait casser les deux.
//!
//! La *signature* du certificat reste classique, faute d'autorités publiques en délivrant
//! d'autres. Elle ne protège que l'instant de la connexion : l'enregistrer ne sert à rien.

use std::path::Path;
use std::sync::Arc;

use rustls::ServerConfig;
use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};

pub fn tls_config(cert: &Path, key: &Path) -> Result<Arc<ServerConfig>, String> {
    let read_error = |path: &Path, err: rustls::pki_types::pem::Error| {
        format!("{} : fichier PEM illisible ({err:?})", path.display())
    };
    let certs: Vec<CertificateDer> = CertificateDer::pem_file_iter(cert)
        .and_then(Iterator::collect)
        .map_err(|err| read_error(cert, err))?;
    let key = PrivateKeyDer::from_pem_file(key).map_err(|err| read_error(key, err))?;

    let mut provider = aws_lc_rs::default_provider();
    // Par ordre de préférence. Les deux derniers : navigateurs sans post-quantique.
    provider.kx_groups = vec![
        kx_group::X25519MLKEM768,
        kx_group::X25519,
        kx_group::SECP256R1,
    ];
    let mut config = ServerConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .and_then(|builder| builder.with_no_client_auth().with_single_cert(certs, key))
        .map_err(|err| format!("certificat refusé : {err}"))?;
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(Arc::new(config))
}
