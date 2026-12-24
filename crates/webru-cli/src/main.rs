//! La commande `webru`.
//!
//! ```text
//! cargo webru run examples/bases.wru       exécute un script
//! cargo webru check examples/bases.wru     vérifie seulement la syntaxe
//! cargo webru tokens examples/bases.wru    affiche les jetons du lexer
//! cargo webru serve examples/site          sert un dossier sur http://127.0.0.1:8000
//! ```

use std::env;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::process::ExitCode;

use webru_parser::{Program, decode_source, format_error};
use webru_server::Config;
use webru_sqlite::SqliteDatabase;

const USAGE: &str = "usage :
  webru run <fichier.wru>       exécute un script
  webru check <fichier.wru>     vérifie la syntaxe
  webru tokens <fichier.wru>    affiche les jetons
  webru serve <dossier>         sert un site
      --address <ip:port>       adresse d'écoute (127.0.0.1:8000)
      --db <fichier>            base SQLite (<dossier>/.webru/data.sqlite)
      --debug                   montre les erreurs en détail (par défaut)
      --prod                    affiche seulement « Une erreur est survenue »
                                (ou variable d'environnement WEBRU_MODE=prod)
      --proxy                   le site est derrière un proxy (nginx, Caddy…)
      --cert <pem> --key <pem>  HTTPS (TLS 1.3, échange de clés post-quantique)";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let action = match args.first().map(String::as_str) {
        Some("serve") => return serve(&args[1..]),
        Some("run") => run_script,
        Some("check") => check_script,
        Some("tokens") => print_tokens,
        _ => return usage(),
    };
    let [_, path] = args.as_slice() else {
        return usage();
    };
    match action(Path::new(path)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{}", message.trim_end());
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("{USAGE}");
    ExitCode::from(2)
}

fn serve(args: &[String]) -> ExitCode {
    let config = match serve_config(args, env::var("WEBRU_MODE").ok()) {
        Ok(config) => config,
        Err(message) => {
            eprintln!("{message}\n");
            return usage();
        }
    };
    if config.production && config.tls.is_none() && !config.behind_proxy {
        eprintln!(
            "attention : sans --cert, place ce serveur derrière un proxy HTTPS et ajoute --proxy"
        );
    }
    match webru_server::serve(config) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

/// `mode` : valeur de `WEBRU_MODE`. `--debug` ou `--prod` l'emporte.
fn serve_config(args: &[String], mode: Option<String>) -> Result<Config, String> {
    let mut root = None;
    let mut address = "127.0.0.1:8000".to_string();
    // Une faute de frappe ne doit pas activer le mode debug sur un site en ligne.
    let mut production = match mode.as_deref() {
        None | Some("debug") => false,
        Some("prod") => true,
        Some(other) => return Err(format!("WEBRU_MODE vaut `{other}` : debug ou prod attendu")),
    };
    let mut behind_proxy = false;
    let mut database = None;
    let (mut cert, mut key) = (None, None);
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut value = || {
            args.next()
                .cloned()
                .ok_or(format!("{arg} : valeur manquante"))
        };
        match arg.as_str() {
            "--proxy" => behind_proxy = true,
            "--db" => database = Some(value()?.into()),
            "--address" => address = value()?,
            "--debug" => production = false,
            "--prod" => production = true,
            "--cert" => cert = Some(value()?.into()),
            "--key" => key = Some(value()?.into()),
            option if option.starts_with('-') => return Err(format!("option inconnue : {option}")),
            _ if root.is_some() => return Err("un seul dossier à la fois".to_string()),
            path => root = Some(path.into()),
        }
    }
    let tls = match (cert, key) {
        (Some(cert), Some(key)) => Some((cert, key)),
        (None, None) => None,
        _ => return Err("--cert et --key vont ensemble".to_string()),
    };
    Ok(Config {
        root: root.ok_or("dossier manquant")?,
        address: address
            .parse()
            .map_err(|_| format!("adresse invalide : {address} (exemple : 127.0.0.1:8000)"))?,
        database,
        production,
        behind_proxy,
        tls,
    })
}

/// Le dossier d'un script : il délimite aussi ce que `use` peut atteindre.
fn folder(path: &Path) -> &Path {
    match path.parent() {
        Some(folder) if !folder.as_os_str().is_empty() => folder,
        _ => Path::new("."),
    }
}

fn load(path: &Path) -> Result<Program, String> {
    webru_parser::load(folder(path), path, path.parent().unwrap_or(Path::new("")))
}

fn run_script(path: &Path) -> Result<(), String> {
    let program = load(path)?;
    let mut output = BufWriter::new(io::stdout());
    let mut database = SqliteDatabase::new(SqliteDatabase::default_path(folder(path)), None);
    let request = webru_runtime::Request::default();
    let result = webru_runtime::handle(&program, &request, &mut database, &mut output);
    // Avant d'afficher une erreur : ce que le script a déjà écrit doit apparaître en premier.
    output
        .flush()
        .map_err(|err| format!("écriture impossible : {err}"))?;
    result.map_err(|err| format!("\n{}", err.describe(&program)))?;
    Ok(())
}

fn check_script(path: &Path) -> Result<(), String> {
    load(path)?;
    println!("{} : syntaxe correcte", path.display());
    Ok(())
}

fn print_tokens(path: &Path) -> Result<(), String> {
    let name = path.display().to_string();
    let bytes = fs::read(path).map_err(|err| format!("{name} : {err}"))?;
    let source =
        decode_source(&bytes).map_err(|err| format_error(&name, "", err.span, &err.message))?;
    let tokens = webru_lexer::tokenize(&source)
        .map_err(|err| format_error(&name, &source, err.span, &err.message))?;
    for token in tokens {
        println!(
            "{:>4}:{:<3} {:?}",
            token.span.line, token.span.col, token.kind
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn production(options: &[&str], mode: Option<&str>) -> Result<bool, String> {
        let mut args = vec!["site".to_string()];
        args.extend(options.iter().map(|option| option.to_string()));
        serve_config(&args, mode.map(str::to_string)).map(|config| config.production)
    }

    #[test]
    fn mode_debug_ou_prod() {
        assert_eq!(production(&[], None), Ok(false));
        assert_eq!(production(&["--prod"], None), Ok(true));
        assert_eq!(production(&[], Some("prod")), Ok(true));
        assert_eq!(production(&["--debug"], Some("prod")), Ok(false));
        assert!(production(&[], Some("production")).is_err());
    }
}
