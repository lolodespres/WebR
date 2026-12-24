//! # webru-runtime
//!
//! Troisième étape : exécuter l'AST en le parcourant (interpréteur « tree-walk »).
//!
//! ```
//! let program = webru_parser::parse("echo 1 + 2").unwrap();
//! let mut output = Vec::new();
//! webru_runtime::run(&program, &mut output).unwrap();
//! assert_eq!(output, b"3");
//! ```

mod array;
mod builtins;
mod error;
mod interpreter;
mod value;

pub use error::RuntimeError;
pub use interpreter::run;
