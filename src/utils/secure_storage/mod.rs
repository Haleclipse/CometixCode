//! Maps to: CC `utils/secureStorage/index.ts`.
//!
//! The source `types.ts` file is generated/insufficient, so Rust does not claim
//! to port it. `SecureStorageBackend` and `SecureStorageUpdate` are narrow
//! internal carriers inferred only from the complete `index.ts`,
//! `fallbackStorage.ts`, `macOsKeychainStorage.ts`, and `plainTextStorage.ts`
//! method bodies.

pub mod fallback_storage;
pub mod keychain_prefetch;
pub mod mac_os_keychain_helpers;
pub mod mac_os_keychain_storage;
pub mod plain_text_storage;

pub(crate) type SecureStorageData = serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SecureStorageUpdate {
    pub(crate) success: bool,
    pub(crate) warning: Option<String>,
}

pub(crate) trait SecureStorageBackend: Send + Sync {
    fn name(&self) -> &str;
    fn read(&self) -> Option<SecureStorageData>;
    /// CC `readAsync`: the same value without blocking on a subprocess or a
    /// file read.
    fn read_async(&self) -> futures::future::BoxFuture<'_, Option<SecureStorageData>>;
    fn update(&self, data: &SecureStorageData) -> anyhow::Result<SecureStorageUpdate>;
    fn delete(&self) -> anyhow::Result<bool>;
}

/// Maps to: CC `utils/secureStorage/index.ts:9-19` `getSecureStorage`.
pub(crate) fn get_secure_storage() -> Box<dyn SecureStorageBackend> {
    #[cfg(target_os = "macos")]
    {
        return Box::new(fallback_storage::create_fallback_storage(
            Box::new(mac_os_keychain_storage::MacOsKeychainStorage),
            Box::new(plain_text_storage::PlainTextStorage),
        ));
    }

    #[cfg(not(target_os = "macos"))]
    {
        Box::new(plain_text_storage::PlainTextStorage)
    }
}

/// Rust-only (PORTING.md A7): every CC writer of the store reads it, changes
/// its own part and writes the whole object back in one synchronous section
/// of a single-threaded process — `services/mcp/auth.ts`, `xaaIdpLogin.ts`,
/// `utils/auth.ts` `saveOAuthTokensIfNeeded`, `pluginOptionsStorage.ts`,
/// `mcpbHandler.ts` — so two writes of one process never interleave. The
/// port writes from several threads (the process runtime's workers, query
/// actors, the UI): two writers reading the same object would each write it
/// back with only their own change, the later one putting back what the
/// earlier one had just replaced — a refresh token it had rotated, which the
/// server no longer accepts. Each such section, and logout's delete, holds
/// [`enter_store_section`]'s guard from its read to its write; the guard is
/// never held across an `await` (it is not `Send`), as CC's section has none.
/// A section entered again on the thread holding it does not wait.
static STORE_SECTION: std::sync::Mutex<()> = std::sync::Mutex::new(());

thread_local! {
    static IN_STORE_SECTION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Held for one read-modify-write of the store; clears the thread's flag when
/// dropped, a panic included.
pub(crate) struct StoreSection {
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl Drop for StoreSection {
    fn drop(&mut self) {
        IN_STORE_SECTION.with(|held| held.set(false));
    }
}

/// Starts one read-modify-write of the store (or its delete), with no other
/// thread's in between until the guard drops; `None` when this thread already
/// holds the section. See [`STORE_SECTION`].
pub(crate) fn enter_store_section() -> Option<StoreSection> {
    if IN_STORE_SECTION.with(std::cell::Cell::get) {
        return None;
    }
    #[cfg(test)]
    if let Some(entering) = STORE_SECTION_ENTERING_FOR_TEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
    {
        entering();
    }
    let guard = match STORE_SECTION.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            #[cfg(test)]
            if let Some(waiting) = STORE_SECTION_WAITING_FOR_TEST
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .as_ref()
            {
                let _ = waiting.send(());
            }
            STORE_SECTION
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }
    };
    IN_STORE_SECTION.with(|held| held.set(true));
    Some(StoreSection { _guard: guard })
}

/// Test builds: a write of the store that gets past its refusals outside a
/// store section panics, so a writer whose section is missing, or ends before
/// its write, fails whichever test runs it.
#[cfg(test)]
pub(super) fn assert_in_store_section() {
    assert!(
        IN_STORE_SECTION.with(std::cell::Cell::get),
        "a write of the secure store outside a store section"
    );
}

/// Called as a section starts, before it takes the lock (not when the thread
/// already holds it).
#[cfg(test)]
static STORE_SECTION_ENTERING_FOR_TEST: std::sync::Mutex<Option<Box<dyn FnMut() + Send>>> =
    std::sync::Mutex::new(None);

/// Told when a section starts waiting for another's.
#[cfg(test)]
static STORE_SECTION_WAITING_FOR_TEST: std::sync::Mutex<Option<std::sync::mpsc::Sender<()>>> =
    std::sync::Mutex::new(None);

/// What [`write_while_store_section_held`] saw.
#[cfg(test)]
pub(crate) struct HeldWrite {
    /// The store afterwards.
    pub(crate) store: Option<SecureStorageData>,
    /// How many sections the write entered (nested ones not counted).
    pub(crate) sections: usize,
}

