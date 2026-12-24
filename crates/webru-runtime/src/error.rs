use std::fmt;

use webru_parser::Span;
use webru_parser::ast::Program;

/// Erreur pendant l'exécution d'un script.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeError {
    pub message: String,
    pub span: Span,
    /// Numéro du fichier dans `Program::files`. `None` tant que l'erreur n'est pas localisée.
    pub file: Option<usize>,
    /// L'erreur d'origine, quand un `or fail "message"` l'a remplacée.
    pub cause: Option<Box<RuntimeError>>,
}

impl RuntimeError {
    pub(crate) fn new(span: Span, message: impl Into<String>) -> Self {
        RuntimeError {
            message: message.into(),
            span,
            file: None,
            cause: None,
        }
    }

    /// Note le fichier de l'erreur et de ses causes, sauf s'il est déjà connu.
    pub(crate) fn in_file(mut self, file: usize) -> Self {
        let mut current = Some(&mut self);
        while let Some(err) = current {
            err.file.get_or_insert(file);
            current = err.cause.as_deref_mut();
        }
        self
    }

    /// Le texte complet : ligne fautive, puis celle de chaque cause.
    pub fn describe(&self, program: &Program) -> String {
        let mut text = program.describe(self.file.unwrap_or(0), self.span, &self.message);
        if let Some(cause) = &self.cause {
            text.push_str("cause : ");
            text.push_str(&cause.describe(program));
        }
        text
    }
}

impl fmt::Display for RuntimeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ligne {}, colonne {} : {}",
            self.span.line, self.span.col, self.message
        )
    }
}

impl std::error::Error for RuntimeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.cause.as_deref().map(|cause| cause as _)
    }
}
