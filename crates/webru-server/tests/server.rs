use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
use axum::extract::ConnectInfo;
use axum::http::{Request, Response};
use tower::ServiceExt;
use webru_server::{Config, MemoryStore, SessionStore, SqliteStore, router, serve};

/// Un site temporaire, propre à chaque test.
fn site(name: &str, files: &[(&str, &[u8])]) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    for (file, content) in files {
        fs::write(root.join(file), content).unwrap();
    }
    root
}

fn app(root: &Path, production: bool) -> axum::Router {
    let config = Config {
        root: root.to_path_buf(),
        database: None,
        behind_proxy: false,
        address: "127.0.0.1:0".parse().unwrap(),
        production,
        tls: None,
    };
    router(&config, MemoryStore::default()).unwrap()
}

async fn send(app: &axum::Router, request: Request<Body>) -> (Response<()>, String) {
    let (parts, body) = app.clone().oneshot(request).await.unwrap().into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap();
    let body = String::from_utf8(body.to_vec()).unwrap();
    (Response::from_parts(parts, ()), body)
}

fn get(path: &str, cookie: &str) -> Request<Body> {
    let request = Request::get(path).header("cookie", cookie);
    request.body(Body::empty()).unwrap()
}

fn post(body: &str, headers: &[(&str, &str)]) -> Request<Body> {
    let mut request = Request::post("/")
        .header("host", "site.fr")
        .header("content-type", "application/x-www-form-urlencoded");
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    request.body(Body::from(body.to_string())).unwrap()
}

fn cookie(response: &Response<()>) -> String {
    let value = response.headers()["set-cookie"].to_str().unwrap();
    value.split(';').next().unwrap().to_string()
}

const COUNTER: &[u8] = b"$session['n'] = ($session['n'] ?? 0) + 1\necho $session['n']";

#[tokio::test]
async fn sessions() {
    let root = site(
        "sessions",
        &[
            ("index.wru", COUNTER),
            ("login.wru", b"$session['ok'] = true\nsession_regenerate()"),
            ("logout.wru", b"$session = []"),
            ("rate.wru", b"$session['n'] = 99\necho 1 / 0"),
        ],
    );
    let app = app(&root, false);
    let (first, body) = send(&app, get("/", "")).await;
    assert_eq!(body, "1");
    let set_cookie = first.headers()["set-cookie"].to_str().unwrap();
    assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"));
    let id = cookie(&first);

    assert_eq!(send(&app, get("/", &id)).await.1, "2");
    // Une erreur ne modifie pas la session.
    assert_eq!(send(&app, get("/rate", &id)).await.0.status(), 500);
    assert_eq!(send(&app, get("/", &id)).await.1, "3");

    // Nouvel identifiant, même contenu ; l'ancien ne vaut plus rien.
    let new_id = cookie(&send(&app, get("/login", &id)).await.0);
    assert_ne!(new_id, id);
    assert_eq!(send(&app, get("/", &new_id)).await.1, "4");
    assert_eq!(send(&app, get("/", &id)).await.1, "1");

    send(&app, get("/logout", &new_id)).await;
    assert_eq!(send(&app, get("/", &new_id)).await.1, "1");
}

#[tokio::test]
async fn sessions_identifiant_impose_refuse() {
    let root = site("fixation", &[("index.wru", COUNTER)]);
    let imposed = format!("webru_session={}", "a".repeat(64));
    let (response, _) = send(&app(&root, false), get("/", &imposed)).await;
    assert_ne!(cookie(&response), imposed);
}

#[tokio::test(flavor = "multi_thread")]
async fn sessions_requetes_simultanees() {
    let root = site("simultanees", &[("index.wru", COUNTER)]);
    let app = app(&root, false);
    let id = cookie(&send(&app, get("/", "")).await.0);
    let requests: Vec<_> = (0..20)
        .map(|_| tokio::spawn(app.clone().oneshot(get("/", &id))))
        .collect();
    for request in requests {
        request.await.unwrap().unwrap();
    }
    assert_eq!(send(&app, get("/", &id)).await.1, "22");
}

