//! Port of official `BriefTool` (`SendUserMessage`) metadata, attachment
//! validation/resolution, model result, and transcript delivery UI.

pub mod prompt;
pub mod ui;
pub mod upload;

/// Maps to: CC `tools/BriefTool/BriefTool.ts:88-100` `isBriefEntitled()`.
/// Decides whether an opt-in should be *honored*, never whether one happened.
pub fn is_brief_entitled() -> bool {
    if !brief_build_feature_enabled() {
        return false;
    }
    crate::bootstrap::state::get_kairos_active()
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_BRIEF").as_deref(),
        )
        || crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::KairosBriefEntitlement,
        )
}

/// Maps to: CC `tools/BriefTool/BriefTool.ts:126-134` `isBriefEnabled()`.
/// Activation needs an explicit opt-in; assistant mode bypasses it because its
/// system prompt hard-codes the tool. No opt-in means false regardless of the
/// entitlement gate.
pub fn is_brief_enabled() -> bool {
    if !brief_build_feature_enabled() {
        return false;
    }
    (crate::bootstrap::state::get_kairos_active() || crate::bootstrap::state::get_user_msg_opt_in())
        && is_brief_entitled()
}

/// Maps to: CC's `feature('KAIROS') || feature('KAIROS_BRIEF')` guard, which
/// both gates repeat verbatim so Bun can constant-fold them away.
fn brief_build_feature_enabled() -> bool {
    crate::utils::feature_flags::feature_enabled(crate::utils::feature_flags::FeatureFlag::Kairos)
        || crate::utils::feature_flags::feature_enabled(
            crate::utils::feature_flags::FeatureFlag::KairosBrief,
        )
}

/// Maps to: CC `BriefTool.ts:20-37` `inputSchema`.
pub fn input_schema() -> &'static crate::utils::zod::Schema {
    static SCHEMA: std::sync::OnceLock<crate::utils::zod::Schema> = std::sync::OnceLock::new();
    SCHEMA.get_or_init(|| {
        use crate::utils::zod as zod;
        zod::strict_object(vec![
            (
                "message",
                zod::string()
                    .describe("The message for the user. Supports markdown formatting."),
            ),
            (
                "attachments",
                zod::array(zod::string()).optional().describe(
                    "Optional file paths (absolute or relative to cwd) to attach. Use for photos, screenshots, diffs, logs, or any file the user should see alongside your message.",
                ),
            ),
            (
                "status",
                zod::enumeration(vec!["normal", "proactive"]).describe(
                    "Use 'proactive' when you're surfacing something the user hasn't asked for and needs to see now — task completion while they're away, a blocker you hit, an unsolicited status update. Use 'normal' when replying to something the user just said.",
                ),
            ),
        ])
    })
}

/// Maps to: CC `tools/BriefTool/BriefTool.ts` `BriefTool` metadata.
pub fn brief_tool_schema() -> crate::types::tools::Tool {
    crate::types::tools::Tool {
        name: prompt::BRIEF_TOOL_NAME.to_string(),
        aliases: vec![prompt::LEGACY_BRIEF_TOOL_NAME.to_string()],
        // CC sends `await tool.prompt()` as the API tool description
        // (`utils/api.ts:171`); `DESCRIPTION` only feeds the tool picker UI.
        description: prompt::BRIEF_TOOL_PROMPT.to_string(),
        input_schema: crate::utils::zod_to_json_schema::zod_to_json_schema(input_schema()),
        ..Default::default()
    }
}

/// Maps to: CC `tools/BriefTool/BriefTool.ts:42-61` `outputSchema` attachment.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefAttachmentOutput {
    pub(crate) path: String,
    pub(crate) size: u64,
    pub(crate) is_image: bool,
    #[serde(rename = "file_uuid", default, skip_serializing_if = "Option::is_none")]
    pub(crate) file_uuid: Option<String>,
}

/// Maps to: CC `tools/BriefTool/BriefTool.ts:42-61` `outputSchema` / `Output`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefOutput {
    pub(crate) message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) attachments: Option<Vec<BriefAttachmentOutput>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) sent_at: Option<String>,
}

