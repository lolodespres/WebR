//! Lecture d'un fichier source et présentation des erreurs.

use unicode_normalization::UnicodeNormalization;
use unicode_width::UnicodeWidthChar;
use webru_lexer::Span;

use crate::ParseError;

/// Transforme les octets d'un fichier en texte.
///
/// Le source doit être en UTF-8 : tout autre encodage est une erreur claire, jamais des
/// caractères abîmés en silence. Les différences invisibles sont gommées : marque BOM en début
/// de fichier, fins de ligne Windows, accents décomposés (`e` + accent devient `é`, forme NFC).
pub fn decode_source(bytes: &[u8]) -> Result<String, ParseError> {
    let start = Span { line: 1, col: 1 };
    if bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]) {
        return Err(ParseError {
            message: "fichier en UTF-16 : enregistre-le en UTF-8".to_string(),
            span: start,
        });
    }
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text) => {
            // Ces caractères inversent l'affichage : un relecteur verrait un autre code que celui
            // qui s'exécute (attaque « Trojan Source »). L'arabe et l'hébreu n'en ont pas besoin.
            if let Some(index) = text.find(is_bidi_control) {
                return Err(ParseError {
                    message: "caractère invisible qui change le sens de lecture : interdit dans le code (dans une chaîne : `\\u{202E}`)"
                        .to_string(),
                    span: end_position(&text[..index]),
                });
            }
            Ok(text.replace("\r\n", "\n").nfc().collect())
        }
        Err(err) => {
            // Tout ce qui précède `valid_up_to` est valide : on peut y compter les lignes.
            let valid = String::from_utf8_lossy(&bytes[..err.valid_up_to()]);
            Err(ParseError {
                message: "ce caractère n'est pas en UTF-8 (fichier en Windows-1252, GBK, Shift_JIS… ?) : enregistre le fichier en UTF-8"
                    .to_string(),
                span: end_position(&valid),
            })
        }
    }
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// La position qui suit `text`.
fn end_position(text: &str) -> Span {
    let last_line = text.rsplit('\n').next().unwrap_or_default();
    Span {
        line: text.matches('\n').count() + 1,
        col: last_line.chars().count() + 1,
    }
}

/// Le texte d'une erreur, avec la ligne fautive et un `^` sous la colonne.
///
/// Un message peut citer une donnée du visiteur : sans nettoyage, un retour à la ligne lui
/// permettrait d'écrire de fausses lignes dans les logs.
pub fn format_error(path: &str, source: &str, span: Span, message: &str) -> String {
    let message: String = message
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut text = format!("{path}:{}:{} : erreur : {message}\n", span.line, span.col);
    if let Some(line) = source.lines().nth(span.line.saturating_sub(1)) {
        // Un caractère chinois occupe deux colonnes à l'écran, un accent combiné aucune.
        let margin: String = line
            .chars()
            .take(span.col.saturating_sub(1))
            .map(|c| match c {
                '\t' => "\t".to_string(),
                c => " ".repeat(c.width().unwrap_or(0)),
            })
            .collect();
        text.push_str(&format!("     | {line}\n     | {margin}^\n"));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodage_du_source() {
        let bytes = "\u{FEFF}echo 'e\u{301}'\r\necho 1".as_bytes();
        assert_eq!(decode_source(bytes).unwrap(), "echo 'é'\necho 1");
    }

    #[test]
    fn encodage_du_source_invalide() {
        // `été` en Windows-1252, sur la deuxième ligne.
        let err = decode_source(b"echo 1\necho '\xE9t\xE9'").unwrap_err();
        assert_eq!(err.span, Span { line: 2, col: 7 });
        assert!(err.message.contains("Windows-1252"));
        // « 名 » en GBK.
        assert!(decode_source(b"echo '\xC3\xFB'").is_err());
        let err = decode_source(&[0xFF, 0xFE, b'e', 0]).unwrap_err();
        assert!(err.message.contains("UTF-16"));
    }

    #[test]
    fn code_au_sens_de_lecture_trompeur() {
        let err = decode_source("echo 1\n// \u{202E}abc".as_bytes()).unwrap_err();
        assert_eq!(err.span, Span { line: 2, col: 4 });
        assert!(decode_source("echo 'שלום مرحبا'".as_bytes()).is_ok());
    }

    #[test]
    fn position_affichee_en_chinois() {
        let text = format_error("a.wru", "$名字 @", Span { line: 1, col: 5 }, "x");
        // `$` : 1 colonne, 名字 : 4, espace : 1.
        assert!(text.ends_with(&format!("| {}^\n", " ".repeat(6))), "{text}");
    }
}