/// Runs `write` on a thread of its own and, as it comes to its `nth` store
/// section (from 1), lets another thread into the section first. That thread
/// reads the store and, once `write` waits for it (or has finished without
/// waiting), writes back what it read with `"held": true` — a writer that
/// had read the same object. A `write` whose section starts before its read
/// keeps both: `held` and its own change. Panics if `write` never came to
/// its `nth` section.
#[cfg(test)]
pub(crate) fn write_while_store_section_held(
    nth: usize,
    write: impl FnOnce() + Send + 'static,
) -> HeldWrite {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, mpsc};
    fn set<T>(slot: &std::sync::Mutex<Option<T>>, value: Option<T>) {
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = value;
    }
    enum ToHolder {
        Enter,
        Release,
    }
    let (to_holder, holder_inbox) = mpsc::channel::<ToHolder>();
    let (inside_sender, inside) = mpsc::channel::<()>();
    let (waiting_sender, waiting) = mpsc::channel::<()>();
    set(
        &STORE_SECTION_WAITING_FOR_TEST,
        Some(waiting_sender.clone()),
    );
    let sections = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&sections);
    let enter = to_holder.clone();
    set(
        &STORE_SECTION_ENTERING_FOR_TEST,
        Some(Box::new(move || {
            if counted.fetch_add(1, Ordering::SeqCst) + 1 == nth {
                enter.send(ToHolder::Enter).unwrap();
                inside.recv().unwrap();
            }
        })),
    );
    let holder = std::thread::spawn(move || {
        if !matches!(holder_inbox.recv(), Ok(ToHolder::Enter)) {
            return false;
        }
        let _guard = STORE_SECTION
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        IN_STORE_SECTION.with(|held| held.set(true));
        let storage = get_secure_storage();
        let mut data = storage.read().unwrap_or_else(|| serde_json::json!({}));
        inside_sender.send(()).unwrap();
        let _ = holder_inbox.recv();
        data["held"] = true.into();
        storage.update(&data).unwrap();
        IN_STORE_SECTION.with(|held| held.set(false));
        true
    });
    let writer = std::thread::spawn(move || {
        let wrote = std::panic::catch_unwind(std::panic::AssertUnwindSafe(write));
        let _ = waiting_sender.send(());
        wrote
    });
    waiting.recv().unwrap();
    let _ = to_holder.send(ToHolder::Release);
    let entered = holder.join().unwrap();
    let wrote = writer.join().unwrap();
    set(&STORE_SECTION_ENTERING_FOR_TEST, None);
    set(&STORE_SECTION_WAITING_FOR_TEST, None);
    if let Err(panic) = wrote {
        std::panic::resume_unwind(panic);
    }
    assert!(entered, "the write never came to its store section {nth}");
    HeldWrite {
        store: get_secure_storage().read(),
        sections: sections.load(Ordering::SeqCst),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::{FakeOAuthServer, TEST_ENV_LOCK};

    #[test]
    fn a_section_entered_again_on_its_thread_does_not_wait() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let outer = enter_store_section();
        assert!(outer.is_some());
        assert!(enter_store_section().is_none());
        drop(outer);
        assert!(enter_store_section().is_some());
    }

    #[test]
    fn a_section_left_by_a_panic_lets_the_next_one_in() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let panicked = std::thread::spawn(|| {
            let _section = enter_store_section();
            panic!("inside the section");
        })
        .join();
        assert!(panicked.is_err());
        assert!(STORE_SECTION.is_poisoned());
        assert!(enter_store_section().is_some());
        STORE_SECTION.clear_poison();
    }

    /// [`write_while_store_section_held`] tells the writes apart: one whose
    /// section starts before its read keeps the other write; one that reads
    /// first writes back what it read over it; one without a section never
    /// lets the other in, and its write fails the section check.
    #[test]
    fn a_write_keeps_the_other_only_when_its_section_comes_before_its_read() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _server = FakeOAuthServer::start();
        let own_change = |section_first: bool| {
            move || {
                let section = section_first.then(enter_store_section);
                let storage = get_secure_storage();
                let mut data = storage.read().unwrap_or_else(|| serde_json::json!({}));
                let _late = (!section_first).then(enter_store_section);
                data["own"] = true.into();
                storage.update(&data).unwrap();
                drop(section);
            }
        };

        let kept = write_while_store_section_held(1, own_change(true));
        let store = kept.store.unwrap();
        assert_eq!(
            (&store["held"], &store["own"]),
            (&true.into(), &true.into())
        );
        assert_eq!(kept.sections, 1);

        {
            let _section = enter_store_section();
            get_secure_storage().delete().unwrap();
        }
        let lost = write_while_store_section_held(1, own_change(false))
            .store
            .unwrap();
        assert_eq!(
            (&lost["held"], &lost["own"]),
            (&serde_json::Value::Null, &true.into())
        );

        let never = std::panic::catch_unwind(|| {
            write_while_store_section_held(1, || {
                get_secure_storage()
                    .update(&serde_json::json!({"own": true}))
                    .unwrap();
            })
        });
        assert!(never.is_err());
    }

    /// The section check: a write of the store outside a section panics.
    #[test]
    fn a_write_outside_a_section_fails_the_check() {
        let _lock = TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _server = FakeOAuthServer::start();
        let outside = std::panic::catch_unwind(|| {
            let _ = get_secure_storage().update(&serde_json::json!({"own": true}));
        });
        assert!(outside.is_err());
        let _section = enter_store_section();
        assert!(
            get_secure_storage()
                .update(&serde_json::json!({"own": true}))
                .unwrap()
                .success
        );
    }
}
