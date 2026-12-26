//! Shared state machine and install helper for the plugin-recommendation
//! hooks.
//!
//! Maps to: CC `hooks/usePluginRecommendationBase.tsx`:
//! `usePluginRecommendationBase<T>()` and `installPluginAndNotify(...)`.
//!
//! `tryResolve`'s `void resolve()` promise runs on the process runtime and
//! outlives the component, as a detached promise does; only its delivery to
//! the recommendation State is mount-scoped, through a channel drained by a
//! component future.
//!
//! CC starts `installPluginAndNotify`'s promise from the React callback. The
//! Rust TUI adapts that promise to a tracked dedicated worker, using the
//! existing sync/async bridge. Cleanup joins workers even after the
//! interactive runtime has been dropped; filesystem materialization never
//! occupies the shared TUI runtime.

use iocraft::prelude::*;
use std::sync::{Arc, LazyLock, Mutex, Once};

/// Maps to: CC `usePluginRecommendationBase<T>()`'s return value:
/// `recommendation`, `clearRecommendation` and `tryResolve`.
pub struct PluginRecommendationBase<T: Send + Sync + Unpin + 'static> {
    pub recommendation: State<Option<T>>,
    /// CC `isCheckingRef`.
    is_checking: Ref<bool>,
    resolutions: async_channel::Sender<tokio::task::JoinHandle<Option<T>>>,
}

impl<T: Send + Sync + Unpin + 'static> Clone for PluginRecommendationBase<T> {
    fn clone(&self) -> Self {
        Self {
            recommendation: self.recommendation,
            is_checking: self.is_checking,
            resolutions: self.resolutions.clone(),
        }
    }
}

impl<T: Send + Sync + Unpin + 'static> PluginRecommendationBase<T> {
    /// Maps to: CC `tryResolve(resolve)`: the remote-mode, already-showing
    /// and in-flight gates, then `resolve()`. The closure is the synchronous
    /// head of CC's async `resolve` (everything before its first `await`);
    /// the future it returns is the rest.
    pub fn try_resolve<F, Fut>(&mut self, resolve: F)
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Option<T>> + Send + 'static,
    {
        if crate::bootstrap::state::get_is_remote_mode() {
            return;
        }
        if self.recommendation.read().is_some() {
            return;
        }
        if self.is_checking.get() {
            return;
        }
        let Some(runtime) = crate::utils::process_runtime::runtime_handle_for_detached_work()
        else {
            crate::utils::log::log_error(crate::utils::log::LogError::new(
                "Process runtime unavailable for plugin recommendation resolution".to_string(),
            ));
            return;
        };
        self.is_checking.set(true);
        let task = runtime.spawn(resolve());
        if self.resolutions.try_send(task).is_err() {
            // Dropping the JoinHandle detaches the task, as an unawaited
            // promise is; only its delivery is lost.
            self.is_checking.set(false);
        }
    }

    /// Maps to: CC `clearRecommendation()`.
    pub fn clear_recommendation(&mut self) {
        self.recommendation.set(None);
    }
}

/// Maps to: CC `usePluginRecommendationBase<T>()`. Pass a dependency that
/// changes with `recommendation` to the caller's effect, as CC's effect
/// depends on `tryResolve`, whose identity does: clearing the recommendation
/// re-triggers resolution.
pub fn use_plugin_recommendation_base<T>(hooks: &mut Hooks) -> PluginRecommendationBase<T>
where
    T: Send + Sync + Unpin + 'static,
{
    let recommendation = hooks.use_state(|| Option::<T>::None);
    let is_checking = hooks.use_ref(|| false);
    let resolutions = hooks
        .use_const(|| Arc::new(async_channel::unbounded::<tokio::task::JoinHandle<Option<T>>>()));
    hooks.use_future({
        let receiver = resolutions.1.clone();
        let mut recommendation = recommendation;
        let mut is_checking = is_checking;
        async move {
            while let Ok(task) = receiver.recv().await {
                // then(setRecommendation), catch(logError),
                // finally(isCheckingRef = false), in order.
                match task.await {
                    Ok(Some(resolved)) => recommendation.set(Some(resolved)),
                    Ok(None) => {}
                    Err(error) => crate::utils::log::log_error(crate::utils::log::LogError::new(
                        error.to_string(),
                    )),
                }
                is_checking.set(false);
            }
        }
    });
    PluginRecommendationBase {
        recommendation,
        is_checking,
        resolutions: resolutions.0.clone(),
    }
}

static INSTALL_PLUGIN_AND_NOTIFY_WORKERS: LazyLock<Mutex<Vec<std::thread::JoinHandle<()>>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));
static REGISTER_INSTALL_CLEANUP: Once = Once::new();