#[tokio::test]
async fn formulaires_et_encodage() {
    let script = "echo htmlspecialchars($post['nom'] ?? '?'), strlen($post['nom'] ?? '')";
    let root = site("formulaires", &[("index.wru", script.as_bytes())]);
    let app = app(&root, false);
    let (response, body) = send(&app, post("nom=%3Cb%3E%C3%A9", &[])).await;
    assert_eq!(body, "&lt;b&gt;é4");
    assert_eq!(
        response.headers()["content-type"],
        "text/html; charset=utf-8"
    );
    // 你好
    let (_, body) = send(&app, post("nom=%E4%BD%A0%E5%A5%BD", &[])).await;
    assert_eq!(body, "你好2");
    assert_eq!(send(&app, post("nom=%E9", &[])).await.0.status(), 400);
    assert_eq!(send(&app, get("/?q=%E9", "")).await.0.status(), 400);
    let json = post("{}", &[]);
    let (mut parts, body) = json.into_parts();
    parts
        .headers
        .insert("content-type", "application/json".parse().unwrap());
    let json = Request::from_parts(parts, body);
    assert_eq!(send(&app, json).await.0.status(), 415);
    let big = "a".repeat(2 * 1024 * 1024);
    assert_eq!(send(&app, post(&big, &[])).await.0.status(), 413);
}

#[tokio::test]
async fn csrf() {
    let root = site("csrf", &[("index.wru", b"echo 'ok'")]);
    let app = app(&root, false);
    for (headers, status) in [
        (&[("sec-fetch-site", "cross-site")][..], 403),
        (&[("sec-fetch-site", "same-site")], 403),
        (&[("sec-fetch-site", "same-origin")], 200),
        (&[("origin", "https://pirate.fr")], 403),
        (&[("origin", "null")], 403),
        (&[("origin", "https://site.fr")], 200),
    ] {
        let (response, _) = send(&app, post("a=b", headers)).await;
        assert_eq!(response.status(), status, "{headers:?}");
    }
}

#[tokio::test]
async fn fichiers() {
    let files: &[(&str, &[u8])] = &[
        ("index.wru", b"echo 'accueil'"),
        ("style.css", b"p { }"),
        (".env", b"secret"),
        ("notes.sql", b"secret"),
        ("关于.wru", b"echo 'ok'"),
    ];
    let root = site("fichiers", files);
    std::os::unix::fs::symlink("/etc/hostname", root.join("lien.txt")).unwrap();
    let app = app(&root, false);
    assert_eq!(send(&app, get("/", "")).await.1, "accueil");
    let (css, _) = send(&app, get("/style.css", "")).await;
    assert_eq!(css.headers()["content-type"], "text/css; charset=utf-8");
    assert_eq!(css.headers()["x-content-type-options"], "nosniff");
    assert_eq!(send(&app, get("/%E5%85%B3%E4%BA%8E", "")).await.1, "ok");
    for path in [
        "/absent",
        "/index.wru",
        "/.env",
        "/notes.sql",
        "/lien.txt",
        "/../fichiers/style.css",
        "/%2e%2e/fichiers/style.css",
        "/..%2ffichiers%2fstyle.css",
        "/..%5cstyle.css",
    ] {
        assert_eq!(send(&app, get(path, "")).await.0.status(), 404, "{path}");
    }
}

#[tokio::test]
async fn erreurs_selon_le_mode() {
    let script = b"$x = $get[$get['cle']]";
    let root = site("erreurs", &[("index.wru", script)]);
    let path = "/?cle=%3Cscript%3E";
    let (response, body) = send(&app(&root, false), get(path, "")).await;
    assert_eq!(response.status(), 500);
    assert!(
        body.contains("index.wru:1") && body.contains("&lt;script&gt;"),
        "{body}"
    );
    let (response, body) = send(&app(&root, true), get(path, "")).await;
    assert_eq!(response.status(), 500);
    assert!(
        !body.contains("index.wru") && !body.contains("script"),
        "{body}"
    );
}

#[test]
fn developpement_reserve_a_cette_machine() {
    let config = Config {
        root: site("local", &[]),
        database: None,
        behind_proxy: false,
        address: "0.0.0.0:0".parse().unwrap(),
        production: false,
        tls: None,
    };
    assert!(serve(config).unwrap_err().contains("--prod"));
}