/// Maps to: CC `tools/BriefTool/BriefTool.ts:142-144` `BriefTool.userFacingName`.
pub fn user_facing_name() -> &'static str {
    ""
}

fn attachment_raw_paths(input: &serde_json::Value) -> impl Iterator<Item = &str> {
    input
        .get("attachments")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str)
}

/// Maps to: CC `tools/BriefTool/attachments.ts:26-61`
/// `validateAttachmentPaths`, run by `validateInput` before the call.
fn validate_attachment_paths(input: &serde_json::Value) -> crate::tool::ValidationResult {
    use crate::tool::ValidationResult;
    // CC `:29` `const cwd = getCwd()`, once before the loop, for the
    // not-found message.
    let cwd = crate::utils::cwd::get_cwd();
    for raw_path in attachment_raw_paths(input) {
        // CC `:31` `expandPath(rawPath)`, against `getCwd()`, outside the
        // try: what it throws leaves `validateInput`.
        let full_path = match crate::utils::path::expand_path(raw_path, None) {
            Ok(full_path) => full_path,
            Err(message) => return ValidationResult::Fatal { message },
        };
        let metadata = match std::fs::metadata(&full_path) {
            Ok(metadata) => metadata,
            Err(error) => {
                // `:41-57`: ENOENT and EACCES/EPERM answer; anything else is
                // rethrown, as Node's `stat` words it.
                return match crate::utils::errors::io_errno_code(&error) {
                    Some("ENOENT") => ValidationResult::error(
                        format!(
                            "Attachment \"{raw_path}\" does not exist. Current working directory: {}.",
                            cwd.display()
                        ),
                        1,
                    ),
                    Some("EACCES" | "EPERM") => ValidationResult::error(
                        format!("Attachment \"{raw_path}\" is not accessible (permission denied)."),
                        1,
                    ),
                    _ => ValidationResult::Fatal {
                        message: crate::utils::errors::format_native_file_error(
                            &error,
                            "stat",
                            Some(&full_path),
                        ),
                    },
                };
            }
        };
        if !metadata.is_file() {
            return ValidationResult::error(
                format!("Attachment \"{raw_path}\" is not a regular file."),
                1,
            );
        }
    }
    ValidationResult::Ok
}

/// Maps to: CC `tools/BriefTool/attachments.ts:69-80`, the stat half of
/// `resolveAttachments`: one stat per path for its size. The file may have
/// moved since validation; its error propagates, and nothing else is
/// checked (a path that became a directory goes through).
fn resolve_attachment_paths(
    input: &serde_json::Value,
) -> Result<Vec<BriefAttachmentOutput>, String> {
    let mut attachments = Vec::new();
    for raw_path in attachment_raw_paths(input) {
        // CC `:72` `expandPath(rawPath)`, against `getCwd()`.
        let full_path = crate::utils::path::expand_path(raw_path, None)?;
        // Node's own message, as the catch renders the thrown stat error.
        let metadata = std::fs::metadata(&full_path).map_err(|error| {
            crate::utils::errors::format_native_file_error(&error, "stat", Some(&full_path))
        })?;
        let path = full_path.display().to_string();
        attachments.push(BriefAttachmentOutput {
            is_image: is_image_path(&path),
            path,
            size: metadata.len(),
            file_uuid: None,
        });
    }
    Ok(attachments)
}

/// Maps to: CC `utils/imagePaste.ts:270` `IMAGE_EXTENSION_REGEX`. Kept in sync
/// with `upload::MIME_BY_EXT`: an extension here but not there (e.g. `bmp`)
/// uploads as octet-stream with no `/preview` variant, so remote viewers render
/// a broken thumbnail.
fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    // The official regex anchors on a literal `.`, so a dotless name whose
    // whole spelling is an extension is not an image.
    matches!(
        lower.rsplit_once('.').map(|(_, extension)| extension),
        Some("png" | "jpg" | "jpeg" | "gif" | "webp")
    )
}

