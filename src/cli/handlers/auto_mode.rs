//! `claude auto-mode …` — dumps the default and effective classifier rules
//! and critiques the user's own.
//! Maps to: CC `cli/handlers/autoMode.ts`.

use crate::utils::permissions::yolo_classifier::{
    AutoModeRules, build_default_external_system_prompt, get_default_external_auto_mode_rules,
};
use crate::utils::process_env::JsTruthy;
use crate::utils::settings::get_auto_mode_config;
use anthropic_sdk::resources::beta::messages::BetaContentBlock;

/// Maps to: CC `writeRules` (`autoMode.ts:20-22`).
fn write_rules(rules: &AutoModeRules) {
    let rules = serde_json::json!({
        "allow": rules.allow,
        "soft_deny": rules.soft_deny,
        "environment": rules.environment,
    });
    println!(
        "{}",
        crate::utils::slow_operations::json_stringify(&rules, 2)
    );
}

/// Maps to: CC `autoModeDefaultsHandler` (`autoMode.ts:24-26`).
pub fn auto_mode_defaults_handler() -> i32 {
    write_rules(&get_default_external_auto_mode_rules());
    0
}

/// The user's `allow`, `soft_deny` and `environment` rules.
fn user_rules() -> AutoModeRules {
    get_auto_mode_config()
        .map(|config| AutoModeRules {
            allow: config.allow.unwrap_or_default(),
            soft_deny: config.soft_deny.unwrap_or_default(),
            environment: config.environment.unwrap_or_default(),
        })
        .unwrap_or_default()
}

/// Maps to: CC `autoModeConfigHandler` (`autoMode.ts:35-47`): the user's
/// section where it has rules, the default one otherwise.
pub fn auto_mode_config_handler() -> i32 {
    let user = user_rules();
    let defaults = get_default_external_auto_mode_rules();
    let pick = |user: Vec<String>, default: Vec<String>| {
        if user.is_empty() { default } else { user }
    };
    write_rules(&AutoModeRules {
        allow: pick(user.allow, defaults.allow),
        soft_deny: pick(user.soft_deny, defaults.soft_deny),
        environment: pick(user.environment, defaults.environment),
    });
    0
}

const CRITIQUE_SYSTEM_PROMPT: &str = concat!(
    "You are an expert reviewer of auto mode classifier rules for Claude Code.\n",
    "\n",
    "Claude Code has an \"auto mode\" that uses an AI classifier to decide whether ",
    "tool calls should be auto-approved or require user confirmation. Users can ",
    "write custom rules in three categories:\n",
    "\n",
    "- **allow**: Actions the classifier should auto-approve\n",
    "- **soft_deny**: Actions the classifier should block (require user confirmation)\n",
    "- **environment**: Context about the user's setup that helps the classifier make decisions\n",
    "\n",
    "Your job is to critique the user's custom rules for clarity, completeness, ",
    "and potential issues. The classifier is an LLM that reads these rules as ",
    "part of its system prompt.\n",
    "\n",
    "For each rule, evaluate:\n",
    "1. **Clarity**: Is the rule unambiguous? Could the classifier misinterpret it?\n",
    "2. **Completeness**: Are there gaps or edge cases the rule doesn't cover?\n",
    "3. **Conflicts**: Do any of the rules conflict with each other?\n",
    "4. **Actionability**: Is the rule specific enough for the classifier to act on?\n",
    "\n",
    "Be concise and constructive. Only comment on rules that could be improved. ",
    "If all rules look good, say so."
);

/// Maps to: CC `autoModeCritiqueHandler` (`autoMode.ts:73-149`).
pub async fn auto_mode_critique_handler(model: Option<String>) -> i32 {
    let config = user_rules();
    if config.allow.is_empty() && config.soft_deny.is_empty() && config.environment.is_empty() {
        print!(
            "No custom auto mode rules found.\n\n\
             Add rules to your settings file under autoMode.{{allow, soft_deny, environment}}.\n\
             Run `claude auto-mode defaults` to see the default rules for reference.\n"
        );
        return 0;
    }

    let model = match model.truthy() {
        Some(model) => crate::utils::model::model::parse_user_specified_model(&model),
        None => crate::utils::model::model::get_main_loop_model(),
    };

    let defaults = get_default_external_auto_mode_rules();
    let classifier_prompt = build_default_external_system_prompt();

    let user_rules_summary = [
        format_rules_for_critique("allow", &config.allow, &defaults.allow),
        format_rules_for_critique("soft_deny", &config.soft_deny, &defaults.soft_deny),
        format_rules_for_critique("environment", &config.environment, &defaults.environment),
    ]
    .concat();

    print!("Analyzing your auto mode rules…\n\n");

    let content = format!(
        "Here is the full classifier system prompt that the auto mode classifier receives:\n\n\
         <classifier_system_prompt>\n\
         {classifier_prompt}\
         \n</classifier_system_prompt>\n\n\
         Here are the user's custom rules that REPLACE the corresponding default sections:\n\n\
         {user_rules_summary}\
         \nPlease critique these custom rules."
    );
    let response =
        crate::utils::side_query::side_query(crate::utils::side_query::SideQueryOptions {
            query_source: "auto_mode_critique".to_string(),
            model,
            system: Some(crate::utils::side_query::SideQuerySystem::Text(
                CRITIQUE_SYSTEM_PROMPT.to_string(),
            )),
            skip_system_prompt_prefix: true,
            max_tokens: Some(4096),
            messages: vec![crate::utils::side_query::user_text_message(content)],
            ..Default::default()
        })
        .await;
    let response = match response {
        Ok(response) => response,
        Err(error) => {
            // CC prints the SDK error's message, under `side_query`'s context.
            let message = error
                .downcast_ref::<anthropic_sdk::ApiError>()
                .map_or_else(|| error.to_string(), ToString::to_string);
            eprintln!("Failed to analyze rules: {message}");
            return 1;
        }
    };

    let text = response.content.iter().find_map(|block| match block {
        BetaContentBlock::Text { text, .. } => Some(text),
        _ => None,
    });
    match text {
        Some(text) => println!("{text}"),
        None => println!("No critique was generated. Please try again."),
    }
    0
}

/// Maps to: CC `formatRulesForCritique` (`autoMode.ts:151-170`).
fn format_rules_for_critique(
    section: &str,
    user_rules: &[String],
    default_rules: &[String],
) -> String {
    if user_rules.is_empty() {
        return String::new();
    }
    let bullets = |rules: &[String]| {
        rules
            .iter()
            .map(|rule| format!("- {rule}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    format!(
        "## {section} (custom rules replacing defaults)\nCustom:\n{}\n\nDefaults being replaced:\n{}\n\n",
        bullets(user_rules),
        bullets(default_rules)
    )
}
