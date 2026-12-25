//! `HEAD` file watcher with per-worktree debounce (Spec §5.6).

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use notify::{EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use smol::Timer;
use smol::channel::{Receiver, Sender};
use trlui_core::ids::{ProjectId, WorktreeId};

pub type WatchKey = (ProjectId, WorktreeId);

pub const HEAD_DEBOUNCE: Duration = Duration::from_millis(200);

/// True iff the event touches a file named exactly `HEAD`.
pub fn is_head_event(event: &notify::Event) -> bool {
    !matches!(event.kind, EventKind::Access(_))
        && event
            .paths
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == "HEAD"))
}

pub struct HeadWatcherManager {
    tx: Sender<WatchKey>,
    watchers: HashMap<WatchKey, RecommendedWatcher>,
}

impl HeadWatcherManager {
    /// The receiver yields raw (undebounced) keys.
    pub fn new() -> (Self, Receiver<WatchKey>) {
        let (tx, rx) = smol::channel::unbounded();
        (
            Self {
                tx,
                watchers: HashMap::new(),
            },
            rx,
        )
    }

    /// Watches the parent dir of `head_file`; replaces an existing watcher for `key`.
    pub fn watch(&mut self, key: WatchKey, head_file: &Path) -> notify::Result<()> {
        let dir = head_file
            .parent()
            .ok_or_else(|| notify::Error::generic("HEAD path has no parent"))?;
        let tx = self.tx.clone();
        let k = key.clone();
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res
                && is_head_event(&ev)
            {
                let _ = tx.try_send(k.clone());
            }
        })?;
        watcher.watch(dir, RecursiveMode::NonRecursive)?;
        self.watchers.insert(key, watcher);
        Ok(())
    }

    pub fn unwatch(&mut self, key: &WatchKey) {
        self.watchers.remove(key);
    }

    pub fn unwatch_project(&mut self, pid: &ProjectId) {
        self.watchers.retain(|(p, _), _| p != pid);
    }

    pub fn clear(&mut self) {
        self.watchers.clear();
    }

    pub fn is_watching(&self, key: &WatchKey) -> bool {
        self.watchers.contains_key(key)
    }
}

/// Coalesces bursts: each raw key resets its deadline; a key is emitted once its
/// window passes quietly. Returns when `raw` closes and everything is drained.
pub async fn debounce_keys(raw: Receiver<WatchKey>, out: Sender<WatchKey>, window: Duration) {
    let mut pending: HashMap<WatchKey, Instant> = HashMap::new();
    let mut closed = false;
    loop {
        if closed && pending.is_empty() {
            return;
        }
        let earliest = pending.values().min().copied();
        let event = if closed {
            None
        } else if let Some(at) = earliest {
            smol::future::or(async { Some(raw.recv().await) }, async {
                Timer::at(at).await;
                None
            })
            .await
        } else {
            Some(raw.recv().await)
        };
        match event {
            Some(Ok(key)) => {
                pending.insert(key, Instant::now() + window);
            }
            Some(Err(_)) => closed = true,
            None => {
                if closed {
                    if let Some(at) = earliest {
                        Timer::at(at).await;
                    }
                }
            }
        }
        let now = Instant::now();
        let due: Vec<WatchKey> = pending
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for k in due {
            pending.remove(&k);
            if out.send(k).await.is_err() {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn key(n: u8) -> WatchKey {
        thread_local! {
            static IDS: (ProjectId, WorktreeId, WorktreeId) =
                (ProjectId::new(), WorktreeId::new(), WorktreeId::new());
        }
        IDS.with(|(p, a, b)| (p.clone(), if n == 0 { a.clone() } else { b.clone() }))
    }

    fn ev(path: &str) -> notify::Event {
        notify::Event::new(EventKind::Modify(notify::event::ModifyKind::Any)).add_path(path.into())
    }

    #[test]
    fn is_head_event_matches_exact_name_only() {
        assert!(is_head_event(&ev("/r/.git/worktrees/x/HEAD")));
        assert!(!is_head_event(&ev("/r/.git/ORIG_HEAD")));
        assert!(!is_head_event(&ev("/r/.git/HEAD.lock")));
        assert!(!is_head_event(&ev("/r/.git/FETCH_HEAD")));
    }

    #[test]
    fn debounce_coalesces_burst_per_key() {
        smol::block_on(async {
            let (rtx, rrx) = smol::channel::unbounded();
            let (otx, orx) = smol::channel::unbounded();
            let task = smol::spawn(debounce_keys(rrx, otx, Duration::from_millis(200)));
            let t0 = Instant::now();
            for _ in 0..5 {
                rtx.send(key(0)).await.unwrap();
                Timer::after(Duration::from_millis(30)).await;
            }
            rtx.send(key(1)).await.unwrap();
            let first = orx.recv().await.unwrap();
            let second = orx.recv().await.unwrap();
            assert!(t0.elapsed() >= Duration::from_millis(320));
            assert_eq!(HashSet::from([first, second]), HashSet::from([key(0), key(1)]));
            drop(rtx);
            task.await;
            assert!(orx.try_recv().is_err());
        });
    }

    #[test]
    fn watcher_emits_once_after_atomic_rename_burst() {
        let dir = tempfile::tempdir().unwrap();
        let head = dir.path().join("HEAD");
        std::fs::write(&head, "ref: refs/heads/main\n").unwrap();
        let (mut mgr, raw) = HeadWatcherManager::new();
        let (otx, orx) = smol::channel::unbounded();
        mgr.watch(key(0), &head).unwrap();
        assert!(mgr.is_watching(&key(0)));
        std::thread::spawn(move || smol::block_on(debounce_keys(raw, otx, HEAD_DEBOUNCE)));
        smol::block_on(async {
            for _ in 0..3 {
                let lock = dir.path().join("HEAD.lock");
                std::fs::write(&lock, "ref: refs/heads/x\n").unwrap();
                std::fs::rename(&lock, &head).unwrap();
                Timer::after(Duration::from_millis(20)).await;
            }
            let got = smol::future::or(async { orx.recv().await.ok() }, async {
                Timer::after(Duration::from_secs(2)).await;
                None
            })
            .await;
            assert_eq!(got, Some(key(0)));
            let extra = smol::future::or(async { orx.recv().await.ok() }, async {
                Timer::after(Duration::from_millis(500)).await;
                None
            })
            .await;
            assert_eq!(extra, None);
            std::fs::write(dir.path().join("ORIG_HEAD"), "abc").unwrap();
            let extra = smol::future::or(async { orx.recv().await.ok() }, async {
                Timer::after(Duration::from_millis(500)).await;
                None
            })
            .await;
            assert_eq!(extra, None);
        });
    }
}
