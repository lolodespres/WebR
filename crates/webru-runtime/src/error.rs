use std::fmt;

use webru_parser::Span;

/// Erreur pendant l'exécution d'un script.
#[derive(Debug, Clone, PartialEq)]
pub struct RuntimeError {
    pub message: String,
    pub span: Span,
    /// L'erreur d'origine, quand un `or fail "message"` l'a remplacée.
    pub cause: Option<Box<RuntimeError>>,
}

impl RuntimeError {
    pub(crate) fn new(span: Span, message: impl Into<String>) -> Self {
        RuntimeError {
            message: message.into(),
            span,
            cause: None,
        }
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
