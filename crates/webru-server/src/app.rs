//! Le traitement d'une requête, de l'adresse demandée à la réponse.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderName};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::Response;
use tokio::sync::Semaphore;
use webru_parser::{Program, Span, decode_source, format_error};
use webru_runtime::{Request as ScriptRequest, SessionData};
use webru_sqlite::SqliteDatabase;

use crate::Config;
use crate::input::{Resource, parse_form, parse_path, resolve};
use crate::session::{SessionLocks, SessionStore, is_valid_id, new_id};

const MAX_BODY: usize = 1024 * 1024;
const BODY_TIMEOUT: Duration = Duration::from_secs(15);
const SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_SCRIPTS: usize = 128;

const HTML: &str = "text/html; charset=utf-8";

/// Ajoutés à chaque réponse. La `Content-Security-Policy` n'accepte que les scripts et styles
/// servis en fichiers par le site : du JavaScript injecté dans une page ne s'exécute pas.
const SECURITY_HEADERS: [(HeaderName, &str); 5] = [
    (
        header::CONTENT_SECURITY_POLICY,
        "default-src 'self'; object-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'self'",
    ),
    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
    (header::X_FRAME_OPTIONS, "SAMEORIGIN"),
    (header::REFERRER_POLICY, "strict-origin-when-cross-origin"),
    // Les pages sont dynamiques et souvent personnelles.
    (header::CACHE_CONTROL, "no-store"),
];

struct App {
    root: PathBuf,
    database: PathBuf,
    production: bool,
    /// Cookies réservés au HTTPS.
    secure: bool,
    https: bool,
    store: Box<dyn SessionStore>,
    locks: SessionLocks,
    scripts: Arc<Semaphore>,
}

/// Construit l'application, avec le stockage de sessions choisi.
pub fn router(config: &Config, store: impl SessionStore) -> Result<Router, String> {
    let root = config
        .root
        .canonicalize()
        .ok()
        .filter(|root| root.is_dir())
        .ok_or_else(|| {
            let here = std::env::current_dir().unwrap_or_default();
            format!(
                "le dossier {} est introuvable depuis {}",
                config.root.display(),
                here.display()
            )
        })?;
    let app = App {
        database: config
            .database
            .clone()
            .unwrap_or_else(|| SqliteDatabase::default_path(&root)),
        root,
        production: config.production,
        secure: config.production || config.tls.is_some(),
        https: config.tls.is_some(),
        store: Box::new(store),
        locks: SessionLocks::default(),
        scripts: Arc::new(Semaphore::new(MAX_SCRIPTS)),
    };
    Ok(Router::new().fallback(entry).with_state(Arc::new(app)))
}

