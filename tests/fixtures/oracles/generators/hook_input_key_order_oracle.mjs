// Key order of hook inputs around the agent keys, with and without a
// main-thread agent type.
//
// `base` copies `createBaseHookInput` (utils/hooks.ts:301-328) with the
// process reads replaced by parameters; the literals copy executeStopHooks
// (:3671-3685), executeStopFailureHooks (:3612-3618),
// executeSessionStartHooks (:3876-3882), executeSubagentStartHooks
// (:3938-3943), executePermissionRequestHooks (:4174-4180) and
// buildStatusLineCommandInput's first keys (components/StatusLine.tsx:110-115).
// The teammate SubagentStop is the same literal without a permission mode
// (its Rust caller forwards none). The output is `<main> <event> <keys…>`
// after JSON.stringify drops undefined values. Identical under Node 24 and
// Bun 1.4.
const base = (permissionMode, sessionId, agentInfo, mainThreadAgentType) => ({
  session_id: sessionId ?? 'sid',
  transcript_path: 'tp',
  cwd: 'cwd',
  permission_mode: permissionMode,
  agent_id: agentInfo?.agentId,
  agent_type: agentInfo?.agentType ?? mainThreadAgentType,
})

const subagent = { agentId: 'a1', agentType: 'explorer' }
const subagentStop = (permissionMode, main) => ({
  ...base(permissionMode, undefined, undefined, main),
  hook_event_name: 'SubagentStop',
  stop_hook_active: false,
  agent_id: 'a1',
  agent_transcript_path: 'atp',
  agent_type: 'explorer',
  last_assistant_message: 'done',
})
const sessionStart = (agentType, main) => ({
  ...base(undefined, 'target', undefined, main),
  hook_event_name: 'SessionStart',
  source: 'resume',
  agent_type: agentType,
  model: 'm',
})

for (const main of [undefined, 'main-agent']) {
  const inputs = {
    SubagentStop: subagentStop('default', main),
    'SubagentStop(teammate)': subagentStop(undefined, main),
    SubagentStart: {
      ...base(undefined, undefined, undefined, main),
      hook_event_name: 'SubagentStart',
      agent_id: 'a1',
      agent_type: 'explorer',
    },
    SessionStart: sessionStart('explorer', main),
    'SessionStart(no agentType)': sessionStart(undefined, main),
    Stop: {
      ...base('default', undefined, undefined, main),
      hook_event_name: 'Stop',
      stop_hook_active: false,
      last_assistant_message: 'done',
    },
    'StopFailure(subagent)': {
      ...base(undefined, undefined, subagent, main),
      hook_event_name: 'StopFailure',
      error: 'API boom',
      error_details: undefined,
      last_assistant_message: undefined,
    },
    'PermissionRequest(subagent)': {
      ...base('default', undefined, subagent, main),
      hook_event_name: 'PermissionRequest',
      tool_name: 'Read',
      tool_input: {},
      permission_suggestions: undefined,
    },
    'StatusLine(session name)': {
      ...base(undefined, undefined, undefined, main),
      ...('Saved title' && { session_name: 'Saved title' }),
      model: {},
    },
  }
  for (const [event, input] of Object.entries(inputs)) {
    const keys = Object.keys(JSON.parse(JSON.stringify(input)))
    console.log(String(main), event, keys.join(','))
  }
}
