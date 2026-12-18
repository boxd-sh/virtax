//! A bucket held in memory, answering each request after a latency put in
//! on purpose: what the pool's tests and the engine's suites run on until a
//! client of a real store does. It keeps the conditions as a store that has
//! them does, or ignores them as one that has none.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::objects::{
    Condition, DeleteAnswer, ETag, Failure, Objects, Read, ReadAnswer, WriteAnswer,
};

#[derive(Default)]
pub struct MemoryObjects {
    kept: Mutex<HashMap<String, (bytes::Bytes, ETag)>>,
    writings: AtomicU64,
    /// How long each request takes to be answered.
    pub latency: Duration,
    /// Whether it keeps If-None-Match and If-Match.
    pub ignores_conditions: bool,
    requests: AtomicU64,
}

impl MemoryObjects {
    /// A store that ignores If-None-Match and If-Match, as some do.
    pub fn without_conditions() -> Self {
        Self {
            ignores_conditions: true,
            ..Self::default()
        }
    }

    pub fn with_latency(latency: Duration) -> Self {
        Self {
            latency,
            ..Self::default()
        }
    }

    /// The object `key` as kept, if any.
    pub fn get(&self, key: &str) -> Option<bytes::Bytes> {
        self.lock().get(key).map(|(data, _)| data.clone())
    }

    /// Every key kept, in order.
    pub fn keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.lock().keys().cloned().collect();
        keys.sort();
        keys
    }

    /// How many requests it has been asked.
    pub fn requests(&self) -> u64 {
        self.requests.load(Ordering::Relaxed)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, (bytes::Bytes, ETag)>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Answers `answer` after the latency, never before the request is
    /// made and never past its deadline.
    fn later(&self, by: Instant, answer: impl FnOnce(bool) + Send + 'static) {
        self.requests.fetch_add(1, Ordering::Relaxed);
        let latency = self.latency;
        if latency.is_zero() {
            answer(Instant::now() <= by);
            return;
        }
        std::thread::spawn(move || {
            let due = Instant::now() + latency;
            std::thread::sleep(latency);
            answer(due <= by);
        });
    }
}

impl Objects for MemoryObjects {
    fn read(&self, key: &str, from: u64, mut into: Vec<u8>, by: Instant, done: ReadAnswer) {
        let found = self.get(key);
        self.later(by, move |in_time| {
            if !in_time {
                return done(Err(Failure::Late));
            }
            let Some(data) = found else {
                return done(Ok((into, Read::Absent)));
            };
            let from = usize::try_from(from).unwrap_or(usize::MAX).min(data.len());
            let got = (data.len() - from).min(into.len());
            into[..got].copy_from_slice(&data[from..from + got]);
            done(Ok((into, Read::Bytes(got))));
        });
    }

    fn write(
        &self,
        key: &str,
        data: bytes::Bytes,
        condition: Condition,
        by: Instant,
        done: WriteAnswer,
    ) {
        let written = {
            let mut kept = self.lock();
            let held = kept.get(key).map(|(_, etag)| etag.clone());
            let allowed = self.ignores_conditions
                || match (&condition, &held) {
                    (Condition::Always, _) => true,
                    (Condition::IfAbsent, held) => held.is_none(),
                    (Condition::IfMatch(wanted), Some(held)) => wanted == held,
                    (Condition::IfMatch(_), None) => false,
                };
            allowed.then(|| {
                let etag = ETag(format!(
                    "\"{}\"",
                    self.writings.fetch_add(1, Ordering::Relaxed)
                ));
                kept.insert(key.to_owned(), (data, etag.clone()));
                etag
            })
        };
        self.later(by, move |in_time| {
            done(match (written, in_time) {
                (Some(etag), true) => Ok(etag),
                (None, true) => Err(Failure::Refused),
                (_, false) => Err(Failure::Late),
            });
        });
    }

    fn delete(&self, key: &str, by: Instant, done: DeleteAnswer) {
        self.lock().remove(key);
        self.later(by, move |in_time| {
            done(match in_time {
                true => Ok(()),
                false => Err(Failure::Late),
            });
        });
    }
}

/// So that one store can serve several pool volumes and be looked at from a
/// test that holds it.
impl Objects for Arc<MemoryObjects> {
    fn read(&self, key: &str, from: u64, into: Vec<u8>, by: Instant, done: ReadAnswer) {
        (**self).read(key, from, into, by, done);
    }

    fn write(
        &self,
        key: &str,
        data: bytes::Bytes,
        condition: Condition,
        by: Instant,
        done: WriteAnswer,
    ) {
        (**self).write(key, data, condition, by, done);
    }

    fn delete(&self, key: &str, by: Instant, done: DeleteAnswer) {
        (**self).delete(key, by, done);
    }
}
