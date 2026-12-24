//! Chargement d'un script et des fichiers qu'il utilise (`use '_commun'`).

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use crate::ast::{Program, SourceFile};
use crate::{ParseError, Span, decode_source, format_error, parse};

/// Charge le script `main` et, de proche en proche, les fichiers qu'il utilise.
///
/// Aucun fichier hors de `root` n'est lu. `label` est ajouté devant les noms de fichiers dans les
/// messages. `Err` contient le texte complet de l'erreur, ligne fautive comprise.
pub fn load(root: &Path, main: &Path, label: &Path) -> Result<Program, String> {
    let canonical =
        |path: &Path| fs::canonicalize(path).map_err(|err| format!("{} : {err}", path.display()));
    let root = canonical(root)?;
    let main = canonical(main)?;

    let mut program = Program::default();
    let mut known = HashSet::from([main.clone()]);
    // Les fichiers restant à lire. Un fichier déjà connu est ignoré : deux fichiers peuvent donc
    // s'utiliser l'un l'autre.
    let mut waiting = vec![main];
    while let Some(path) = waiting.pop() {
        let name = label
            .join(path.strip_prefix(&root).unwrap_or(&path))
            .display()
            .to_string();
        let bytes = fs::read(&path).map_err(|err| format!("{name} : {err}"))?;
        let source = decode_source(&bytes).map_err(|err| report(&name, "", &err))?;
        let fail = |err: ParseError| report(&name, &source, &err);
        let part = parse(&source).map_err(fail)?;

        let index = program.files.len();
        if index == 0 {
            program.body = part.body;
        } else if let Some(stmt) = part.body.first() {
            return Err(fail(ParseError {
                message: "un fichier partagé ne contient que des fonctions".to_string(),
                span: stmt.span,
            }));
        }
        for mut function in part.functions {
            if let Some(other) = program.functions.iter().find(|f| f.name == function.name) {
                let other: &SourceFile = &program.files[other.file];
                return Err(fail(ParseError {
                    message: format!(
                        "la fonction `{}` est déjà déclarée dans {}",
                        function.name, other.name
                    ),
                    span: function.span,
                }));
            }
            function.file = index;
            program.functions.push(function);
        }
        for (target, span) in part.uses {
            let target = resolve(&root, &path, &target)
                .map_err(|message| fail(ParseError { message, span }))?;
            if known.insert(target.clone()) {
                waiting.push(target);
            }
        }
        program.files.push(SourceFile { name, source });
    }
    Ok(program)
}

/// `use 'dossier/_commun'` : chemin à partir du dossier du fichier qui l'écrit.
fn resolve(root: &Path, from: &Path, target: &str) -> Result<PathBuf, String> {
    let relative = Path::new(target).components().all(|part| {
        matches!(
            part,
            Component::Normal(_) | Component::ParentDir | Component::CurDir
        )
    });
    if !relative || target.is_empty() {
        return Err("`use` attend un chemin relatif (exemple : `use '_commun'`)".to_string());
    }
    let file = if target.ends_with(".wru") {
        target.to_string()
    } else {
        format!("{target}.wru")
    };
    let folder = from.parent().unwrap_or(root);
    // `canonicalize` suit les `..` et les liens : c'est le vrai emplacement qui est comparé.
    let path = fs::canonicalize(folder.join(&file))
        .map_err(|_| format!("le fichier `{file}` est introuvable"))?;
    if !path.starts_with(root) {
        return Err(format!("`{file}` est en dehors du dossier du site"));
    }
    Ok(path)
}

fn report(name: &str, source: &str, err: &ParseError) -> String {
    format_error(name, source, err.span, &err.message)
}

impl Program {
    /// Le texte complet d'une erreur survenue dans le fichier numéro `file`.
    pub fn describe(&self, file: usize, span: Span, message: &str) -> String {
        match self.files.get(file) {
            Some(file) => format_error(&file.name, &file.source, span, message),
            None => format_error("script", "", span, message),
        }
    }
}
