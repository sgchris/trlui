//! How AI Sessions stops its work while quitting.

use std::future::Future;

pub fn refuse_while_quitting(quitting: bool) -> Result<(), String> {
    if quitting {
        Err("Trlui is quitting".into())
    } else {
        Ok(())
    }
}

/// Stops a [`cancellable`] future. Dropping it cancels without waiting.
pub struct Cancel {
    stop: smol::channel::Sender<()>,
    done: smol::channel::Receiver<()>,
}

impl Cancel {
    /// Cancel now; the returned future resolves once the work has been dropped.
    pub fn cancel(self) -> impl Future<Output = ()> + Send + 'static {
        let Self { stop, done } = self;
        drop(stop);
        async move {
            let _ = done.recv().await;
        }
    }
}

/// `work`, abandoned (and dropped) with `None` once the [`Cancel`] is used.
pub fn cancellable<T>(work: impl Future<Output = T>) -> (Cancel, impl Future<Output = Option<T>>) {
    let (stop, stopped) = smol::channel::bounded::<()>(1);
    let (finished, done) = smol::channel::bounded::<()>(1);
    let run = async move {
        let out = smol::future::or(
            async {
                let _ = stopped.recv().await;
                None
            },
            async { Some(work.await) },
        )
        .await;
        // Closed only after the statement above has dropped `work`.
        drop(finished);
        out
    };
    (Cancel { stop, done }, run)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn cancel_resolves_only_after_the_work_is_dropped() {
        struct Slow(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Slow {
            fn drop(&mut self) {
                // Stands in for the kill that dropping a spawn performs.
                std::thread::sleep(ms(100));
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let killed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let guard = Slow(killed.clone());
        let (cancel, work) = cancellable(async move {
            let _guard = guard;
            std::future::pending::<()>().await
        });
        let task = smol::spawn(work);
        smol::block_on(cancel.cancel());
        assert!(killed.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(smol::block_on(task), None);
    }

    #[test]
    fn nothing_new_opens_while_quitting() {
        assert_eq!(refuse_while_quitting(false), Ok(()));
        assert_eq!(refuse_while_quitting(true), Err("Trlui is quitting".to_string()));
    }
}
