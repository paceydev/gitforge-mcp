//! Keeps what was read for a few seconds, so several tabs, or one that asks
//! often, cost the forge one read.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Mutex;

/// Entries kept; beyond this, those out of date go.
const MAX_ENTRIES: usize = 200;

struct Kept<T> {
    until: Instant,
    value: T,
}

type Slot<T> = Arc<Mutex<Option<Kept<T>>>>;

pub struct Replies<T> {
    slots: Mutex<HashMap<String, Slot<T>>>,
}

impl<T: Clone> Replies<T> {
    pub fn new() -> Self {
        Replies {
            slots: Mutex::new(HashMap::new()),
        }
    }

    /// What is kept under `key`, or what `read` returns, kept as long as it
    /// says. Callers asking for the same key wait for one read.
    pub async fn get<F>(&self, key: String, read: impl FnOnce() -> F) -> T
    where
        F: Future<Output = (T, Duration)>,
    {
        let slot = self.slot(key).await;
        let mut kept = slot.lock().await;
        if let Some(found) = kept.as_ref().filter(|k| k.until > Instant::now()) {
            return found.value.clone();
        }
        let (value, keep_for) = read().await;
        *kept = Some(Kept {
            until: Instant::now() + keep_for,
            value: value.clone(),
        });
        value
    }

    async fn slot(&self, key: String) -> Slot<T> {
        let mut slots = self.slots.lock().await;
        if slots.len() >= MAX_ENTRIES && !slots.contains_key(&key) {
            // One being read is locked, and stays.
            slots.retain(|_, slot| match slot.try_lock() {
                Ok(kept) => kept.as_ref().is_some_and(|k| k.until > Instant::now()),
                Err(_) => true,
            });
        }
        // A burst of unique requests can fill the cache with unexpired
        // entries. Serve the overflow without retaining additional slots.
        if slots.len() >= MAX_ENTRIES && !slots.contains_key(&key) {
            return Slot::default();
        }
        slots.entry(key).or_default().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn one_read_serves_everyone_until_it_is_old() {
        let replies = Replies::new();
        let count = AtomicUsize::new(0);
        let reads = &count;
        let ask = |keep: Duration| {
            replies.get("a".into(), move || async move {
                tokio::time::sleep(Duration::from_millis(20)).await;
                (reads.fetch_add(1, Ordering::SeqCst), keep)
            })
        };
        let long = Duration::from_secs(60);
        let (a, b) = tokio::join!(ask(long), ask(long));
        assert_eq!((a, b, reads.load(Ordering::SeqCst)), (0, 0, 1));

        let replies = Replies::new();
        for expected in 0..2 {
            let found = replies
                .get("b".into(), || async { (expected, Duration::ZERO) })
                .await;
            assert_eq!(found, expected);
        }
    }

    #[tokio::test]
    async fn fresh_entries_cannot_grow_the_cache_without_bound() {
        let replies = Replies::new();
        for n in 0..MAX_ENTRIES + 1 {
            assert_eq!(
                replies
                    .get(n.to_string(), || async { (n, Duration::from_secs(60)) })
                    .await,
                n
            );
        }
        assert_eq!(replies.slots.lock().await.len(), MAX_ENTRIES);
    }

    #[tokio::test]
    async fn old_entries_make_room() {
        let replies = Replies::new();
        for n in 0..MAX_ENTRIES * 2 {
            replies
                .get(n.to_string(), || async { (n, Duration::ZERO) })
                .await;
        }
        assert!(replies.slots.lock().await.len() <= MAX_ENTRIES);
    }
}
