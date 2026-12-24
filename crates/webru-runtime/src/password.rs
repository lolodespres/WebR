//! Mots de passe : Argon2id, avec les réglages recommandés par sa bibliothèque.

use std::sync::{Condvar, Mutex, PoisonError};

use argon2::Argon2;
use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher, PasswordVerifier};

/// Chaque calcul occupe exprès 19 Mo de mémoire. Sans cette limite, des centaines de tentatives de
/// connexion simultanées satureraient le serveur.
const MAX_PARALLEL: usize = 4;

static RUNNING: Mutex<usize> = Mutex::new(0);
static FINISHED: Condvar = Condvar::new();

fn limited<T>(action: impl FnOnce() -> T) -> T {
    let running = RUNNING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut running = FINISHED
        .wait_while(running, |running| *running >= MAX_PARALLEL)
        .unwrap_or_else(PoisonError::into_inner);
    *running += 1;
    drop(running);
    let result = action();
    *RUNNING.lock().unwrap_or_else(PoisonError::into_inner) -= 1;
    FINISHED.notify_one();
    result
}

/// Le résultat contient l'algorithme, ses réglages et un sel aléatoire : on pourra en changer
/// plus tard sans invalider les anciens.
pub fn hash(password: &str) -> Result<String, String> {
    limited(|| Argon2::default().hash_password(password.as_bytes()))
        .map(|hash| hash.to_string())
        .map_err(|err| format!("`password_hash` : {err}"))
}

pub fn verify(password: &str, hash: &str) -> Result<bool, String> {
    let hash = PasswordHash::new(hash).map_err(|_| {
        "`password_verify` : ce n'est pas un résultat de `password_hash`".to_string()
    })?;
    Ok(limited(|| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    }))
}

/// Compte inconnu : faire le même travail pour rien. Répondre plus vite révélerait à un
/// attaquant quels comptes existent.
pub fn verify_nothing(password: &str) -> Result<bool, String> {
    hash(password).map(|_| false)
}
