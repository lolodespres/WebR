//! Les fonctions natives. Noms de PHP quand le comportement est le même.
//!
//! Ajouter une fonction = ajouter une ligne dans [`NAMES`] et une branche dans [`call`].

use std::rc::Rc;
use std::time::Duration;

use unicode_segmentation::UnicodeSegmentation;

use crate::array::{Array, Key};
use crate::database::{Database, Params, Row};
use crate::limits;
use crate::password;
use crate::request::{Response, array_from, to_data};
use crate::text::Text;
use crate::value::Value;

/// (nom, nombre minimal et maximal d'arguments)
const NAMES: &[(&str, usize, usize)] = &[
    ("abs", 1, 1),
    ("array_key_exists", 2, 2),
    ("array_keys", 1, 1),
    ("array_values", 1, 1),
    ("count", 1, 1),
    ("db_execute", 1, 2),
    ("db_first", 1, 2),
    ("db_insert", 1, 2),
    ("db_migrate", 1, 1),
    ("db_query", 1, 2),
    ("explode", 2, 2),
    ("htmlspecialchars", 1, 1),
    ("http_status", 1, 1),
    ("implode", 2, 2),
    ("in_array", 2, 2),
    ("intdiv", 2, 2),
    ("password_hash", 1, 1),
    ("password_verify", 2, 2),
    ("random_token", 0, 0),
    ("rate_limit", 3, 3),
    ("redirect", 1, 1),
    ("round", 1, 1),
    ("session_regenerate", 0, 0),
    ("str_contains", 2, 2),
    ("str_replace", 3, 3),
    ("strlen", 1, 1),
    ("strpos", 2, 2),
    ("strtolower", 1, 1),
    ("strtoupper", 1, 1),
    ("substr", 3, 3),
    ("to_float", 1, 1),
    ("to_int", 1, 1),
    ("to_string", 1, 1),
    ("trim", 1, 1),
    ("type_of", 1, 1),
    ("urlencode", 1, 1),
];

pub fn exists(name: &str) -> bool {
    NAMES.iter().any(|(known, _, _)| *known == name)
}