async fn entry(State(app): State<Arc<App>>, request: Request) -> Response {
    let https = app.https;
    let mut response = respond(app, request).await.unwrap_or_else(|err| err);
    let headers = response.headers_mut();
    for (name, value) in SECURITY_HEADERS {
        headers.insert(name, HeaderValue::from_static(value));
    }
    if https {
        headers.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    response
}

fn page(status: StatusCode, content_type: &'static str, body: impl Into<Body>) -> Response {
    let mut response = Response::new(body.into());
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

fn refusal(status: StatusCode, message: &'static str) -> Response {
    page(status, "text/plain; charset=utf-8", message)
}

/// `Err` contient aussi une réponse : cela permet d'utiliser `?` pour refuser une requête.
async fn respond(app: Arc<App>, request: Request) -> Result<Response, Response> {
    let bad_encoding = || {
        refusal(
            StatusCode::BAD_REQUEST,
            "Requête mal encodée : UTF-8 attendu.",
        )
    };
    let (parts, body) = request.into_parts();

    if !matches!(parts.method, Method::GET | Method::HEAD | Method::POST) {
        return Err(refusal(StatusCode::METHOD_NOT_ALLOWED, "Méthode refusée."));
    }
    if parts.method == Method::POST && is_cross_site(&parts.headers) {
        return Err(refusal(
            StatusCode::FORBIDDEN,
            "Formulaire envoyé depuis un autre site : refusé.",
        ));
    }
    let path = parse_path(parts.uri.path()).ok_or_else(bad_encoding)?;
    let get =
        parse_form(parts.uri.query().unwrap_or_default().as_bytes()).ok_or_else(bad_encoding)?;

    let mut post = Vec::new();
    if parts.method == Method::POST {
        let body = tokio::time::timeout(BODY_TIMEOUT, to_bytes(body, MAX_BODY))
            .await
            .map_err(|_| refusal(StatusCode::REQUEST_TIMEOUT, "Envoi trop lent."))?
            .map_err(|_| refusal(StatusCode::PAYLOAD_TOO_LARGE, "Envoi trop volumineux."))?;
        if !body.is_empty() {
            let is_form = text_header(&parts.headers, header::CONTENT_TYPE)
                .to_ascii_lowercase()
                .starts_with("application/x-www-form-urlencoded");
            if !is_form {
                return Err(refusal(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "Seuls les formulaires simples sont acceptés.",
                ));
            }
            post = parse_form(&body).ok_or_else(bad_encoding)?;
        }
    }

    let script_request = ScriptRequest {
        method: parts.method.to_string(),
        path,
        get,
        post,
        session: SessionData::new(),
        html: true,
        time_limit: Some(SCRIPT_TIMEOUT),
    };
    let cookie = session_cookie(&parts.headers, cookie_name(app.secure));

    let crashed = |_| refusal(StatusCode::INTERNAL_SERVER_ERROR, "Erreur interne.");
    let permit = app.scripts.clone().acquire_owned().await;
    // Lire un fichier ou exécuter un script bloque : jamais sur les threads qui gèrent le réseau.
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        app.serve(script_request, cookie)
    })
    .await
    .map_err(crashed)
}

/// Protection CSRF : le navigateur indique lui-même d'où part la requête.
fn is_cross_site(headers: &HeaderMap) -> bool {
    match text_header(headers, HeaderName::from_static("sec-fetch-site")) {
        "" => {}
        site => return !matches!(site, "same-origin" | "none"),
    }
    // Vieux navigateur : comparer l'origine à l'hôte demandé. Ni l'un ni l'autre : pas un
    // navigateur (curl…), donc pas de cookie détourné possible.
    let origin = text_header(headers, header::ORIGIN);
    let origin_host = origin.split_once("://").map_or(origin, |(_, host)| host);
    !origin.is_empty() && origin_host != text_header(headers, header::HOST)
}

fn text_header(headers: &HeaderMap, name: HeaderName) -> &str {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
}

/// Le préfixe `__Host-` empêche un sous-domaine de poser ce cookie à notre place.
fn cookie_name(secure: bool) -> &'static str {
    if secure {
        "__Host-webru_session"
    } else {
        "webru_session"
    }
}

fn session_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find(|(key, value)| *key == name && is_valid_id(value))
        .map(|(_, value)| value.to_string())
}

impl App {
    fn serve(&self, request: ScriptRequest, cookie: Option<String>) -> Response {
        match resolve(&self.root, &request.path) {
            None => refusal(StatusCode::NOT_FOUND, "Page introuvable."),
            Some(Resource::Static(file, content_type)) => match fs::read(&file) {
                Ok(content) => page(StatusCode::OK, content_type, content),
                Err(err) => self.failure(&format!("{} : {err}", file.display())),
            },
            Some(Resource::Script(file)) => self
                .locks
                .with(cookie.as_deref(), || {
                    self.run_script(&file, request, cookie.as_deref())
                })
                .unwrap_or_else(|details| self.failure(&details)),
        }
    }

