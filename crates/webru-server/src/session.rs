//! Les sessions : où elles sont conservées, et leur identifiant.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use blake2::digest::consts::U32;
use blake2::{Blake2b, Digest};
use webru_runtime::SessionData;
use webru_sqlite::rusqlite::{Connection, OptionalExtension, params};
use webru_sqlite::{explain, open_private};

type Blake2b256 = Blake2b<U32>;

/// Une session inutilisée pendant cette durée est oubliée.
const LIFETIME: Duration = Duration::from_secs(2 * 60 * 60);
const PURGE_INTERVAL: Duration = Duration::from_secs(60);

/// Un endroit où conserver les sessions : mémoire, SQLite, ou une autre solution (Redis…) qui
/// n'aurait qu'à fournir ces trois méthodes.
pub trait SessionStore: Send + Sync + 'static {
    /// `Ok(None)` : session inconnue ou expirée.
    fn load(&self, id: &str) -> Result<Option<SessionData>, String>;
    fn save(&self, id: &str, data: SessionData) -> Result<(), String>;
    fn delete(&self, id: &str) -> Result<(), String>;
}

/// Sessions en mémoire : perdues à l'arrêt du serveur.
pub struct MemoryStore {
    sessions: Mutex<HashMap<String, (Instant, SessionData)>>,
    last_purge: Mutex<Instant>,
}

impl Default for MemoryStore {
    fn default() -> Self {
        MemoryStore {
            sessions: Mutex::default(),
            last_purge: Mutex::new(Instant::now()),
        }
    }
}

/// Sessions dans un fichier SQLite : elles survivent à un redémarrage du serveur.
pub struct SqliteStore {
    connection: Mutex<Connection>,
    last_purge: Mutex<Instant>,
}

/// Format des données enregistrées. À augmenter si [`SessionData`] change : les sessions d'un autre
/// format sont ignorées, le visiteur se reconnecte.
const FORMAT: i64 = 1;

/// Une session lue est marquée « utilisée » au plus une fois par minute, pour éviter une écriture
/// à chaque page.
const TOUCH_INTERVAL: i64 = 60;

impl SqliteStore {
    pub fn open(path: &Path) -> Result<Self, String> {
        let connection = open_private(path)?;
        connection
            .execute_batch(
                "PRAGMA synchronous = NORMAL;
                CREATE TABLE IF NOT EXISTS sessions (
                    id BLOB PRIMARY KEY,
                    format INTEGER NOT NULL,
                    last_use INTEGER NOT NULL,
                    data BLOB NOT NULL
                ) STRICT, WITHOUT ROWID;",
            )
            .map_err(explain)?;
        Ok(SqliteStore {
            connection: Mutex::new(connection),
            last_purge: Mutex::new(Instant::now()),
        })
    }
}

/// Seule l'empreinte de l'identifiant est enregistrée : voler le fichier ne permet pas de prendre
/// la place d'un visiteur connecté.
fn fingerprint(id: &str) -> Vec<u8> {
    Blake2b256::digest(id.as_bytes()).to_vec()
}

/// Secondes depuis 1970. `Instant` ne conviendrait pas : il n'a plus de sens après un redémarrage.
fn now() -> i64 {
    let elapsed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default();
    i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX)
}

fn oldest() -> i64 {
    now() - i64::try_from(LIFETIME.as_secs()).unwrap_or(0)
}

impl SessionStore for SqliteStore {
    fn load(&self, id: &str) -> Result<Option<SessionData>, String> {
        let id = fingerprint(id);
        let connection = lock(&self.connection);
        let found: Option<(i64, Vec<u8>)> = connection
            .query_row(
                "SELECT last_use, data FROM sessions WHERE id = ? AND format = ? AND last_use > ?",
                params![id, FORMAT, oldest()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(explain)?;
        let Some((last_use, data)) = found else {
            return Ok(None);
        };
        if now() - last_use > TOUCH_INTERVAL {
            connection
                .execute(
                    "UPDATE sessions SET last_use = ? WHERE id = ?",
                    params![now(), id],
                )
                .map_err(explain)?;
        }
        Ok(postcard::from_bytes(&data).ok())
    }

    fn save(&self, id: &str, data: SessionData) -> Result<(), String> {
        let data = postcard::to_stdvec(&data).map_err(|err| format!("session : {err}"))?;
        let connection = lock(&self.connection);
        // Le `WHERE` évite une écriture sur le disque quand rien n'a changé.
        connection
            .execute(
                "INSERT INTO sessions (id, format, last_use, data) VALUES (?1, ?2, ?3, ?4)
                ON CONFLICT (id) DO UPDATE SET format = ?2, last_use = ?3, data = ?4
                WHERE data != ?4 OR format != ?2",
                params![fingerprint(id), FORMAT, now(), data],
            )
            .map_err(explain)?;
        let mut last_purge = lock(&self.last_purge);
        if last_purge.elapsed() > PURGE_INTERVAL {
            *last_purge = Instant::now();
            connection
                .execute("DELETE FROM sessions WHERE last_use <= ?", [oldest()])
                .map_err(explain)?;
        }
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        lock(&self.connection)
            .execute("DELETE FROM sessions WHERE id = ?", [fingerprint(id)])
            .map_err(explain)?;
        Ok(())
    }
}

/// Un `Mutex` est « empoisonné » si un thread a paniqué en le tenant. Nos données restent
/// cohérentes dans ce cas : on continue au lieu de bloquer tous les visiteurs.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SessionStore for MemoryStore {
    fn load(&self, id: &str) -> Result<Option<SessionData>, String> {
        let mut sessions = lock(&self.sessions);
        let Some((last_use, data)) = sessions.get_mut(id) else {
            return Ok(None);
        };
        if last_use.elapsed() > LIFETIME {
            return Ok(None);
        }
        *last_use = Instant::now();
        Ok(Some(data.clone()))
    }

    fn save(&self, id: &str, data: SessionData) -> Result<(), String> {
        let mut sessions = lock(&self.sessions);
        let mut last_purge = lock(&self.last_purge);
        if last_purge.elapsed() > PURGE_INTERVAL {
            *last_purge = Instant::now();
            sessions.retain(|_, (last_use, _)| last_use.elapsed() <= LIFETIME);
        }
        sessions.insert(id.to_string(), (Instant::now(), data));
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), String> {
        lock(&self.sessions).remove(id);
        Ok(())
    }
}

/// Un identifiant impossible à deviner : 256 bits de hasard fournis par le système. Même un
/// ordinateur quantique (qui divise au mieux par deux la taille effective) n'y changerait rien.
pub fn new_id() -> Result<String, String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| format!("hasard indisponible : {err}"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn is_valid_id(id: &str) -> bool {
    id.len() == 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Un verrou par session : deux requêtes simultanées du même visiteur passent l'une après
/// l'autre, sinon la seconde effacerait les changements de la première.
#[derive(Default)]
pub struct SessionLocks(Mutex<HashMap<String, Arc<Mutex<()>>>>);

impl SessionLocks {
    pub fn with<T>(&self, id: Option<&str>, action: impl FnOnce() -> T) -> T {
        let Some(id) = id else {
            return action();
        };
        let session = lock(&self.0).entry(id.to_string()).or_default().clone();
        let guard = lock(&session);
        let result = action();
        drop(guard);
        let mut locks = lock(&self.0);
        // Deux références, la table et nous : personne d'autre n'attend.
        if Arc::strong_count(&session) == 2 {
            locks.remove(id);
        }
        result
    }
}