/// Maps to: CC `tools/BriefTool/attachments.ts:63-110` `resolveAttachments`.
///
/// Stat serially (local, fast) to keep ordering deterministic, then upload in
/// parallel (network, slow). Upload failures resolve `None` — the attachment
/// still carries `{path, size, isImage}` for local renderers.
async fn resolve_attachments(
    input: &serde_json::Value,
    context: &crate::tool::ToolUseContext,
) -> Result<Vec<BriefAttachmentOutput>, String> {
    let stated = resolve_attachment_paths(input)?;
    // CC gates the dynamic `./upload.js` import on `feature('BRIDGE_MODE')`
    // (attachments.ts:88) so the upload module stays out of non-bridge builds.
    if !crate::utils::feature_flags::feature_enabled(
        crate::utils::feature_flags::FeatureFlag::BridgeMode,
    ) {
        return Ok(stated);
    }

    // Headless/SDK callers never set `replBridgeEnabled` (only the TTY REPL
    // does, at init). `CLAUDE_CODE_BRIEF_UPLOAD` lets a host that runs the CLI
    // as a subprocess opt in — e.g. the cowork desktop bridge, which already
    // passes `CLAUDE_CODE_OAUTH_TOKEN` for auth (attachments.ts:93-95).
    let should_upload = context.get_app_state().repl_bridge_enabled
        || crate::utils::env_utils::is_env_truthy(
            crate::utils::process_env::var("CLAUDE_CODE_BRIEF_UPLOAD").as_deref(),
        );
    let uploads = stated.iter().map(|attachment| {
        let ctx = upload::BriefUploadContext {
            repl_bridge_enabled: should_upload,
            abort: Some(context.abort_controller.clone()),
        };
        async move { upload::upload_brief_attachment(&attachment.path, attachment.size, &ctx).await }
    });
    let uuids = futures::future::join_all(uploads).await;

    Ok(stated
        .into_iter()
        .zip(uuids)
        .map(|(attachment, file_uuid)| BriefAttachmentOutput {
            file_uuid,
            ..attachment
        })
        .collect())
}

/// Behavioral half of CC `BriefTool` — dispatched via `crate::tool::ToolCall`.
pub(crate) struct BriefTool;

