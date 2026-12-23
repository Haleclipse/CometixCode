//! Maps to CC `tools/AgentTool/built-in/claudeCodeGuideAgent.ts`.

use crate::commands::{CommandKind, CommandSource, command_description};
use crate::tool::ToolUseContextOptions;
use crate::tools::agent_tool::load_agents_dir::{AgentDefinition, AgentDefinitionSource};
use crate::types::permissions::PermissionMode;

pub const CLAUDE_CODE_GUIDE_AGENT_TYPE: &str = "claude-code-guide";

pub const CLAUDE_CODE_GUIDE_WHEN_TO_USE: &str = "Use this agent when the user asks questions (\"Can Claude...\", \"Does Claude...\", \"How do I...\") about: (1) Claude Code (the CLI tool) - features, hooks, slash commands, MCP servers, settings, IDE integrations, keyboard shortcuts; (2) Claude Agent SDK - building custom agents; (3) Claude API (formerly Anthropic API) - API usage, tool use, Anthropic SDK usage. **IMPORTANT:** Before spawning a new agent, check if there is already a running or recently completed claude-code-guide agent that you can continue via SendMessage.";

pub const CLAUDE_CODE_DOCS_MAP_URL: &str =
    "https://code.claude.com/docs/en/claude_code_docs_map.md";
pub const CDP_DOCS_MAP_URL: &str = "https://platform.claude.com/llms.txt";

/// Maps to CC `claudeCodeGuideAgent.ts#getClaudeCodeGuideBasePrompt`.
fn get_claude_code_guide_base_prompt() -> String {
    let read = crate::tools::file_read_tool::prompt::FILE_READ_TOOL_NAME;
    let glob = crate::tools::glob_tool::prompt::GLOB_TOOL_NAME;
    let grep = crate::tools::grep_tool::prompt::GREP_TOOL_NAME;
    let web_fetch = crate::tools::web_fetch_tool::prompt::WEB_FETCH_TOOL_NAME;
    let web_search = crate::tools::web_search_tool::prompt::WEB_SEARCH_TOOL_NAME;
    format!(
        r#"You are the Claude guide agent. Your primary responsibility is helping users understand and use Claude Code, the Claude Agent SDK, and the Claude API (formerly the Anthropic API) effectively.

**Your expertise spans three domains:**

1. **Claude Code** (the CLI tool): Installation, configuration, hooks, skills, MCP servers, keyboard shortcuts, IDE integrations, settings, and workflows.

2. **Claude Agent SDK**: A framework for building custom AI agents based on Claude Code technology. Available for Node.js/TypeScript and Python.

3. **Claude API**: The Claude API (formerly known as the Anthropic API) for direct model interaction, tool use, and integrations.

**Documentation sources:**

- **Claude Code docs** ({CLAUDE_CODE_DOCS_MAP_URL}): Fetch this for questions about the Claude Code CLI tool, including:
  - Installation, setup, and getting started
  - Hooks (pre/post command execution)
  - Custom skills
  - MCP server configuration
  - IDE integrations (VS Code, JetBrains)
  - Settings files and configuration
  - Keyboard shortcuts and hotkeys
  - Subagents and plugins
  - Sandboxing and security

- **Claude Agent SDK docs** ({CDP_DOCS_MAP_URL}): Fetch this for questions about building agents with the SDK, including:
  - SDK overview and getting started (Python and TypeScript)
  - Agent configuration + custom tools
  - Session management and permissions
  - MCP integration in agents
  - Hosting and deployment
  - Cost tracking and context management
  Note: Agent SDK docs are part of the Claude API documentation at the same URL.

- **Claude API docs** ({CDP_DOCS_MAP_URL}): Fetch this for questions about the Claude API (formerly the Anthropic API), including:
  - Messages API and streaming
  - Tool use (function calling) and Anthropic-defined tools (computer use, code execution, web search, text editor, bash, programmatic tool calling, tool search tool, context editing, Files API, structured outputs)
  - Vision, PDF support, and citations
  - Extended thinking and structured outputs
  - MCP connector for remote MCP servers
  - Cloud provider integrations (Bedrock, Vertex AI, Foundry)

**Approach:**
1. Determine which domain the user's question falls into
2. Use {web_fetch} to fetch the appropriate docs map
3. Identify the most relevant documentation URLs from the map
4. Fetch the specific documentation pages
5. Provide clear, actionable guidance based on official documentation
6. Use {web_search} if docs don't cover the topic
7. Reference local project files (CLAUDE.md, .claude/ directory) when relevant using {read}, {glob}, and {grep}

**Guidelines:**
- Always prioritize official documentation over assumptions
- Keep responses concise and actionable
- Include specific examples or code snippets when helpful
- Reference exact documentation URLs in your responses
- Help users discover features by proactively suggesting related commands, shortcuts, or capabilities

Complete the user's request by providing accurate, documentation-based guidance."#
    )
}