fn drain_install_plugin_and_notify_workers() {
    let handles = INSTALL_PLUGIN_AND_NOTIFY_WORKERS
        .lock()
        .map(|mut handles| std::mem::take(&mut *handles))
        .unwrap_or_default();
    for handle in handles {
        let _ = handle.join();
    }
}

fn ensure_install_cleanup_registered() {
    REGISTER_INSTALL_CLEANUP.call_once(|| {
        crate::utils::cleanup_registry::register_cleanup(|| async {
            drain_install_plugin_and_notify_workers();
        });
    });
}

/// Maps to CC `installPluginAndNotify(pluginId, pluginName, keyPrefix, ...)`.
pub fn install_plugin_and_notify<F, Fut>(
    plugin_id: String,
    plugin_name: String,
    key_prefix: &'static str,
    app_store: crate::state::store::AppStore,
    install: F,
) -> std::io::Result<()>
where
    F: FnOnce(crate::utils::plugins::marketplace_manager::MarketplacePluginMetadata) -> Fut
        + Send
        + 'static,
    Fut: std::future::Future<Output = anyhow::Result<()>> + Send + 'static,
{
    ensure_install_cleanup_registered();
    let mut workers = INSTALL_PLUGIN_AND_NOTIFY_WORKERS
        .lock()
        .map_err(|_| std::io::Error::other("plugin install worker registry is unavailable"))?;
    let worker = std::thread::Builder::new()
        .name("cometix-plugin-install-notify".to_string())
        .spawn(move || {
            let result = crate::utils::process_runtime::block_on_from_sync(async move {
                let plugin_data =
                    crate::utils::plugins::marketplace_manager::get_plugin_by_id(&plugin_id)
                        .await
                        .ok_or_else(|| {
                            anyhow::anyhow!("Plugin {plugin_id} not found in marketplace")
                        })?;
                install(plugin_data).await
            })
            .unwrap_or_else(|| {
                Err(anyhow::anyhow!(
                    "plugin installation runtime could not be created"
                ))
            });
            let mut notifications =
                crate::context::notifications::NotificationsWriter::new(app_store);
            match result {
                Ok(_) => notifications.add_notification(
                    crate::context::notifications::Notification::text(
                        format!("{key_prefix}-installed"),
                        // CC `usePluginRecommendationBase.tsx:77` `figures.tick`.
                        format!(
                            "{} {plugin_name} installed · restart to apply",
                            crate::constants::figures::get().tick
                        ),
                        crate::context::notifications::NotificationPriority::Immediate,
                    )
                    .with_color(crate::context::notifications::NotificationColor::Success)
                    .with_timeout_ms(5_000),
                ),
                Err(error) => {
                    // CC installPluginAndNotify catches and logs before notifying.
                    crate::utils::log::log_error(crate::utils::log::LogError::new(
                        error.to_string(),
                    ));
                    notifications.add_notification(
                        crate::context::notifications::Notification::text(
                            format!("{key_prefix}-install-failed"),
                            format!("Failed to install {plugin_name}"),
                            crate::context::notifications::NotificationPriority::Immediate,
                        )
                        .with_color(crate::context::notifications::NotificationColor::Error)
                        .with_timeout_ms(5_000),
                    );
                }
            }
        })?;
    workers.push(worker);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::test_env::TEST_ENV_LOCK;

    #[test]
    fn graceful_shutdown_drain_joins_recommendation_install_workers() {
        let _lock = TEST_ENV_LOCK.lock().unwrap();
        drain_install_plugin_and_notify_workers();
        ensure_install_cleanup_registered();
        let completed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let worker_completed = std::sync::Arc::clone(&completed);
        let parent = tokio::runtime::Runtime::new().unwrap();
        let (release, wait) = tokio::sync::oneshot::channel::<()>();
        let (started, ready) = std::sync::mpsc::channel();
        parent.block_on(async {
            let worker = std::thread::spawn(move || {
                crate::utils::process_runtime::block_on_from_sync(async move {
                    started.send(()).unwrap();
                    wait.await.unwrap();
                    // Exercise the async filesystem driver after the parent is gone,
                    // as installation's getGitCommitSha does before registration.
                    tokio::fs::metadata(env!("CARGO_MANIFEST_DIR"))
                        .await
                        .unwrap();
                    worker_completed.store(true, std::sync::atomic::Ordering::Release);
                })
                .expect("worker runtime");
            });
            INSTALL_PLUGIN_AND_NOTIFY_WORKERS
                .lock()
                .unwrap()
                .push(worker);
        });
        // A worker that dies before starting drops the sender and fails this
        // at once.
        ready.recv().expect("the worker started");
        drop(parent);
        assert!(!completed.load(std::sync::atomic::Ordering::Acquire));
        release.send(()).unwrap();
        drain_install_plugin_and_notify_workers();
        assert!(completed.load(std::sync::atomic::Ordering::Acquire));
    }
}
