//! Le tableau associatif : des paires clé/valeur qui gardent leur ordre d'insertion.

use std::collections::HashMap;
use std::fmt;

use crate::value::Value;

/// Contrairement à PHP, `1` et `'1'` sont deux clés différentes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Int(i64),
    Str(String),
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Key::Int(value) => write!(f, "{value}"),
            Key::Str(value) => write!(f, "'{value}'"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Array {
    /// Les paires, dans l'ordre d'insertion.
    entries: Vec<(Key, Value)>,
    /// Pour chaque clé, sa place dans `entries`.
    positions: HashMap<Key, usize>,
    /// Prochaine clé d'un ajout `[]` ; `None` si `i64::MAX` est déjà pris.
    next: Option<i64>,
}

impl Array {
    pub fn new() -> Self {
        Array {
            next: Some(0),
            ..Array::default()
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn entries(&self) -> &[(Key, Value)] {
        &self.entries
    }

    pub fn get(&self, key: &Key) -> Option<&Value> {
        let position = *self.positions.get(key)?;
        Some(&self.entries[position].1)
    }

    pub fn get_mut(&mut self, key: &Key) -> Option<&mut Value> {
        let position = *self.positions.get(key)?;
        Some(&mut self.entries[position].1)
    }

    /// Ajoute la clé, ou remplace sa valeur sans changer sa place.
    pub fn insert(&mut self, key: Key, value: Value) {
        if let Some(current) = self.get_mut(&key) {
            *current = value;
            return;
        }
        if let (Key::Int(index), Some(next)) = (&key, self.next)
            && *index >= next
        {
            self.next = index.checked_add(1);
        }
        self.positions.insert(key.clone(), self.entries.len());
        self.entries.push((key, value));
    }

    /// Ajoute en fin de tableau. `false` s'il n'y a plus de clé entière disponible.
    #[must_use]
    pub fn push(&mut self, value: Value) -> bool {
        let Some(next) = self.next else {
            return false;
        };
        self.insert(Key::Int(next), value);
        true
    }
}

/// Construit une liste (clés 0, 1, 2…). Permet `.collect::<Array>()`.
impl FromIterator<Value> for Array {
    fn from_iter<I: IntoIterator<Item = Value>>(values: I) -> Self {
        let mut array = Array::new();
        for (index, value) in (0..).zip(values) {
            array.insert(Key::Int(index), value);
        }
        array
    }
}
