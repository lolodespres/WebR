//! Les fonctions natives. Noms de PHP quand le comportement est le même.
//!
//! Ajouter une fonction = ajouter une ligne dans [`NAMES`] et une branche dans [`call`].

use std::rc::Rc;

use crate::array::Array;
use crate::value::Value;

/// (nom, nombre d'arguments)
const NAMES: &[(&str, usize)] = &[
    ("abs", 1),
    ("array_key_exists", 2),
    ("array_keys", 1),
    ("array_values", 1),
    ("count", 1),
    ("explode", 2),
    ("htmlspecialchars", 1),
    ("implode", 2),
    ("in_array", 2),
    ("intdiv", 2),
    ("round", 1),
    ("str_contains", 2),
    ("str_replace", 3),
    ("strlen", 1),
    ("strpos", 2),
    ("strtolower", 1),
    ("strtoupper", 1),
    ("to_float", 1),
    ("to_int", 1),
    ("to_string", 1),
    ("trim", 1),
    ("type_of", 1),
];

pub fn exists(name: &str) -> bool {
    NAMES.iter().any(|(known, _)| *known == name)
}

/// Appelle la fonction native `name`. À n'utiliser que si [`exists`] est vrai.
pub fn call(name: &str, args: &[Value]) -> Result<Value, String> {
    if let Some((_, expected)) = NAMES.iter().find(|(known, _)| *known == name)
        && args.len() != *expected
    {
        return Err(format!(
            "`{name}` attend {expected} argument(s), reçu {}",
            args.len()
        ));
    }
    // Un tuple (nom, arguments) : chaque branche vérifie d'un coup le nom et les types.
    Ok(match (name, args) {
        ("abs", [Value::Int(n)]) => Value::Int(n.checked_abs().ok_or("entier trop grand")?),
        ("abs", [Value::Float(n)]) => Value::Float(n.abs()),
        ("array_key_exists", [key, Value::Array(array)]) => {
            Value::Bool(array.get(&key.to_key()?).is_some())
        }
        ("array_keys", [Value::Array(array)]) => list(
            array
                .entries()
                .iter()
                .map(|(key, _)| Value::from(key.clone())),
        ),
        ("array_values", [Value::Array(array)]) => {
            list(array.entries().iter().map(|(_, value)| value.clone()))
        }
        ("count", [Value::Array(array)]) => length(array.len()),
        ("explode", [Value::Str(separator), Value::Str(text)]) => {
            if separator.is_empty() {
                return Err("`explode` : le séparateur est vide".to_string());
            }
            list(text.split(separator.as_str()).map(Value::str))
        }
        ("htmlspecialchars", [Value::Str(text)]) => Value::str(
            // Le `&` d'abord, sinon il ré-échapperait les autres.
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
                .replace('\'', "&#039;"),
        ),
        ("implode", [Value::Str(separator), Value::Array(array)]) => {
            let texts: Result<Vec<String>, String> = array
                .entries()
                .iter()
                .map(|(_, value)| value.to_text())
                .collect();
            Value::str(texts?.join(separator))
        }
        ("in_array", [needle, Value::Array(array)]) => Value::Bool(
            array
                .entries()
                .iter()
                .any(|(_, value)| value.equals(needle).unwrap_or(false)),
        ),
        ("intdiv", [Value::Int(_), Value::Int(0)]) => {
            return Err("division par zéro".to_string());
        }
        ("intdiv", [Value::Int(a), Value::Int(b)]) => {
            Value::Int(a.checked_div(*b).ok_or("entier trop grand")?)
        }
        ("round", [Value::Float(n)]) => Value::Float(n.round()),
        ("round", [Value::Int(n)]) => Value::Float(*n as f64),
        ("str_contains", [Value::Str(text), Value::Str(part)]) => {
            Value::Bool(text.contains(part.as_str()))
        }
        ("str_replace", [Value::Str(from), Value::Str(to), Value::Str(text)]) => {
            if from.is_empty() {
                return Err("`str_replace` : le texte cherché est vide".to_string());
            }
            Value::str(text.replace(from.as_str(), to))
        }
        // En caractères, pas en octets : `strlen('été')` vaut 3.
        ("strlen", [Value::Str(text)]) => length(text.chars().count()),
        ("strpos", [Value::Str(text), Value::Str(part)]) => match text.find(part.as_str()) {
            Some(byte) => Value::some(length(text[..byte].chars().count())),
            None => Value::none(),
        },
        ("strtolower", [Value::Str(text)]) => Value::str(text.to_lowercase()),
        ("strtoupper", [Value::Str(text)]) => Value::str(text.to_uppercase()),
        ("to_float", [Value::Int(n)]) => Value::some(Value::Float(*n as f64)),
        ("to_float", [Value::Float(n)]) => Value::some(Value::Float(*n)),
        ("to_float", [Value::Str(text)]) => option(
            text.trim()
                .parse()
                .ok()
                // Rust accepte "inf" et "NaN" : pas nous.
                .filter(|n: &f64| n.is_finite())
                .map(Value::Float),
        ),
        ("to_int", [Value::Int(n)]) => Value::some(Value::Int(*n)),
        // Tronque la partie décimale ; `None` si le résultat ne tient pas dans un int.
        ("to_int", [Value::Float(n)]) => {
            option((*n >= i64::MIN as f64 && *n < i64::MAX as f64).then_some(Value::Int(*n as i64)))
        }
        ("to_int", [Value::Str(text)]) => option(text.trim().parse().ok().map(Value::Int)),
        ("to_string", [value]) => Value::str(value.to_text()?),
        ("trim", [Value::Str(text)]) => Value::str(text.trim()),
        ("type_of", [value]) => Value::str(value.type_name()),
        _ => {
            let types: Vec<&str> = args.iter().map(Value::type_name).collect();
            return Err(format!(
                "`{name}` n'accepte pas ces types : ({})",
                types.join(", ")
            ));
        }
    })
}

fn list(values: impl Iterator<Item = Value>) -> Value {
    Value::array(values.collect::<Array>())
}

fn length(n: usize) -> Value {
    Value::Int(n as i64)
}

fn option(value: Option<Value>) -> Value {
    Value::Option(value.map(Rc::new))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Chaque nom déclaré doit avoir une branche dans `call`.
    #[test]
    fn fonctions_natives_toutes_implementees() {
        let source = include_str!("builtins.rs");
        for (name, _) in NAMES {
            assert!(
                source.contains(&format!("(\"{name}\", [")),
                "`{name}` est déclarée mais pas implémentée"
            );
        }
    }
}
