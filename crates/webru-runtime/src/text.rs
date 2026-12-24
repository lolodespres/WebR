//! Une chaîne webRu : du texte, et la mémoire de sa provenance.

use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Deref;

use serde::{Deserialize, Serialize};

/// `untrusted` : le texte contient des données venues de l'extérieur (formulaire, URL…).
///
/// La marque se transmet à tout texte construit à partir de celui-ci. Seul un échappement
/// (`htmlspecialchars`, `urlencode`) l'enlève. Le moteur refuse d'écrire un texte marqué dans
/// une page HTML : l'oubli d'un échappement devient une erreur au lieu d'une faille XSS.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Text {
    content: String,
    untrusted: bool,
}

impl Text {
    pub fn trusted(content: impl Into<String>) -> Self {
        Text {
            content: content.into(),
            untrusted: false,
        }
    }

    pub fn untrusted(content: impl Into<String>) -> Self {
        Text {
            content: content.into(),
            untrusted: true,
        }
    }

    pub fn is_untrusted(&self) -> bool {
        self.untrusted
    }

    /// Un nouveau contenu, calculé à partir de `self` : il hérite de la marque.
    pub fn derive(&self, content: impl Into<String>) -> Self {
        Text {
            content: content.into(),
            untrusted: self.untrusted,
        }
    }

    pub fn push(&mut self, other: &Text) {
        self.content.push_str(&other.content);
        self.untrusted |= other.untrusted;
    }
}

/// Permet d'utiliser un `Text` partout où un `&str` est attendu.
impl Deref for Text {
    type Target = str;

    fn deref(&self) -> &str {
        &self.content
    }
}

impl fmt::Display for Text {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.content)
    }
}

// Deux textes au même contenu sont égaux, quelle que soit leur provenance. `Hash` doit suivre la
// même règle, sinon les clés de tableau seraient introuvables.
impl PartialEq for Text {
    fn eq(&self, other: &Self) -> bool {
        self.content == other.content
    }
}

impl Eq for Text {}

impl Hash for Text {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.content.hash(state);
    }
}