    /// `Err` : le détail de l'erreur, pour le développeur.
    fn run_script(
        &self,
        file: &Path,
        mut request: ScriptRequest,
        cookie: Option<&str>,
    ) -> Result<Response, String> {
        let name = file
            .strip_prefix(&self.root)
            .unwrap_or(file)
            .display()
            .to_string();
        let (source, program) = load(file, &name)?;

        // Un identifiant inconnu n'est jamais adopté : un attaquant ne peut pas imposer le sien.
        let mut id = None;
        if let Some(cookie) = cookie
            && let Some(session) = self.store.load(cookie)?
        {
            request.session = session;
            id = Some(cookie.to_string());
        }

        let mut database = SqliteDatabase::new(&self.database, Some(SCRIPT_TIMEOUT));
        let mut output = Vec::new();
        // En cas d'erreur, ni page à moitié écrite ni session à moitié modifiée.
        let result = webru_runtime::handle(&program, &request, &mut database, &mut output)
            .map_err(|err| {
                let mut details = describe(&name, &source, err.span, &err.message);
                let mut cause = err.cause;
                while let Some(err) = cause {
                    details.push_str("cause : ");
                    details.push_str(&describe(&name, &source, err.span, &err.message));
                    cause = err.cause;
                }
                details
            })?;

        let status =
            StatusCode::from_u16(result.status).map_err(|err| format!("code HTTP : {err}"))?;
        let mut response = page(status, HTML, output);
        if let Some(location) = result.location {
            let location =
                HeaderValue::from_str(&location).map_err(|err| format!("redirection : {err}"))?;
            response.headers_mut().insert(header::LOCATION, location);
        }
        if let Some(cookie) = self.save_session(id, result.session, result.regenerate_session)? {
            let cookie = HeaderValue::from_str(&cookie).map_err(|err| format!("cookie : {err}"))?;
            response.headers_mut().insert(header::SET_COOKIE, cookie);
        }
        Ok(response)
    }

    /// Conserve la session. Renvoie le cookie à envoyer, s'il doit changer.
    fn save_session(
        &self,
        id: Option<String>,
        session: SessionData,
        regenerate: bool,
    ) -> Result<Option<String>, String> {
        let attributes = if self.secure {
            "Path=/; HttpOnly; SameSite=Lax; Secure"
        } else {
            "Path=/; HttpOnly; SameSite=Lax"
        };
        let name = cookie_name(self.secure);
        if session.is_empty() {
            let Some(id) = id else {
                return Ok(None); // pas de session : pas de cookie
            };
            self.store.delete(&id)?;
            return Ok(Some(format!("{name}=; Max-Age=0; {attributes}")));
        }
        match id {
            Some(id) if !regenerate => {
                self.store.save(&id, session)?;
                Ok(None)
            }
            old => {
                let id = new_id()?;
                self.store.save(&id, session)?;
                if let Some(old) = old {
                    self.store.delete(&old)?;
                }
                Ok(Some(format!("{name}={id}; {attributes}")))
            }
        }
    }

    /// Le détail va dans les logs ; la page ne le montre qu'en développement.
    fn failure(&self, details: &str) -> Response {
        eprintln!("{details}");
        let body = if self.production {
            "<!DOCTYPE html><meta charset=\"utf-8\"><title>Erreur</title><p>Une erreur est survenue.</p>".to_string()
        } else {
            let details = details
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            format!(
                "<!DOCTYPE html><meta charset=\"utf-8\"><title>Erreur</title><pre>{details}</pre>"
            )
        };
        page(StatusCode::INTERNAL_SERVER_ERROR, HTML, body)
    }
}

fn load(file: &Path, name: &str) -> Result<(String, Program), String> {
    let bytes = fs::read(file).map_err(|err| format!("{name} : {err}"))?;
    let source = decode_source(&bytes).map_err(|err| describe(name, "", err.span, &err.message))?;
    let program = webru_parser::parse(&source)
        .map_err(|err| describe(name, &source, err.span, &err.message))?;
    Ok((source, program))
}

/// Un message peut citer une donnée du visiteur : sans ce nettoyage, un retour à la ligne lui
/// permettrait d'écrire de fausses lignes dans les logs.
fn describe(name: &str, source: &str, span: Span, message: &str) -> String {
    let message: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    format_error(name, source, span, &message)
}
