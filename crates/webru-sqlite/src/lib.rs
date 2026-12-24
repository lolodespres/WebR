//! # webru-sqlite
//!
//! La base de données par défaut : un simple fichier, créé à la première utilisation.

use std::fs::{DirBuilder, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{Connection, ErrorCode, Statement};
use webru_runtime::{Change, Data, Database, Key, Params, Row, Text};

/// Attente maximale quand un autre visiteur est en train d'écrire.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// Le moteur gère lui-même la transaction et le fichier.
const FORBIDDEN: [&str; 10] = [
    "BEGIN",
    "COMMIT",
    "END",
    "ROLLBACK",
    "SAVEPOINT",
    "RELEASE",
    "ATTACH",
    "DETACH",
    "PRAGMA",
    "VACUUM",
];

/// Pour les données internes du moteur (sessions).
pub use rusqlite;

/// Ouvre un fichier SQLite, en créant au besoin son dossier. Les deux sont réservés à l'utilisateur
/// courant.
pub fn open_private(path: &Path) -> Result<Connection, String> {
    if let Some(folder) = path.parent().filter(|f| !f.as_os_str().is_empty()) {
        let mut builder = DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder
            .create(folder)
            .map_err(|err| format!("{} : {err}", folder.display()))?;
    }
    // Créer le fichier avant SQLite, pour choisir ses droits. Ses fichiers annexes les reprennent.
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options
        .open(path)
        .map_err(|err| format!("{} : {err}", path.display()))?;
    let connection =
        Connection::open(path).map_err(|err| format!("{} : {}", path.display(), explain(err)))?;
    connection.busy_timeout(BUSY_TIMEOUT).map_err(explain)?;
    // Les lectures ne sont plus bloquées par une écriture. Simple confort : si un autre
    // visiteur est en train de faire ce réglage, on s'en passe.
    let _ = connection.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()));
    Ok(connection)
}

pub struct SqliteDatabase {
    path: PathBuf,
    deadline: Option<Instant>,
    /// Ouverte à la première requête : une page sans base ne crée pas de fichier.
    connection: Option<Connection>,
}

pub fn explain(err: rusqlite::Error) -> String {
    match err.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy) => {
            "base de données occupée par une autre écriture, réessaie".to_string()
        }
        Some(ErrorCode::OperationInterrupted) => "requête trop longue : arrêtée".to_string(),
        _ => format!("base de données : {err}"),
    }
}

impl SqliteDatabase {
    pub fn new(path: impl Into<PathBuf>, time_limit: Option<Duration>) -> Self {
        SqliteDatabase {
            path: path.into(),
            deadline: time_limit.map(|limit| Instant::now() + limit),
            connection: None,
        }
    }

    /// L'emplacement par défaut. Le point rend le dossier invisible pour le serveur web.
    pub fn default_path(folder: &Path) -> PathBuf {
        folder.join(".webru").join("data.sqlite")
    }

    fn connection(&mut self) -> Result<&Connection, String> {
        if self.connection.is_none() {
            self.connection = Some(self.open()?);
        }
        self.connection
            .as_ref()
            .ok_or_else(|| "base de données fermée".to_string())
    }

    fn open(&self) -> Result<Connection, String> {
        let mut connection = open_private(&self.path)?;
        if let Some(deadline) = self.deadline {
            connection
                .progress_handler(10_000, Some(move || Instant::now() > deadline))
                .map_err(explain)?;
        }
        let configure = || {
            connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
            connection.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
            // Sinon SQLite prend `"colonne_mal_ecrite"` pour un texte, sans rien dire.
            connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DML, false)?;
            connection.set_db_config(DbConfig::SQLITE_DBCONFIG_DQS_DDL, false)?;
            connection.pragma_update(None, "foreign_keys", true)?;
            Ok(())
        };
        configure().map_err(explain)?;
        Ok(connection)
    }

    /// Prépare une requête et y place ses valeurs. Ouvre la transaction si elle écrit.
    fn prepare(
        &mut self,
        sql: &str,
        params: Params,
    ) -> Result<(&Connection, Statement<'_>), String> {
        let word: String = sql
            .trim_start()
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .collect();
        if FORBIDDEN.contains(&word.to_ascii_uppercase().as_str()) {
            return Err(format!(
                "`{word}` est interdit : webRu gère la transaction (tout est annulé si le script échoue)"
            ));
        }
        let connection = self.connection()?;
        let mut statement = connection.prepare(sql).map_err(|err| match err {
            rusqlite::Error::MultipleStatement => "une seule instruction SQL à la fois".to_string(),
            err => explain(err),
        })?;
        bind(&mut statement, params)?;
        if !statement.readonly() {
            begin(connection)?;
        }
        Ok((connection, statement))
    }
}

/// `IMMEDIATE` : réserve l'écriture tout de suite, au lieu d'échouer au milieu du script.
fn begin(connection: &Connection) -> Result<(), String> {
    if connection.is_autocommit() {
        connection
            .execute_batch("BEGIN IMMEDIATE")
            .map_err(explain)?;
    }
    Ok(())
}

