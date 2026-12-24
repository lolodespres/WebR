//! Ce que le moteur attend d'une base de données. Il ne connaît aucune base en particulier :
//! SQLite est dans `webru-sqlite`, une autre base n'aurait qu'à fournir ce trait.

use crate::array::Key;
use crate::request::Data;

/// Une ligne de résultat : nom de colonne et valeur. Les textes doivent être
/// [`crate::Text::untrusted`] : ils viennent souvent d'un visiteur.
pub type Row = Vec<(String, Data)>;

/// Les valeurs d'une requête, transmises **à part** du SQL : clés entières pour les `?`, clés
/// texte pour les `:nom`.
pub type Params = Vec<(Key, Data)>;

/// Ce qu'a fait une écriture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    pub rows: i64,
    /// Identifiant de la dernière ligne ajoutée.
    pub last_id: i64,
}

/// Un script = une transaction : [`Database::commit`] n'est appelé que si le script réussit. Une
/// base abandonnée sans `commit` doit annuler toutes ses écritures.
pub trait Database: Send {
    fn query(&mut self, sql: &str, params: Params) -> Result<Vec<Row>, String>;
    fn execute(&mut self, sql: &str, params: Params) -> Result<Change, String>;
    /// Applique les étapes que la base n'a pas encore reçues.
    fn migrate(&mut self, steps: &[String]) -> Result<(), String>;
    fn commit(&mut self) -> Result<(), String>;
}

/// Pour exécuter un script sans base de données.
pub struct NoDatabase;

impl NoDatabase {
    fn refuse<T>() -> Result<T, String> {
        Err("aucune base de données disponible ici".to_string())
    }
}

impl Database for NoDatabase {
    fn query(&mut self, _: &str, _: Params) -> Result<Vec<Row>, String> {
        Self::refuse()
    }

    fn execute(&mut self, _: &str, _: Params) -> Result<Change, String> {
        Self::refuse()
    }

    fn migrate(&mut self, _: &[String]) -> Result<(), String> {
        Self::refuse()
    }

    fn commit(&mut self) -> Result<(), String> {
        Ok(())
    }
}
