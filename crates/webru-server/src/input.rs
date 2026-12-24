//! Décodage de tout ce qu'envoie le visiteur : adresse et formulaires.
//!
//! Rien n'est deviné ni réparé en silence : un texte qui n'est pas en UTF-8 est refusé. Les
//! accents sont ramenés à une seule forme (NFC), pour que deux « é » saisis sur deux systèmes
//! différents soient égaux.

use std::path::{Path, PathBuf};

use percent_encoding::percent_decode;
use unicode_normalization::UnicodeNormalization;

const MAX_FIELDS: usize = 1000;

/// `None` : pas de l'UTF-8, ou présence du caractère nul.
fn decode(bytes: &[u8]) -> Option<String> {
    let text = percent_decode(bytes).decode_utf8().ok()?;
    (!text.contains('\0')).then(|| text.nfc().collect())
}

/// `nom=L%C3%A9a&age=30` -> `[("nom", "Léa"), ("age", "30")]`
pub fn parse_form(form: &[u8]) -> Option<Vec<(String, String)>> {
    let mut fields = Vec::new();
    for field in form.split(|b| *b == b'&').filter(|f| !f.is_empty()) {
        if fields.len() == MAX_FIELDS {
            return None;
        }
        // Dans un formulaire, `+` représente une espace.
        let field: Vec<u8> = field
            .iter()
            .map(|b| if *b == b'+' { b' ' } else { *b })
            .collect();
        let mut parts = field.splitn(2, |b| *b == b'=');
        let name = decode(parts.next().unwrap_or_default())?;
        let value = decode(parts.next().unwrap_or_default())?;
        fields.push((name, value));
    }
    Some(fields)
}

pub fn parse_path(path: &str) -> Option<String> {
    decode(path.as_bytes())
}

pub enum Resource {
    Script(PathBuf),
    /// Fichier et type de contenu.
    Static(PathBuf, &'static str),
}

/// Trouve le fichier correspondant à une adresse, sans jamais sortir de `root` (chemin canonique).
pub fn resolve(root: &Path, path: &str) -> Option<Resource> {
    let mut file = root.to_path_buf();
    for segment in path.split('/').filter(|s| !s.is_empty()) {
        // Un point au début : `..`, mais aussi `.git`, `.env`…
        // Un `_` : fichier partagé, réservé à `use`.
        if segment.starts_with(['.', '_']) || segment.contains(['\\', ':']) {
            return None;
        }
        file.push(segment);
    }
    if file.is_dir() {
        file.push("index");
    }
    let content_type = file
        .extension()
        .and_then(|extension| extension.to_str())
        .and_then(content_type);
    let resource = match content_type {
        Some(content_type) => Resource::Static(canonical(root, file)?, content_type),
        // Le code source n'est jamais servi : `/page.wru` chercherait `page.wru.wru`.
        None => {
            let mut name = file.into_os_string();
            name.push(".wru");
            Resource::Script(canonical(root, name.into())?)
        }
    };
    Some(resource)
}

/// Le vrai chemin du fichier, liens symboliques suivis, s'il existe et reste dans `root`.
fn canonical(root: &Path, file: PathBuf) -> Option<PathBuf> {
    let file = file.canonicalize().ok()?;
    (file.starts_with(root) && file.is_file()).then_some(file)
}

/// Seules ces extensions sont servies telles quelles ; les textes annoncent leur encodage.
fn content_type(extension: &str) -> Option<&'static str> {
    Some(match extension {
        "css" => "text/css; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "html" => "text/html; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formulaires() {
        let fields = parse_form(b"nom=L%C3%A9a+M&vide&a=b%3Dc").unwrap();
        let expected = [("nom", "Léa M"), ("vide", ""), ("a", "b=c")];
        assert_eq!(
            fields,
            expected.map(|(a, b)| (a.to_string(), b.to_string()))
        );
        // `e` suivi d'un accent : la même lettre que `é`.
        assert_eq!(parse_form(b"x=e%CC%81").unwrap()[0].1, "é");
    }

    #[test]
    fn formulaires_mal_encodes() {
        assert_eq!(parse_form(b"nom=L%E9a"), None); // Latin-1
        assert_eq!(parse_form(b"nom=a%00b"), None);
    }
}