/// Appelle la fonction native `name`. À n'utiliser que si [`exists`] est vrai.
/// `Ok(None)` : la fonction agit sur la réponse HTTP et ne renvoie rien.
pub fn call(
    name: &str,
    args: &[Value],
    response: &mut Response,
    database: &mut dyn Database,
) -> Result<Option<Value>, String> {
    if let Some((_, min, max)) = NAMES.iter().find(|(known, _, _)| *known == name)
        && !(min..=max).contains(&&args.len())
    {
        return Err(format!(
            "`{name}` attend {max} argument(s), reçu {}",
            args.len()
        ));
    }
    // Un tuple (nom, arguments) : chaque branche vérifie d'un coup le nom et les types.
    Ok(Some(match (name, args) {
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
        ("db_query", [Value::Str(sql), params @ ..]) => {
            let rows = database.query(trusted_sql(sql)?, sql_params(params)?)?;
            list(rows.into_iter().map(row_value))
        }
        ("db_first", [Value::Str(sql), params @ ..]) => {
            let rows = database.query(trusted_sql(sql)?, sql_params(params)?)?;
            option(rows.into_iter().next().map(row_value))
        }
        ("db_execute", [Value::Str(sql), params @ ..]) => Value::Int(
            database
                .execute(trusted_sql(sql)?, sql_params(params)?)?
                .rows,
        ),
        ("db_insert", [Value::Str(sql), params @ ..]) => Value::Int(
            database
                .execute(trusted_sql(sql)?, sql_params(params)?)?
                .last_id,
        ),
        ("db_migrate", [Value::Array(steps)]) => {
            let mut texts = Vec::new();
            for (_, step) in steps.entries() {
                let Value::Str(step) = step else {
                    return Err("`db_migrate` attend un tableau de textes SQL".to_string());
                };
                texts.push(trusted_sql(step)?.to_string());
            }
            database.migrate(&texts)?;
            return Ok(None);
        }
        ("explode", [Value::Str(separator), Value::Str(text)]) => {
            if separator.is_empty() {
                return Err("`explode` : le séparateur est vide".to_string());
            }
            list(
                text.split(&***separator)
                    .map(|part| Value::text(text.derive(part))),
            )
        }
        ("htmlspecialchars", [Value::Str(text)]) => Value::str(
            // Le `&` d'abord, sinon il ré-échapperait les autres.
            text.replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
                .replace('"', "&quot;")
                .replace('\'', "&#039;"),
        ),
        ("http_status", [Value::Int(status)]) => {
            response.status = u16::try_from(*status)
                .ok()
                .filter(|status| (200..=599).contains(status))
                .ok_or("`http_status` : code entre 200 et 599 attendu")?;
            return Ok(None);
        }
        ("implode", [Value::Str(separator), Value::Array(array)]) => {
            let mut result = Text::default();
            for (index, (_, value)) in array.entries().iter().enumerate() {
                if index > 0 {
                    result.push(separator);
                }
                result.push(&value.to_text()?);
            }
            Value::text(result)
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
        ("password_hash", [Value::Str(password)]) => Value::str(password::hash(password)?),
        ("password_verify", [Value::Str(password), Value::Str(hash)]) => {
            Value::Bool(password::verify(password, hash)?)
        }
        // `None` : le compte n'existe pas.
        ("password_verify", [Value::Str(password), Value::Option(hash)]) => {
            Value::Bool(match hash.as_deref() {
                Some(Value::Str(hash)) => password::verify(password, hash)?,
                Some(_) => return Err("`password_verify` attend une Option<string>".to_string()),
                None => password::verify_nothing(password)?,
            })
        }
        ("random_token", []) => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|err| format!("hasard indisponible : {err}"))?;
            Value::str(
                bytes
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>(),
            )
        }
        ("rate_limit", [Value::Str(key), Value::Int(max), Value::Int(seconds)]) => {
            // Un an au plus : une durée démesurée ferait déborder l'horloge.
            let (Ok(max), Ok(seconds @ 1..=31_536_000)) =
                (u64::try_from(*max), u64::try_from(*seconds))
            else {
                return Err(
                    "`rate_limit` : nombre d'essais positif, et durée entre 1 seconde et 1 an"
                        .to_string(),
                );
            };
            Value::Bool(limits::allow(key, max, Duration::from_secs(seconds)))
        }
        ("redirect", [Value::Str(url)]) => {
            // Un retour à la ligne permettrait d'injecter d'autres en-têtes HTTP.
            // Sinon un lien piégé pourrait envoyer le visiteur vers un autre site.
            if url.is_untrusted() {
                return Err(
                    "`redirect` : adresse fournie par le visiteur, à passer par `urlencode`"
                        .to_string(),
                );
            }
            if url.is_empty() || !url.chars().all(|c| c.is_ascii_graphic()) {
                return Err(
                    "`redirect` : adresse invalide (accents et espaces : `urlencode`)".to_string(),
                );
            }
            response.status = 303;
            response.location = Some(url.to_string());
            return Ok(None);
        }
        ("round", [Value::Float(n)]) => Value::Float(n.round()),
        ("round", [Value::Int(n)]) => Value::Float(*n as f64),
        ("session_regenerate", []) => {
            response.regenerate_session = true;
            return Ok(None);
        }
        ("str_contains", [Value::Str(text), Value::Str(part)]) => {
            Value::Bool(text.contains(&***part))
        }
        ("str_replace", [Value::Str(from), Value::Str(to), Value::Str(text)]) => {
            if from.is_empty() {
                return Err("`str_replace` : le texte cherché est vide".to_string());
            }
            let mut result = text.derive(text.replace(&***from, to));
            if to.is_untrusted() {
                result = Text::untrusted(result.to_string());
            }
            Value::text(result)
        }
        // En caractères tels qu'on les voit : `strlen('été')` vaut 3, un drapeau vaut 1.
        ("strlen", [Value::Str(text)]) => length(text.graphemes(true).count()),
        ("strpos", [Value::Str(text), Value::Str(part)]) => match text.find(&***part) {
            Some(byte) => Value::some(length(text[..byte].graphemes(true).count())),
            None => Value::none(),
        },
        ("strtolower", [Value::Str(text)]) => Value::text(text.derive(text.to_lowercase())),
        ("strtoupper", [Value::Str(text)]) => Value::text(text.derive(text.to_uppercase())),
        // Comme `strlen`, compte en caractères visibles : ne coupe jamais un caractère en deux.
        ("substr", [Value::Str(text), Value::Int(start), Value::Int(length)]) => {
            let (Ok(start), Ok(length)) = (usize::try_from(*start), usize::try_from(*length))
            else {
                return Err("`substr` : début et longueur positifs attendus".to_string());
            };
            let part: String = text.graphemes(true).skip(start).take(length).collect();
            Value::text(text.derive(part))
        }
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
        ("to_string", [value]) => Value::text(value.to_text()?),
        ("trim", [Value::Str(text)]) => Value::text(text.derive(text.trim())),
        ("type_of", [value]) => Value::str(value.type_name()),
        ("urlencode", [Value::Str(text)]) => {
            // Encode tous les octets UTF-8, sauf ceux toujours permis dans une URL.
            let mut url = String::new();
            for byte in text.bytes() {
                match byte {
                    b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        url.push(char::from(byte));
                    }
                    _ => url.push_str(&format!("%{byte:02X}")),
                }
            }
            Value::str(url)
        }
        _ => {
            let types: Vec<&str> = args.iter().map(Value::type_name).collect();
            return Err(format!(
                "`{name}` n'accepte pas ces types : ({})",
                types.join(", ")
            ));
        }
    }))
}

/// Une donnée du visiteur dans le SQL lui-même permettrait de changer le sens de la requête.
fn trusted_sql(sql: &Text) -> Result<&str, String> {
    if sql.is_untrusted() {
        return Err(
            "cette requête SQL contient des données du visiteur : mets `?` à leur place, et donne-les dans le tableau de valeurs"
                .to_string(),
        );
    }
    Ok(sql)
}

fn sql_params(args: &[Value]) -> Result<Params, String> {
    match args {
        [] => Ok(Params::new()),
        [Value::Array(params)] => params
            .entries()
            .iter()
            .map(|(key, value)| Ok((key.clone(), to_data(value)?)))
            .collect(),
        _ => Err("les valeurs d'une requête se donnent dans un tableau".to_string()),
    }
}

fn row_value(row: Row) -> Value {
    let items: Vec<_> = row
        .into_iter()
        .map(|(name, value)| (Key::Str(Text::trusted(name)), value))
        .collect();
    array_from(&items)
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
        for (name, _, _) in NAMES {
            assert!(
                source.contains(&format!("(\"{name}\", [")),
                "`{name}` est déclarée mais pas implémentée"
            );
        }
    }
}
