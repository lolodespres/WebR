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

use webru_parser::{Span, decode_source, format_error};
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
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) => {
            eprintln!("impossible de lire {path} : {err}");
            return ExitCode::FAILURE;
        }
    };
    match decode_source(&bytes) {
        Ok(source) => action(path, &source),
        Err(err) => report_error(path, "", err.span, &err.message),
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
    if config.production && config.tls.is_none() {
        eprintln!(
            "attention : sans --cert, place ce serveur derrière un proxy HTTPS (les sessions l'exigent)"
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
        tls,
    })
}

fn run_script(path: &str, source: &str) -> ExitCode {
    let program = match webru_parser::parse(source) {
        Ok(program) => program,
        Err(err) => return report_error(path, source, err.span, &err.message),
    };
    let mut output = BufWriter::new(io::stdout());
    let folder = Path::new(path).parent().unwrap_or(Path::new(""));
    let mut database = SqliteDatabase::new(SqliteDatabase::default_path(folder), None);
    let request = webru_runtime::Request::default();
    let result = webru_runtime::handle(&program, &request, &mut database, &mut output);
    // Avant d'afficher une erreur : ce que le script a déjà écrit doit apparaître en premier.
    if let Err(err) = output.flush() {
        eprintln!("écriture impossible : {err}");
        return ExitCode::FAILURE;
    }
    let Err(err) = result else {
        return ExitCode::SUCCESS;
    };
    eprintln!();
    let code = report_error(path, source, err.span, &err.message);
    let mut cause = err.cause;
    while let Some(err) = cause {
        eprint!("cause : ");
        let _ = report_error(path, source, err.span, &err.message);
        cause = err.cause;
    }
    code
}

fn check_script(path: &str, source: &str) -> ExitCode {
    match webru_parser::parse(source) {
        Ok(_) => {
            println!("{path} : syntaxe correcte");
            ExitCode::SUCCESS
        }
        Err(err) => report_error(path, source, err.span, &err.message),
    }
}

fn print_tokens(path: &str, source: &str) -> ExitCode {
    match webru_lexer::tokenize(source) {
        Ok(tokens) => {
            for token in tokens {
                println!(
                    "{:>4}:{:<3} {:?}",
                    token.span.line, token.span.col, token.kind
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => report_error(path, source, err.span, &err.message),
    }
}

fn report_error(path: &str, source: &str, span: Span, message: &str) -> ExitCode {
    eprint!("{}", format_error(path, source, span, message));
    ExitCode::FAILURE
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
