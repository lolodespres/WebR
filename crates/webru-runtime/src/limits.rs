//! `rate_limit` : compter les tentatives. Les compteurs restent en mémoire : écrire sur le disque à
//! chaque essai aiderait l'attaquant à saturer le serveur.

use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Au-delà, les compteurs les plus proches de leur fin sont oubliés.
const MAX_COUNTERS: usize = 500_000;

static LIMITS: LazyLock<Mutex<Limits>> = LazyLock::new(|| Mutex::new(Limits::new(MAX_COUNTERS)));

/// Compte une tentative pour `key`. `false` : plus de `max` tentatives pendant `period`.
pub fn allow(key: &str, max: u64, period: Duration) -> bool {
    LIMITS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .allow(key, max, period, Instant::now())
}

struct Counter {
    end: Instant,
    attempts: u64,
}

struct Limits {
    /// La clé est réduite à un nombre : un nom d'un mégaoctet ne coûte pas plus cher.
    counters: HashMap<u64, Counter>,
    hasher: RandomState,
    capacity: usize,
    /// Taille à partir de laquelle faire le ménage.
    next_purge: usize,
}

impl Limits {
    fn new(capacity: usize) -> Self {
        Limits {
            counters: HashMap::new(),
            hasher: RandomState::new(),
            capacity,
            next_purge: 1024.min(capacity),
        }
    }

    fn allow(&mut self, key: &str, max: u64, period: Duration, now: Instant) -> bool {
        if self.counters.len() >= self.next_purge {
            self.purge(now);
        }
        let new = Counter {
            end: now + period,
            attempts: 0,
        };
        let counter = self
            .counters
            .entry(self.hasher.hash_one(key))
            .or_insert(new);
        if counter.end <= now {
            counter.end = now + period;
            counter.attempts = 0;
        }
        counter.attempts += 1;
        counter.attempts <= max
    }

    fn purge(&mut self, now: Instant) {
        self.counters.retain(|_, counter| counter.end > now);
        if self.counters.len() >= self.capacity {
            let mut ends: Vec<Instant> = self.counters.values().map(|c| c.end).collect();
            ends.sort_unstable();
            let middle = ends[ends.len() / 2];
            self.counters.retain(|_, counter| counter.end > middle);
        }
        self.next_purge = (self.counters.len() * 2).clamp(1024.min(self.capacity), self.capacity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    #[test]
    fn limite_puis_nouvelle_periode() {
        let mut limits = Limits::new(100);
        let now = Instant::now();
        let results: Vec<bool> = (0..4).map(|_| limits.allow("a", 3, MINUTE, now)).collect();
        assert_eq!(results, [true, true, true, false]);
        assert!(limits.allow("b", 3, MINUTE, now));
        assert!(!limits.allow("a", 3, MINUTE, now + MINUTE / 2));
        assert!(limits.allow("a", 3, MINUTE, now + MINUTE));
    }

    #[test]
    fn limite_memoire_bornee() {
        let mut limits = Limits::new(100);
        let now = Instant::now();
        for i in 0..10_000u32 {
            limits.allow(
                &i.to_string(),
                1,
                MINUTE,
                now + Duration::from_millis(i.into()),
            );
            assert!(limits.counters.len() <= 100);
        }
    }
}
