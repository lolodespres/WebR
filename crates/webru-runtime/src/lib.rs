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
mod database;
mod error;
mod interpreter;
mod limits;
mod password;
mod request;
mod text;
mod value;

pub use array::Key;
pub use database::{Change, Database, NoDatabase, Params, Row};
pub use error::RuntimeError;
pub use interpreter::{handle, run};
pub use request::{Data, Request, Response, SessionData};
pub use text::Text;