/// Une vraie connexion HTTPS : l'échange de clés négocié doit être post-quantique.
#[test]
fn https_post_quantique() {
    let root = site("https", &[("index.wru", b"echo 'chiffr\xC3\xA9'")]);
    let certified = rcgen::generate_simple_self_signed(["localhost".to_string()]).unwrap();
    let (cert, key) = (root.join("cert.pem"), root.join("cle.pem"));
    fs::write(&cert, certified.cert.pem()).unwrap();
    fs::write(&key, certified.signing_key.serialize_pem()).unwrap();

    // Un port libre, choisi par le système.
    let address: SocketAddr = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap()
    };
    let config = Config {
        root,
        database: None,
        behind_proxy: false,
        address,
        production: true,
        tls: Some((cert, key)),
    };
    std::thread::spawn(move || serve(config).unwrap());

    let mut roots = rustls::RootCertStore::empty();
    roots.add(certified.cert.der().clone()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let client = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let connection =
        rustls::ClientConnection::new(Arc::new(client), "localhost".try_into().unwrap()).unwrap();
    let socket = (0..100)
        .find_map(|_| {
            std::thread::sleep(Duration::from_millis(50));
            TcpStream::connect(address).ok()
        })
        .expect("le serveur ne démarre pas");
    let mut stream = rustls::StreamOwned::new(connection, socket);
    stream
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = String::new();
    let _ = stream.read_to_string(&mut response);
    assert!(response.ends_with("chiffré"), "{response}");
    assert!(response.contains("strict-transport-security"));

    let group = stream.conn.negotiated_key_exchange_group().unwrap().name();
    assert_eq!(group, rustls::NamedGroup::X25519MLKEM768);
    assert_eq!(
        stream.conn.protocol_version(),
        Some(rustls::ProtocolVersion::TLSv1_3)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn base_de_donnees() {
    let script = "db_migrate(['CREATE TABLE messages (id INTEGER PRIMARY KEY, texte TEXT NOT NULL) STRICT'])
        if $request['method'] == 'POST' {
            db_insert('INSERT INTO messages (texte) VALUES (?)', [$post['texte']])
            if $post['texte'] == 'erreur' { echo 1 / 0 }
        }
        foreach db_query('SELECT texte FROM messages ORDER BY id') as $m { echo htmlspecialchars($m['texte']), '|' }";
    let files: &[(&str, &[u8])] = &[
        ("index.wru", script.as_bytes()),
        (
            "faille.wru",
            b"db_query(\"SELECT * FROM messages WHERE texte = '{$get['q']}'\")",
        ),
        (
            "brut.wru",
            b"echo db_query('SELECT texte FROM messages')[0]['texte']",
        ),
    ];
    let app = app(&site("base", files), false);
    let attack = "texte=x%27%29%3B+DROP+TABLE+messages%3B--";
    assert_eq!(
        send(&app, post(attack, &[])).await.1,
        "x&#039;); DROP TABLE messages;--|"
    );
    // Le script échoue après l'ajout : rien ne reste.
    assert_eq!(send(&app, post("texte=erreur", &[])).await.0.status(), 500);
    assert!(!send(&app, get("/", "")).await.1.contains("erreur"));
    let (_, body) = send(&app, get("/faille?q=a", "")).await;
    assert!(body.contains("données du visiteur"), "{body}");
    let (_, body) = send(&app, get("/brut", "")).await;
    assert!(body.contains("htmlspecialchars"), "{body}");
    // Écritures simultanées : aucune perdue.
    let requests: Vec<_> = (0..20)
        .map(|_| tokio::spawn(app.clone().oneshot(post("texte=ok", &[]))))
        .collect();
    for request in requests {
        assert_eq!(request.await.unwrap().unwrap().status(), 200);
    }
    assert_eq!(send(&app, get("/", "")).await.1.matches("ok|").count(), 20);
    assert_eq!(
        send(&app, get("/.webru/data.sqlite", "")).await.0.status(),
        404
    );
}

#[tokio::test]
async fn fichiers_partages() {
    let files: &[(&str, &[u8])] = &[
        ("index.wru", b"use '_a'\necho a(), b()"),
        ("_a.wru", b"use '_b'\nfn a(): string { return 'a' }"),
        // Les deux fichiers s'utilisent l'un l'autre.
        ("_b.wru", b"use '_a.wru'\nfn b(): string { return 'b' }\n\nfn div(int $n): float { return 1 / $n }\nfn attrape(): string { return to_string(div(0)) } catch $e { return $e['file'] . $e['line'] }"),
        ("erreur.wru", b"use '_a'\n\n\n\necho div(0) or fail 'rate'"),
        ("argument.wru", b"use '_a'\necho div('x')"),
        ("attrape.wru", b"use '_b'\necho attrape()"),
        ("_actif.wru", b"echo 'surprise'"),
        ("actif.wru", b"use '_actif'"),
        ("double.wru", b"use '_a'\nfn a() { }"),
        ("dehors.wru", b"use '../partage/index'"),
        ("absolu.wru", b"use '/etc/passwd'"),
        ("absent.wru", b"echo 1\nuse '_rien'"),
    ];
    let root = site("partages", files);
    site("partage", &[("index.wru", b"")]);
    let app = app(&root, false);
    assert_eq!(send(&app, get("/", "")).await.1, "ab");
    assert_eq!(send(&app, get("/attrape", "")).await.1, "_b.wru4");
    assert_eq!(send(&app, get("/_a", "")).await.0.status(), 404);
    // Chaque erreur désigne le bon fichier.
    for (path, expected) in [
        ("/erreur", &["erreur.wru:5:6", "_b.wru:4:"][..]),
        ("/argument", &["argument.wru:2:6"]),
        ("/actif", &["_actif.wru:1:1", "que des fonctions"]),
        ("/double", &["déjà déclarée"]),
        ("/dehors", &["dehors.wru:1:5", "en dehors"]),
        ("/absolu", &["relatif"]),
        ("/absent", &["absent.wru:2:5", "introuvable"]),
    ] {
        let (response, body) = send(&app, get(path, "")).await;
        assert_eq!(response.status(), 500, "{path}");
        for text in expected {
            assert!(body.contains(text), "{path} : {body}");
        }
    }
}

#[test]
fn sessions_conservees_apres_redemarrage() {
    use webru_runtime::{Data, Key, Text};
    let folder = site("sessions-sqlite", &[]);
    let path = folder.join("sessions.sqlite");
    let id = "a".repeat(64);
    let data = vec![
        (
            Key::Str(Text::trusted("nom")),
            Data::Str(Text::untrusted("小明")),
        ),
        (
            Key::Int(3),
            Data::Option(Some(Box::new(Data::Float(f64::INFINITY)))),
        ),
    ];
    SqliteStore::open(&path)
        .unwrap()
        .save(&id, data.clone())
        .unwrap();

    let store = SqliteStore::open(&path).unwrap();
    let loaded = store.load(&id).unwrap().unwrap();
    assert_eq!(loaded, data);
    // La marque « à échapper » n'est pas perdue (`==` ne la compare pas).
    assert!(matches!(&loaded[0].1, Data::Str(text) if text.is_untrusted()));
    assert_eq!(store.load(&"b".repeat(64)).unwrap(), None);
    store.delete(&id).unwrap();
    assert_eq!(store.load(&id).unwrap(), None);

    // L'identifiant n'apparaît pas dans les fichiers.
    store.save(&id, data).unwrap();
    for file in fs::read_dir(&folder).unwrap() {
        let content = fs::read(file.unwrap().path()).unwrap();
        assert!(!content.windows(64).any(|part| part == id.as_bytes()));
    }
}

#[tokio::test]
async fn adresse_du_visiteur() {
    let root = site(
        "adresse",
        &[("index.wru", b"echo htmlspecialchars($request['ip'])")],
    );
    for (behind_proxy, expected) in [(false, "10.0.0.1"), (true, "2.2.2.2")] {
        let config = Config {
            root: root.clone(),
            database: None,
            behind_proxy,
            address: "127.0.0.1:0".parse().unwrap(),
            production: false,
            tls: None,
        };
        let app = router(&config, MemoryStore::default()).unwrap();
        // Le visiteur a envoyé un faux « 1.1.1.1 », le proxy a ajouté la vraie adresse.
        let mut request = Request::get("/")
            .header("x-forwarded-for", "1.1.1.1, 2.2.2.2")
            .body(Body::empty())
            .unwrap();
        let peer: SocketAddr = "10.0.0.1:5000".parse().unwrap();
        request.extensions_mut().insert(ConnectInfo(peer));
        assert_eq!(send(&app, request).await.1, expected);
    }
}
