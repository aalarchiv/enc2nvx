// SPDX-License-Identifier: AGPL-3.0-or-later
//! Parallel work on std threads, with results in input order.
//!
//! The output must not depend on the number of threads: every work item is a pure function of
//! its input, a worker takes the next free item, and the results are put back in item order
//! before anything else sees them.  One thread runs everything in the calling thread.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

static THREADS: AtomicUsize = AtomicUsize::new(0);

/// Sets the number of worker threads (0 = one per available CPU).
pub fn set_threads(n: usize) {
    THREADS.store(n, Ordering::Relaxed);
}

/// The number of worker threads in use.
pub fn threads() -> usize {
    match THREADS.load(Ordering::Relaxed) {
        0 => std::thread::available_parallelism().map_or(1, |n| n.get()),
        n => n,
    }
}

/// Runs `worker` on up to `threads()` threads over the items `0..n`.  A worker gets an
/// iterator of the item numbers it is to do (each item goes to exactly one worker) and
/// returns `(item, result)` pairs; the result is the results in item order.  A worker sets
/// up its per-thread state (a GEOS context, caches) once and then pulls items.
pub fn map<R, W>(n: usize, worker: W) -> Vec<R>
where
    R: Send,
    W: Fn(&mut dyn Iterator<Item = usize>) -> Vec<(usize, R)> + Sync,
{
    map_at_most(usize::MAX, n, worker)
}

/// [`map`] on at most `most` threads, for work that needs much memory.
pub fn map_at_most<R, W>(most: usize, n: usize, worker: W) -> Vec<R>
where
    R: Send,
    W: Fn(&mut dyn Iterator<Item = usize>) -> Vec<(usize, R)> + Sync,
{
    let nt = threads().min(most).min(n).max(1);
    let next = AtomicUsize::new(0);
    let pull = || {
        let i = next.fetch_add(1, Ordering::Relaxed);
        (i < n).then_some(i)
    };
    let mut done: Vec<(usize, R)> = if nt == 1 {
        worker(&mut std::iter::from_fn(pull))
    } else {
        std::thread::scope(|s| {
            let hs: Vec<_> = (0..nt)
                .map(|_| s.spawn(|| worker(&mut std::iter::from_fn(pull))))
                .collect();
            hs.into_iter()
                .flat_map(|h| h.join().expect("worker thread panicked"))
                .collect()
        })
    };
    done.sort_unstable_by_key(|(i, _)| *i);
    assert!(
        done.len() == n && done.iter().enumerate().all(|(k, (i, _))| k == *i),
        "every item exactly once"
    );
    done.into_iter().map(|(_, r)| r).collect()
}

/// `map` over owned items: a worker gets `(item number, item)` pairs.
pub fn map_owned<T, R, W>(items: Vec<T>, worker: W) -> Vec<R>
where
    T: Send,
    R: Send,
    W: Fn(&mut dyn Iterator<Item = (usize, T)>) -> Vec<(usize, R)> + Sync,
{
    let slots: Vec<Mutex<Option<T>>> = items.into_iter().map(|t| Mutex::new(Some(t))).collect();
    map(slots.len(), |it| {
        let mut owned = it.map(|i| {
            let t = slots[i].lock().expect("item slot").take();
            (i, t.expect("each item once"))
        });
        worker(&mut owned)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn order_kept_at_any_thread_count() {
        for t in [1, 2, 3, 8] {
            set_threads(t);
            let got = map(100, |it| it.map(|i| (i, i * i)).collect());
            assert_eq!(got, (0..100).map(|i| i * i).collect::<Vec<_>>());
        }
        set_threads(0);
        assert!(map::<usize, _>(0, |it| it.map(|i| (i, i)).collect()).is_empty());
    }
}