fn bind(statement: &mut Statement<'_>, params: Params) -> Result<(), String> {
    let expected = statement.parameter_count();
    if params.len() != expected {
        return Err(format!(
            "la requête attend {expected} valeur(s), reçu {}",
            params.len()
        ));
    }
    for (position, (key, value)) in params.into_iter().enumerate() {
        let index = match &key {
            Key::Int(_) => position + 1,
            Key::Str(name) => statement
                .parameter_index(&format!(":{name}"))
                .map_err(explain)?
                .ok_or_else(|| format!("`:{name}` n'est pas dans la requête"))?,
        };
        let value = to_sql(value)?;
        statement
            .raw_bind_parameter(index, value)
            .map_err(explain)?;
    }
    Ok(())
}

fn to_sql(value: Data) -> Result<SqlValue, String> {
    Ok(match value {
        Data::Int(value) => SqlValue::Integer(value),
        Data::Float(value) => SqlValue::Real(value),
        Data::Bool(value) => SqlValue::Integer(value.into()),
        Data::Str(value) => SqlValue::Text(value.to_string()),
        Data::Option(None) => SqlValue::Null,
        Data::Option(Some(value)) => to_sql(*value)?,
        Data::Array(_) => {
            return Err("un tableau ne peut pas être une valeur de requête".to_string());
        }
    })
}

/// Pour chaque colonne : son nom, et si elle peut être vide (`NULL`).
fn columns(connection: &Connection, statement: &Statement<'_>) -> Vec<(String, bool)> {
    statement
        .columns_with_metadata()
        .map(|column| {
            // Une colonne calculée (`COUNT(*)`) n'a pas d'origine : seule sa valeur renseigne.
            let nullable = match (column.table_name(), column.origin_name()) {
                (Some(table), Some(origin)) => connection
                    .column_metadata(column.database_name(), table, origin)
                    .is_ok_and(|(_, _, not_null, primary_key, _)| !not_null && !primary_key),
                _ => false,
            };
            (column.name().to_string(), nullable)
        })
        .collect()
}

fn from_sql(value: ValueRef<'_>, nullable: bool) -> Result<Data, String> {
    let data = match value {
        ValueRef::Null => return Ok(Data::Option(None)),
        ValueRef::Integer(value) => Data::Int(value),
        ValueRef::Real(value) => Data::Float(value),
        ValueRef::Text(bytes) => Data::Str(Text::untrusted(
            std::str::from_utf8(bytes).map_err(|_| "texte mal encodé (UTF-8 attendu)")?,
        )),
        ValueRef::Blob(_) => return Err("les données binaires ne sont pas gérées".to_string()),
    };
    Ok(if nullable {
        Data::Option(Some(Box::new(data)))
    } else {
        data
    })
}

impl Database for SqliteDatabase {
    fn query(&mut self, sql: &str, params: Params) -> Result<Vec<Row>, String> {
        let (connection, mut statement) = self.prepare(sql, params)?;
        if statement.column_count() == 0 {
            return Err("cette requête ne renvoie pas de lignes : `db_execute`".to_string());
        }
        let columns = columns(connection, &statement);
        let mut rows = statement.raw_query();
        let mut result = Vec::new();
        while let Some(row) = rows.next().map_err(explain)? {
            let mut values = Row::new();
            for (index, (name, nullable)) in columns.iter().enumerate() {
                let value = row.get_ref(index).map_err(explain)?;
                let value = from_sql(value, *nullable)
                    .map_err(|err| format!("colonne `{name}` : {err}"))?;
                values.push((name.clone(), value));
            }
            result.push(values);
        }
        Ok(result)
    }

    fn execute(&mut self, sql: &str, params: Params) -> Result<Change, String> {
        let (connection, mut statement) = self.prepare(sql, params)?;
        if statement.column_count() > 0 {
            return Err("cette requête renvoie des lignes : `db_query`".to_string());
        }
        let rows = statement.raw_execute().map_err(explain)?;
        Ok(Change {
            rows: i64::try_from(rows).unwrap_or(i64::MAX),
            last_id: connection.last_insert_rowid(),
        })
    }

    fn migrate(&mut self, steps: &[String]) -> Result<(), String> {
        let connection = self.connection()?;
        let version = || {
            connection
                .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .map_err(explain)
        };
        let target = i64::try_from(steps.len()).unwrap_or(i64::MAX);
        // Cas habituel : rien à faire, et aucun verrou pris.
        if version()? == target {
            return Ok(());
        }
        begin(connection)?;
        // Relire : un autre visiteur a pu faire le travail pendant l'attente.
        let current = version()?;
        if current > target {
            return Err(format!(
                "la base a reçu {current} étapes, le script n'en contient que {target} : `db_migrate` se complète, on n'y enlève rien"
            ));
        }
        for (number, step) in (1..).zip(steps).skip(usize::try_from(current).unwrap_or(0)) {
            connection
                .execute_batch(step)
                .map_err(|err| format!("`db_migrate`, étape {number} : {}", explain(err)))?;
        }
        connection
            .pragma_update(None, "user_version", target)
            .map_err(explain)
    }

    fn commit(&mut self) -> Result<(), String> {
        match &self.connection {
            Some(connection) if !connection.is_autocommit() => {
                connection.execute_batch("COMMIT").map_err(explain)
            }
            _ => Ok(()),
        }
    }
}