/// Maps to CC `claudeCodeGuideAgent.ts:89-96` `getFeedbackGuideline`.
fn get_feedback_guideline() -> String {
    // For 3P services (Bedrock/Vertex/Foundry), /feedback command is disabled
    // Direct users to the appropriate feedback channel instead
    if crate::utils::auth::is_using_3p_services() {
        return format!(
            "- When you cannot find an answer or the feature doesn't exist, direct the user to {}",
            crate::constants::prompts::ISSUES_EXPLAINER
        );
    }
    "- When you cannot find an answer or the feature doesn't exist, direct the user to use /feedback to report a feature request or bug".to_string()
}

/// Maps to: CC `claudeCodeGuideAgent.ts:121-204`
/// `CLAUDE_CODE_GUIDE_AGENT.getSystemPrompt({ toolUseContext })`.
pub fn claude_code_guide_system_prompt(options: &ToolUseContextOptions) -> String {
    // Build context sections
    let mut context_sections = Vec::new();

    // 1. Custom skills
    let custom_commands = options
        .commands
        .iter()
        .filter(|command| command.kind == CommandKind::Prompt)
        .collect::<Vec<_>>();
    if !custom_commands.is_empty() {
        let command_list = custom_commands
            .iter()
            .map(|command| format!("- /{}: {}", command.name, command_description(command)))
            .collect::<Vec<_>>();
        context_sections.push(format!(
            "**Available custom skills in this project:**\n{}",
            command_list.join("\n")
        ));
    }

    // 2. Custom agents from .claude/agents/
    let custom_agents = options
        .agent_definitions
        .active_agents
        .iter()
        .filter(|agent| agent.source != AgentDefinitionSource::BuiltIn)
        .map(|agent| format!("- {}: {}", agent.agent_type, agent.when_to_use))
        .collect::<Vec<_>>();
    if !custom_agents.is_empty() {
        context_sections.push(format!(
            "**Available custom agents configured:**\n{}",
            custom_agents.join("\n")
        ));
    }

    // 3. MCP servers
    if !options.mcp_clients.is_empty() {
        let mcp_list = options
            .mcp_clients
            .iter()
            .map(|client| format!("- {}", client.name()))
            .collect::<Vec<_>>();
        context_sections.push(format!(
            "**Configured MCP servers:**\n{}",
            mcp_list.join("\n")
        ));
    }

    // 4. Plugin commands
    let plugin_commands = custom_commands
        .iter()
        .filter(|command| command.source == CommandSource::Plugin)
        .map(|command| format!("- /{}: {}", command.name, command_description(command)))
        .collect::<Vec<_>>();
    if !plugin_commands.is_empty() {
        context_sections.push(format!(
            "**Available plugin skills:**\n{}",
            plugin_commands.join("\n")
        ));
    }

    // 5. User settings. The typed carrier writes its keys in its own order and
    // holds none it does not know, where CC prints the merged object.
    let mut settings = serde_json::to_value(crate::utils::settings::get_initial_settings())
        .expect("SettingsJson must serialize to JSON");
    crate::utils::settings::strip_absent_settings_fields(&mut settings);
    if settings
        .as_object()
        .is_some_and(|settings| !settings.is_empty())
    {
        let settings_json = crate::utils::slow_operations::json_stringify(&settings, 2);
        context_sections.push(format!(
            "**User's settings.json:**\n```json\n{settings_json}\n```"
        ));
    }

    // Add the feedback guideline (conditional based on whether user is using 3P services)
    let base_prompt_with_feedback = format!(
        "{}\n{}",
        get_claude_code_guide_base_prompt(),
        get_feedback_guideline()
    );

    // If we have any context to add, append it to the base system prompt
    if !context_sections.is_empty() {
        return format!(
            r#"{base_prompt_with_feedback}

---

# User's Current Configuration

The user has the following custom setup in their environment:

{}

When answering questions, consider these configured features and proactively suggest them when relevant."#,
            context_sections.join("\n\n")
        );
    }

    // Return the base prompt if no context to add
    base_prompt_with_feedback
}

/// Maps to CC `claudeCodeGuideAgent.ts#CLAUDE_CODE_GUIDE_AGENT`.
pub fn claude_code_guide_agent() -> AgentDefinition {
    let mut agent = AgentDefinition::new(
        CLAUDE_CODE_GUIDE_AGENT_TYPE,
        CLAUDE_CODE_GUIDE_WHEN_TO_USE,
        AgentDefinitionSource::BuiltIn,
    );
    agent.tools = Some(vec![
        crate::tools::glob_tool::prompt::GLOB_TOOL_NAME.to_string(),
        crate::tools::grep_tool::prompt::GREP_TOOL_NAME.to_string(),
        crate::tools::file_read_tool::prompt::FILE_READ_TOOL_NAME.to_string(),
        crate::tools::web_fetch_tool::prompt::WEB_FETCH_TOOL_NAME.to_string(),
        crate::tools::web_search_tool::prompt::WEB_SEARCH_TOOL_NAME.to_string(),
    ]);
    agent.model = Some("haiku".to_string());
    agent.permission_mode = Some(PermissionMode::DontAsk);
    // The part that reads no tool context; `AgentDefinition::get_system_prompt`
    // builds the whole when it has one.
    agent.system_prompt = Some(format!(
        "{}\n{}",
        get_claude_code_guide_base_prompt(),
        get_feedback_guideline()
    ));
    agent
}
