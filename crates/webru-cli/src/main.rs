//! La commande `webru`.
//!
//! ```text
//! cargo webru run examples/bases.wru       exécute un script
//! cargo webru check examples/bases.wru     vérifie seulement la syntaxe
//! cargo webru tokens examples/bases.wru    affiche les jetons du lexer
//! ```

use std::env;
use std::fs;
use std::io::{self, BufWriter, Write};
use std::process::ExitCode;

use webru_parser::Span;

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let [command, path] = args.as_slice() else {
        return usage();
    };
    let action = match command.as_str() {
        "run" => run_script,
        "check" => check_script,
        "tokens" => print_tokens,
        _ => return usage(),
    };
    match fs::read_to_string(path) {
        Ok(source) => action(path, &source),
        Err(err) => {
            eprintln!("impossible de lire {path} : {err}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> ExitCode {
    eprintln!("usage : webru <run|check|tokens> <fichier.wru>");
    ExitCode::from(2)
}

fn run_script(path: &str, source: &str) -> ExitCode {
    let program = match webru_parser::parse(source) {
        Ok(program) => program,
        Err(err) => return report_error(path, source, err.span, &err.message),
    };
    let mut output = BufWriter::new(io::stdout());
    let result = webru_runtime::run(&program, &mut output);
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

/// Affiche l'erreur avec la ligne fautive et un `^` sous la colonne.
fn report_error(path: &str, source: &str, span: Span, message: &str) -> ExitCode {
    eprintln!("{path}:{}:{} : erreur : {message}", span.line, span.col);
    if let Some(line) = source.lines().nth(span.line.saturating_sub(1)) {
        eprintln!("     | {line}");
        eprintln!("     | {}^", " ".repeat(span.col.saturating_sub(1)));
    }
    ExitCode::FAILURE
}
