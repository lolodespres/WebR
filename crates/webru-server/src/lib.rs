//! # webru-server
//!
//! Sert un dossier de scripts : `/` exécute `index.wru`, `/contact` exécute `contact.wru`.
//!
//! Les protections sont actives sans configuration : contenu en UTF-8 vérifié, données du
//! visiteur à échapper, requêtes d'un autre site refusées (CSRF), en-têtes de sécurité, durée et
//! taille limitées, HTTPS en TLS 1.3 avec échange de clés post-quantique.

mod app;
mod input;
mod session;
mod tls;

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::time::Duration;

use hyper_util::rt::TokioTimer;

use webru_sqlite::SqliteDatabase;

pub use app::router;
pub use session::{MemoryStore, SessionStore, SqliteStore};
pub use tls::tls_config;

#[derive(Debug, Clone)]
pub struct Config {
    /// Le dossier des scripts.
    pub root: PathBuf,
    /// Fichier SQLite ; par défaut `.webru/data.sqlite` dans `root`.
    pub database: Option<PathBuf>,
    pub address: SocketAddr,
    /// En production, le visiteur ne voit jamais le détail d'une erreur.
    pub production: bool,
    /// Un proxy (nginx, Caddy…) reçoit les visiteurs et transmet leur adresse.
    pub behind_proxy: bool,
    /// Certificat et clé privée (fichiers PEM), pour servir en HTTPS.
    pub tls: Option<(PathBuf, PathBuf)>,
}

/// Démarre le serveur, et ne rend la main qu'en cas d'erreur.
pub fn serve(config: Config) -> Result<(), String> {
    if !config.production && !config.address.ip().is_loopback() {
        return Err(
            "hors de cette machine, le serveur exige `--prod` (sinon les erreurs montreraient ton code)"
                .to_string(),
        );
    }
    // À côté de la base du site, mais dans un fichier à part : le site n'y a pas accès.
    let sessions = config
        .database
        .clone()
        .unwrap_or_else(|| SqliteDatabase::default_path(&config.root))
        .with_file_name("sessions.sqlite");
    // D'abord vérifier le dossier : une faute de frappe ne doit pas en créer un.
    app::site_root(&config)?;
    let router = router(&config, SqliteStore::open(&sessions)?)?;
    let service = router.into_make_service_with_connect_info::<SocketAddr>();
    // Réserver l'adresse avant d'annoncer que le site est en ligne.
    let listener = TcpListener::bind(config.address)
        .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
        .map_err(|err| match err.kind() {
            ErrorKind::AddrInUse => format!(
                "le port {} est déjà utilisé : arrête l'autre programme, ou choisis un autre port (exemple : --address 127.0.0.1:8080)",
                config.address.port()
            ),
            _ => format!("impossible d'écouter sur {} : {err}", config.address),
        })?;
    let runtime = tokio::runtime::Runtime::new().map_err(|err| err.to_string())?;
    let tls_config = match &config.tls {
        Some((cert, key)) => Some(tls_config(cert, key)?),
        None => None,
    };
    let mode = if config.production {
        "prod : erreurs cachées aux visiteurs"
    } else {
        "debug : erreurs détaillées"
    };
    let scheme = if tls_config.is_some() {
        "https"
    } else {
        "http"
    };
    println!(
        "Site en ligne : {scheme}://{} (mode {mode})\nLaisse ce terminal ouvert ; Ctrl+C pour arrêter.",
        config.address
    );
    let result: Result<(), String> = runtime.block_on(async {
        // Un client qui envoie ses en-têtes au compte-gouttes ne garde pas sa connexion.
        let timeout = Duration::from_secs(10);
        match tls_config {
            Some(tls_config) => {
                let tls = axum_server::tls_rustls::RustlsConfig::from_config(tls_config);
                let mut server =
                    axum_server::from_tcp_rustls(listener, tls).map_err(|err| err.to_string())?;
                let mut http = server.http_builder().http1();
                http.timer(TokioTimer::new()).header_read_timeout(timeout);
                server.serve(service).await
            }
            None => {
                let mut server = axum_server::from_tcp(listener).map_err(|err| err.to_string())?;
                let mut http = server.http_builder().http1();
                http.timer(TokioTimer::new()).header_read_timeout(timeout);
                server.serve(service).await
            }
        }
        .map_err(|err| err.to_string())
    });
    result.map_err(|err| format!("serveur arrêté : {err}"))
}
