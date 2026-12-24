//! # webru-parser
//!
//! Deuxième étape du moteur : transformer la suite de jetons produite par
//! `webru-lexer` en **arbre syntaxique abstrait** (AST).
//!
//! ```
//! let program = webru_parser::parse("echo 1 + 2").unwrap();
//! assert_eq!(program.body.len(), 1);
//! ```

pub mod ast;
mod load;
mod parser;
mod source;

pub use ast::Program;
pub use load::load;
pub use parser::{ParseError, parse};
pub use source::{decode_source, format_error};
pub use webru_lexer::Span;