impl crate::tool::ToolCall for BriefTool {
    fn input_schema(&self) -> &'static crate::utils::zod::Schema {
        input_schema()
    }

    fn name(&self) -> &'static str {
        "SendUserMessage"
    }

    /// Maps to: CC `BriefTool.ts:172-174` `async prompt() { return
    /// BRIEF_TOOL_PROMPT }` — same source the wire schema renders eagerly.
    fn prompt(
        &self,
        _tool: &crate::types::tools::Tool,
        _options: &crate::tool::ToolPromptOptions<'_>,
    ) -> String {
        prompt::BRIEF_TOOL_PROMPT.to_string()
    }

    fn is_enabled(&self) -> bool {
        is_brief_enabled()
    }

    /// Maps to: CC `BriefTool.isConcurrencySafe()` (BriefTool.ts:154) — true.
    fn is_concurrency_safe(&self, _args: &serde_json::Value) -> bool {
        true
    }

    fn is_read_only(&self, _args: &serde_json::Value) -> bool {
        true
    }

    fn search_hint(&self) -> Option<&'static str> {
        Some("send a message to the user — your primary visible output channel")
    }

    /// Maps to: CC `BriefTool.ts:142-144` `userFacingName()` — the empty
    /// string (mirrors the module-level [`user_facing_name`] the render layer
    /// consumes).
    fn user_facing_name(&self, _args: Option<&serde_json::Value>) -> String {
        String::new()
    }

    /// Maps to: CC `BriefTool.ts:169-171` `description()`.
    fn description(&self, _args: &serde_json::Value) -> String {
        prompt::DESCRIPTION.to_string()
    }

    fn max_result_size_chars(&self) -> usize {
        100_000
    }

    fn to_auto_classifier_input(&self, args: &serde_json::Value) -> String {
        args.get("message")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string()
    }

    fn validate_input(
        &self,
        args: &serde_json::Value,
        _context: &crate::tool::ToolUseContext,
    ) -> crate::tool::ValidationResult {
        validate_attachment_paths(args)
    }

    fn aliases(&self) -> &'static [&'static str] {
        &["Brief"]
    }
    fn call<'a>(
        &'a self,
        args: &'a serde_json::Value,
        _request: &'a crate::types::permissions::PermissionRequest,
        context: &'a crate::tool::ToolUseContext,
        _can_use_tool: Option<crate::tool::CanUseToolFn<'a>>,
        _parent_message: Option<&'a crate::types::message::AssistantMessage>,
        _on_progress: Option<crate::tool::ToolCallProgressFn<'a>>,
    ) -> futures::future::BoxFuture<'a, crate::tool::ToolResult> {
        Box::pin(async move {
            // Maps to: CC `tools/BriefTool/BriefTool.ts:186-207` `BriefTool.call`.
            let data = match resolve_attachments(args, context).await {
                Ok(attachments) => crate::tool::ToolOutput::Brief(BriefOutput {
                    message: args
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default()
                        .to_string(),
                    attachments: (!attachments.is_empty()).then_some(attachments),
                    sent_at: Some(
                        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                    ),
                }),
                // CC throws the stat's error (`attachments.ts:76`); the
                // catch answers with its message.
                Err(error) => crate::tool::ToolOutput::Composed {
                    content: error,
                    status: crate::types::message::ToolResultStatus::Error,
                },
            };
            crate::tool::ToolResult {
                data,
                new_messages: Vec::new(),
            }
        })
    }

    /// Maps to: CC `tools/BriefTool/BriefTool.ts`
    /// `mapToolResultToToolResultBlockParam` (:175-183).
    fn map_tool_result_to_tool_result_block_param(
        &self,
        data: &crate::tool::ToolOutput,
        _tool_use_id: &str,
    ) -> (String, crate::types::message::ToolResultStatus) {
        match data {
            crate::tool::ToolOutput::Brief(output) => {
                let count = output.attachments.as_deref().map_or(0, <[_]>::len);
                let suffix = match count {
                    0 => String::new(),
                    1 => " (1 attachment included)".to_string(),
                    n => format!(" ({n} attachments included)"),
                };
                (
                    format!("Message delivered to user.{suffix}"),
                    crate::types::message::ToolResultStatus::Success,
                )
            }
            crate::tool::ToolOutput::Composed {
                content, status, ..
            } => (content.clone(), *status),
            _ => (
                "<tool_use_error>SendUserMessage returned an unexpected output variant</tool_use_error>"
                    .to_string(),
                crate::types::message::ToolResultStatus::Error,
            ),
        }
    }

    /// Maps to: CC recording BriefTool's `Output` as the message's
    /// `toolUseResult`.
    fn tool_use_result(&self, data: &crate::tool::ToolOutput) -> Option<serde_json::Value> {
        match data {
            crate::tool::ToolOutput::Brief(output) => Some(ui::output_to_value(output)),
            crate::tool::ToolOutput::Composed {
                content,
                status: crate::types::message::ToolResultStatus::Error,
                ..
            } => {
                let message = crate::utils::messages::extract_tag(content, "tool_use_error")
                    .unwrap_or_else(|| content.clone());
                Some(serde_json::Value::String(message))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::tool::ToolCall;

    #[test]
    fn brief_attachment_validation_stats_real_files_and_rejects_missing_paths() {
        let root =
            std::env::temp_dir().join(format!("cometix-brief-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("photo.png"), b"1234").unwrap();
        let context = crate::tool::ToolUseContext::default();
        let valid = serde_json::json!({
            "message": "done",
            "status": "normal",
            "attachments": ["./photo.png"]
        });
        let missing = serde_json::json!({
            "message": "done",
            "status": "normal",
            "attachments": ["missing.txt"]
        });
        // Relative attachments resolve as `expandPath(rawPath)` does
        // (`attachments.ts:31`, `:73`): against `getCwd()`, here an agent's
        // override, and normalized.
        crate::utils::cwd::CWD_OVERRIDE.sync_scope(root.clone(), || {
            assert!(super::BriefTool.validate_input(&valid, &context).is_ok());
            let attachments = super::resolve_attachment_paths(&valid).unwrap();
            assert_eq!(
                attachments[0].path,
                root.join("photo.png").display().to_string()
            );
            assert_eq!(attachments[0].size, 4);
            assert!(attachments[0].is_image);

            assert!(matches!(
                super::BriefTool.validate_input(&missing, &context),
                crate::tool::ValidationResult::Error { error_code: 1, .. }
            ));
        });
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod phase_tp_f_tests {
    use super::*;
    use crate::tool::ToolCall;

    struct Scratch(std::path::PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn input(path: &std::path::Path) -> serde_json::Value {
        serde_json::json!({
            "message": "done",
            "status": "normal",
            "attachments": [path.display().to_string()]
        })
    }

    /// CC `BriefTool/attachments.ts:33-57`: a stat failing with ENOENT or
    /// EACCES/EPERM answers with code 1; anything else (a path through a
    /// regular file, ENOTDIR) is rethrown as Node's `stat` words it, for
    /// `runToolUse`'s `Error calling tool (SendUserMessage): …`.
    #[test]
    fn attachment_stat_failures_answer_or_throw_like_official() {
        let scratch = Scratch(std::env::temp_dir().join(format!(
            "cometix-tp-f-brief-{}",
            uuid::Uuid::new_v4().simple()
        )));
        std::fs::create_dir_all(&scratch.0).unwrap();
        let context = crate::tool::ToolUseContext::default();

        let file = scratch.0.join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let through_file = file.join("x.png");
        assert_eq!(
            BriefTool.validate_input(&input(&through_file), &context),
            crate::tool::ValidationResult::Fatal {
                message: format!(
                    "ENOTDIR: not a directory, stat '{}'",
                    through_file.display()
                ),
            }
        );

        let missing = scratch.0.join("missing.png");
        let cwd = crate::utils::cwd::get_cwd();
        assert_eq!(
            BriefTool.validate_input(&input(&missing), &context),
            crate::tool::ValidationResult::Error {
                message: format!(
                    "Attachment \"{}\" does not exist. Current working directory: {}.",
                    missing.display(),
                    cwd.display()
                ),
                error_code: 1,
            }
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let locked = scratch.0.join("locked");
            std::fs::create_dir_all(&locked).unwrap();
            let inside = locked.join("x.png");
            std::fs::write(&inside, "x").unwrap();
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
            let result = BriefTool.validate_input(&input(&inside), &context);
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
            // Root reads past a mode of 0.
            if unsafe { libc::geteuid() } != 0 {
                assert_eq!(
                    result,
                    crate::tool::ValidationResult::Error {
                        message: format!(
                            "Attachment \"{}\" is not accessible (permission denied).",
                            inside.display()
                        ),
                        error_code: 1,
                    }
                );
            }
        }
    }
}

#[cfg(test)]
mod phase_tp_d_tests {
    use crate::tool::ToolCall;

    /// CC `BriefTool/attachments.ts:69-80`: the call stats each attachment
    /// again for its size, with nothing else checked. One removed since
    /// validation throws that stat's error in Node's words, which the catch
    /// answers with; one that became a directory goes through.
    #[test]
    fn an_attachment_changed_after_validation_is_stat_again_like_official() {
        let root = std::env::temp_dir().join(format!(
            "cometix-phase-brief-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("notes.txt");
        std::fs::write(&path, b"1234").unwrap();
        let input = serde_json::json!({
            "message": "done",
            "status": "normal",
            "attachments": [path.display().to_string()]
        });
        let context = crate::tool::ToolUseContext::default();
        assert!(super::BriefTool.validate_input(&input, &context).is_ok());

        std::fs::remove_file(&path).unwrap();
        let gone = super::resolve_attachment_paths(&input);

        std::fs::create_dir(&path).unwrap();
        let directory = super::resolve_attachment_paths(&input);
        let _ = std::fs::remove_dir_all(&root);

        assert_eq!(
            gone.unwrap_err(),
            format!(
                "ENOENT: no such file or directory, stat '{}'",
                path.display()
            )
        );
        let attachments = directory.expect("a directory is stat like a file");
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].path, path.display().to_string());
        assert!(!attachments[0].is_image);
    }
}
