//! Ce qui entre dans un script (la requête) et ce qui en sort (la réponse).

use std::rc::Rc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::array::{Array, Key};
use crate::text::Text;
use crate::value::Value;

/// Une valeur indépendante de l'interpréteur : contrairement à [`Value`] (qui contient des
/// `Rc`), elle peut passer d'un thread à l'autre et être conservée entre deux requêtes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Data {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(Text),
    Array(Vec<(Key, Data)>),
    Option(Option<Box<Data>>),
}

/// Le contenu de `$session`.
pub type SessionData = Vec<(Key, Data)>;

#[derive(Debug, Clone, Default)]
pub struct Request {
    /// `$request['method']`
    pub method: String,
    /// `$request['path']`
    pub path: String,
    /// `$request['ip']` : l'adresse du visiteur.
    pub ip: String,
    /// `$get` : les paramètres de l'URL.
    pub get: Vec<(String, String)>,
    /// `$post` : les champs du formulaire.
    pub post: Vec<(String, String)>,
    /// `$session`
    pub session: SessionData,
    /// La sortie est une page HTML : refuser les textes non échappés venus de l'extérieur.
    pub html: bool,
    /// Durée maximale d'exécution.
    pub time_limit: Option<Duration>,
}

/// Ce que le script a demandé, en plus du texte écrit par `echo`.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    /// Adresse donnée à `redirect(...)`.
    pub location: Option<String>,
    /// `$session` à la fin du script.
    pub session: SessionData,
    /// `session_regenerate()` a été appelée.
    pub regenerate_session: bool,
}

impl Default for Response {
    fn default() -> Self {
        Response {
            status: 200,
            location: None,
            session: Vec::new(),
            regenerate_session: false,
        }
    }
}

impl Request {
    /// Les variables superglobales, dans l'ordre de `webru_parser::ast::SUPERGLOBALS`.
    pub(crate) fn superglobals(&self) -> [Value; 4] {
        let texts = |pairs: &[(String, String)]| {
            let mut array = Array::new();
            for (key, value) in pairs {
                // Les noms des champs aussi sont choisis par le visiteur.
                let value = Value::text(Text::untrusted(value.as_str()));
                array.insert(Key::Str(Text::untrusted(key.as_str())), value);
            }
            Value::array(array)
        };
        let mut request = Array::new();
        for (key, value) in [
            ("method", &self.method),
            ("path", &self.path),
            ("ip", &self.ip),
        ] {
            let value = Value::text(Text::untrusted(value.as_str()));
            request.insert(Key::Str(Text::trusted(key)), value);
        }
        [
            array_from(&self.session),
            texts(&self.get),
            texts(&self.post),
            Value::array(request),
        ]
    }
}

pub(crate) fn array_from(items: &[(Key, Data)]) -> Value {
    let mut array = Array::new();
    for (key, data) in items {
        array.insert(key.clone(), Value::from(data));
    }
    Value::array(array)
}

impl From<&Data> for Value {
    fn from(data: &Data) -> Self {
        match data {
            Data::Int(value) => Value::Int(*value),
            Data::Float(value) => Value::Float(*value),
            Data::Bool(value) => Value::Bool(*value),
            Data::Str(value) => Value::text(value.clone()),
            Data::Array(items) => array_from(items),
            Data::Option(value) => {
                Value::Option(value.as_deref().map(|data| Rc::new(Value::from(data))))
            }
        }
    }
}

/// Le contenu de `$session`, prêt à être conservé.
pub(crate) fn session_data(session: &Value) -> Result<SessionData, String> {
    match to_data(session)? {
        Data::Array(items) => Ok(items),
        _ => Err("`$session` doit rester un tableau".to_string()),
    }
}

pub(crate) fn to_data(value: &Value) -> Result<Data, String> {
    Ok(match value {
        Value::Int(value) => Data::Int(*value),
        Value::Float(value) => Data::Float(*value),
        Value::Bool(value) => Data::Bool(*value),
        Value::Str(value) => Data::Str(value.as_ref().clone()),
        Value::Array(array) => Data::Array(
            array
                .entries()
                .iter()
                .map(|(key, value)| Ok((key.clone(), to_data(value)?)))
                .collect::<Result<_, String>>()?,
        ),
        Value::Option(None) => Data::Option(None),
        Value::Option(Some(value)) => Data::Option(Some(Box::new(to_data(value)?))),
        Value::Function(name) => {
            return Err(format!(
                "une fonction (`{name}`) ne peut être ni conservée ni envoyée à la base"
            ));
        }
    })
}
