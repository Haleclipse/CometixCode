//! Programmatic post-sampling hook registry.
//! Maps to CC `utils/hooks/postSamplingHooks.ts`.
//!
//! These hooks are internal (not settings.json shell hooks). CC runs them after
//! model sampling completes and before stop hooks / tool execution. Cometix keeps
//! the same boundary so future services can register side-effecting observers
//! without adding those concerns to `query.rs`.

use crate::constants::query_source::QuerySource;
use crate::services::api::claude::SystemPrompt;
use crate::tool::ToolUseContext;
use crate::types::message::Message;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
#[cfg(not(test))]
use std::sync::{LazyLock, Mutex};

/// Maps to CC `REPLHookContext` in `utils/hooks/postSamplingHooks.ts`.
#[derive(Clone, Debug)]
pub struct REPLHookContext {
    pub messages: Vec<Message>,
    pub system_prompt: SystemPrompt,
    pub user_context: std::collections::BTreeMap<String, String>,
    pub system_context: std::collections::BTreeMap<String, String>,
    pub tool_use_context: ToolUseContext,
    pub query_source: Option<QuerySource>,
}

pub type PostSamplingHookFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
pub type PostSamplingHook = Arc<dyn Fn(REPLHookContext) -> PostSamplingHookFuture + Send + Sync>;

#[cfg(not(test))]
static POST_SAMPLING_HOOKS: LazyLock<Mutex<Vec<PostSamplingHook>>> =
    LazyLock::new(|| Mutex::new(Vec::new()));

#[cfg(test)]
thread_local! {
    static POST_SAMPLING_HOOKS: std::cell::RefCell<Vec<PostSamplingHook>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// Maps to CC `registerPostSamplingHook(...)`.
#[cfg(not(test))]
pub fn register_post_sampling_hook(hook: PostSamplingHook) {
    POST_SAMPLING_HOOKS.lock().unwrap().push(hook);
}

/// Test-local storage variant of the production post-sampling hook registrar.
#[cfg(test)]
pub fn register_post_sampling_hook(hook: PostSamplingHook) {
    POST_SAMPLING_HOOKS.with(|hooks| hooks.borrow_mut().push(hook));
}

/// Maps to CC `clearPostSamplingHooks(...)`.
#[cfg(not(test))]
pub fn clear_post_sampling_hooks() {
    POST_SAMPLING_HOOKS.lock().unwrap().clear();
}

/// Test-local storage variant of the production post-sampling hook clearer.
#[cfg(test)]
pub fn clear_post_sampling_hooks() {
    POST_SAMPLING_HOOKS.with(|hooks| hooks.borrow_mut().clear());
}

/// Maps to CC `executePostSamplingHooks(...)`.
pub async fn execute_post_sampling_hooks(
    messages: Vec<Message>,
    system_prompt: SystemPrompt,
    user_context: std::collections::BTreeMap<String, String>,
    system_context: std::collections::BTreeMap<String, String>,
    tool_use_context: ToolUseContext,
    query_source: Option<QuerySource>,
) {
    #[cfg(not(test))]
    let hooks = POST_SAMPLING_HOOKS.lock().unwrap().clone();
    #[cfg(test)]
    let hooks = POST_SAMPLING_HOOKS.with(|hooks| hooks.borrow().clone());
    if hooks.is_empty() {
        return;
    }

    let context = REPLHookContext {
        messages,
        system_prompt,
        user_context,
        system_context,
        tool_use_context,
        query_source,
    };

    for hook in hooks {
        // CC logs and continues on post-sampling hook failures
        // (`postSamplingHooks.ts:62-69`). Rust hook futures do not carry
        // errors; a panic ends the detached task (and the hooks after it) in
        // production, and fails the test that awaits the hooks inline.
        hook(context.clone()).await;
    }
}
