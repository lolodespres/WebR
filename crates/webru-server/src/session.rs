//! Les sessions : où elles sont conservées, et leur identifiant.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use webru_runtime::SessionData;

/// Une session inutilisée pendant cette durée est oubliée.
const LIFETIME: Duration = Duration::from_secs(2 * 60 * 60);
const PURGE_INTERVAL: Duration = Duration::from_secs(60);

/// Un endroit où conserver les sessions. En mémoire pour l'instant ; SQLite ou Redis n'auront
/// qu'à fournir ces trois méthodes.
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
