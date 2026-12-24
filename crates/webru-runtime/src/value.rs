//! Les valeurs manipulées par un script.

use std::rc::Rc;

use crate::array::{Array, Key};
use crate::text::Text;

/// `Rc` : copier une chaîne ou un tableau ne copie qu'un pointeur. La vraie copie n'a lieu
/// qu'à la première modification d'une valeur partagée (`Rc::make_mut`), comme en PHP.
#[derive(Debug, Clone)]
pub enum Value {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Rc<Text>),
    Array(Rc<Array>),
    Option(Option<Rc<Value>>),
    /// Une fonction, désignée par son nom.
    Function(Rc<String>),
}

impl Value {
    /// Un texte produit par le script ou le moteur, donc de confiance.
    pub fn str(text: impl Into<String>) -> Self {
        Value::text(Text::trusted(text))
    }

    pub fn text(text: Text) -> Self {
        Value::Str(Rc::new(text))
    }

    pub fn array(array: Array) -> Self {
        Value::Array(Rc::new(array))
    }

    pub fn some(value: Value) -> Self {
        Value::Option(Some(Rc::new(value)))
    }

    pub fn none() -> Self {
        Value::Option(None)
    }

    /// Niveaux d'imbrication : 0 pour une valeur simple.
    pub fn depth(&self) -> usize {
        match self {
            Value::Array(array) => array.depth(),
            Value::Option(Some(value)) => value.depth() + 1,
            _ => 0,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Value::Int(_) => "int",
            Value::Float(_) => "float",
            Value::Bool(_) => "bool",
            Value::Str(_) => "string",
            Value::Array(_) => "array",
            Value::Option(_) => "Option",
            Value::Function(_) => "fn",
        }
    }

    /// Le texte affiché par `echo`. `Err` : cette valeur n'a pas de forme texte évidente.
    pub fn to_text(&self) -> Result<Text, String> {
        match self {
            Value::Int(value) => Ok(Text::trusted(value.to_string())),
            Value::Float(value) => Ok(Text::trusted(value.to_string())),
            Value::Bool(value) => Ok(Text::trusted(value.to_string())),
            Value::Str(value) => Ok(value.as_ref().clone()),
            Value::Option(_) => Err(
                "une Option ne s'affiche pas directement : donne une valeur par défaut avec `??`"
                    .to_string(),
            ),
            Value::Array(_) => {
                Err("un tableau ne s'affiche pas directement : utilise `implode`".to_string())
            }
            Value::Function(name) => Err(format!(
                "`{name}` est une fonction, pas un texte : il manque l'appel `(...)` ?"
            )),
        }
    }

    pub fn to_key(&self) -> Result<Key, String> {
        match self {
            Value::Int(value) => Ok(Key::Int(*value)),
            Value::Str(value) => Ok(Key::Str(value.as_ref().clone())),
            other => Err(format!(
                "une clé de tableau est un int ou une string, pas {}",
                other.type_name()
            )),
        }
    }

    /// `==`. `Err` si les types ne sont pas comparables (`1 == '1'`).
    pub fn equals(&self, other: &Value) -> Result<bool, String> {
        Ok(match (self, other) {
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Float(a), Value::Float(b)) => a == b,
            (Value::Int(a), Value::Float(b)) | (Value::Float(b), Value::Int(a)) => *a as f64 == *b,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::Function(a), Value::Function(b)) => a == b,
            (Value::Option(None), Value::Option(None)) => true,
            (Value::Option(Some(a)), Value::Option(Some(b))) => a.equals(b)?,
            (Value::Option(_), Value::Option(_)) => false,
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len()
                    && a.entries()
                        .iter()
                        .zip(b.entries())
                        // Deux éléments de types différents : tableaux différents, sans erreur.
                        .all(|((ka, va), (kb, vb))| ka == kb && va.equals(vb).unwrap_or(false))
            }
            (a, b) => {
                return Err(format!(
                    "impossible de comparer {} et {}",
                    a.type_name(),
                    b.type_name()
                ));
            }
        })
    }
}

impl From<Key> for Value {
    fn from(key: Key) -> Self {
        match key {
            Key::Int(value) => Value::Int(value),
            Key::Str(value) => Value::text(value),
        }
    }
}
