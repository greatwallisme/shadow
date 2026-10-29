# The Claude Code plugin formats, as they appear on disk

Read from a real installation (`~/.claude/plugins/marketplaces/claude-plugins-official/`
plus the `planning-with-files` marketplace). This file records what the files
actually contain, so a port does not have to guess or re-read the upstream docs.

## Directory layout

```
<plugin>/
├── .claude-plugin/
│   └── plugin.json          # REQUIRED manifest, this exact path
├── commands/*.md            # auto-discovered, stem = /command-name
├── agents/*.md              # auto-discovered subagent definitions
├── skills/<name>/SKILL.md   # auto-discovered, one directory per skill
├── hooks/
│   ├── hooks.json           # hook configuration (wrapped form)
│   └── scripts/...          # the hook programs
├── .mcp.json                # MCP server map
└── scripts/                 # shared helpers
```

Rules that are load-bearing:

- The manifest MUST be at `.claude-plugin/plugin.json`; components MUST be at
  plugin root, never inside `.claude-plugin/`.
- Custom paths in the manifest **supplement** the defaults, they do not replace
  them. Components in both places all load.
- Only directories the plugin actually uses need to exist.
- kebab-case everywhere.

## `plugin.json`

Required: `name` (kebab-case, unique across installed plugins). Everything else
is metadata:

```json
{
  "name": "example-plugin",
  "version": "1.0.0",
  "description": "…",
  "author": { "name": "…", "email": "…", "url": "…" },
  "homepage": "…",
  "repository": "…",
  "license": "MIT",
  "keywords": ["…"]
}
```

Component overrides (all optional, relative, must start with `./`):

```json
{
  "commands": "./custom-commands",
  "agents": ["./agents", "./specialized-agents"],
  "hooks": "./config/hooks.json",
  "mcpServers": "./.mcp.json"
}
```

Observed in the wild: the official `example-plugin` manifest carries only
`name`, `description`, `author` — no version. Do not assume a version exists.

## Commands

`commands/<stem>.md`. The stem is the command name (`code-review.md` →
`/code-review`). Body = the prompt. Frontmatter (all optional):

| Field | Type | Meaning |
|---|---|---|
| `description` | string | `/help` line, ~60 chars |
| `allowed-tools` | string or array | **pre-approves** these tools for the invoking turn (suppresses prompts); does not restrict |
| `disallowed-tools` | string or array | **removes** these tools from the pool while the command/skill is active |
| `model` | string | model override |
| `argument-hint` | string | autocomplete hint, e.g. `[arg1] [arg2]` |
| `hide-from-slash-command-tool` | string/bool | seen in `ralph-loop` |

The names invite the wrong reading: `allowed-tools` is a permission *grant*,
and only `disallowed-tools` is a restriction. From the official skills page:
`allowed-tools` is "Tools Claude can use without asking permission during the
turn that invokes this skill … **It does not restrict which tools are
available**: every tool remains callable", while `disallowed-tools` is "Tools
removed from Claude's available pool while this skill is active".

Substitutions in the body:

| Form | Meaning |
|---|---|
| `$ARGUMENTS` | all arguments as one string |
| `$1`, `$2`, … | positional arguments |
| `` !`cmd` `` | run `cmd`, splice its output into the prompt |
| `@path/to/file` | reference a file (CC inlines it) |

`allowed-tools` in observed plugins can be a JSON array with a scoped form:

```yaml
allowed-tools: ["Bash(${CLAUDE_PLUGIN_ROOT}/scripts/setup-ralph-loop.sh:*)"]
```

That is a prefix-scoped bash **permission grant**: it exists so a command or
skill can run its bundled script without interrupting the operator. It is not
a boundary, and shadow has no skill- or command-scoped pre-approval primitive
at all (`permissions.mode` + the `shadow.rules` allow/deny prefixes are
session-/project-scoped). Whether that is a cut depends on whether shadow
would have prompted anyway.

## Agents

`agents/<name>.md`:

```yaml
---
name: agent-identifier
description: Use this agent when [conditions]. Typical triggers include …
model: inherit
color: blue
tools: ["Read", "Write", "Grep"]
---

Body = the agent's system prompt.
```

`model: inherit` is the common value. `color` is a TUI affordance. Neither has a
shadow counterpart (`model` is ignored; `color` does not exist).

`tools` (and `disallowedTools`) is the **only** face in the CC plugin surface
where a tool allow/deny list is actually enforced. The official sub-agents page
documents it as: "`tools` — Tools the subagent can use, as a comma-separated
string … Inherits every tool available to subagents if omitted", with
`disallowedTools` "removed from inherited or specified list" and applied
first. shadow ports both (`AgentDefinition.tools` / `disallowed_tools`, then
`SubagentSpec.allowed_tools` / `disallowed_tools`, admission `allowed &&
!denied` when the child registry is built). No cut decision is needed for
these — unlike the skill fields of similar names.

Agent frontmatter fields CC also documents, none of which shadow's agent
loader parses: `permissionMode` (shadow does have it), `mcpServers`,
`maxTurns`, `effort`, `background`, `omitClaudeMd`, `isolation`, `skills`,
`initialPrompt`. Confirm each against the operator's intent rather than
assuming a clean copy.

## Skills

`skills/<name>/SKILL.md` with `name`, `description`, `version` in the
frontmatter, plus optional `scripts/`, `references/`, `examples/`, `assets/`
subdirectories. This is the only component whose format is near-identical
across the two harnesses.

Frontmatter fields CC documents for a skill (all optional; an unrecognised
field is ignored *without an error*, which is why a bad port is silent):

| Field | Meaning | shadow skill loader |
|---|---|---|
| `name` | command name in the `/` menu | parsed |
| `description` | when to use; the whole triggering mechanism | parsed |
| `when_to_use` | extra trigger context, appended to `description` | parsed (`when-to-use` alias) |
| `version` | free-form | parsed (declarative) |
| `license` / `compatibility` / `metadata` | Agent Skills spec provenance | parsed (declarative) |
| `paths` | globs limiting automatic activation | parsed (enforced) |
| `user-invocable` | `false` hides it from the menu | parsed |
| `disable-model-invocation` | `true` blocks auto-loading | parsed |
| `allowed-tools` | **pre-approval** for the invoking turn | parsed, **no effect** (contract 234) |
| `disallowed-tools` | removes tools while active | **not parsed — dropped silently** |
| `model` / `effort` | per-skill model / effort override | not parsed |
| `context: fork` + `agent` + `background` | run in a forked subagent | not parsed |
| `hooks` | hooks registered on invocation | not parsed |
| `shell` | `bash` / `powershell` for inline shell | not parsed |
| `arguments` | named `$name` substitutions | not parsed (`${SHADOW_ARGUMENTS}` only) |
| `argument-hint` | autocomplete hint only | not parsed, harmless |

Two of these matter more than the rest because they change *permissions*:
`allowed-tools` (a grant shadow cannot honour, but which also grants nothing
the model cannot already do) and `disallowed-tools` (a restriction shadow
drops, so the model keeps the tools CC had removed). Check the second one in
every skill you port.

`tools:` sometimes appears in the frontmatter of real marketplace skills
(`claude-automation-recommender`, `claude-md-improver`). It is **not** a skill
field — it belongs to subagent definitions, CC ignores it here, and shadow's
skill loader does not parse it either. Treat such a skill as having no tool
restriction at all, whatever the `tools:` line suggests.

The official guidance is explicit about the description: write it in **third
person**, name concrete trigger phrases, and keep the body under ~500 lines with
detail in `references/`. shadow's own skill-creator gives the same advice, so a
CC skill's description usually ports verbatim.

## Hooks

Two configuration shapes — plugin (`hooks/hooks.json`, wrapped) and settings
(`.claude/settings.json`, bare). A plugin's file is the wrapped one:

```json
{
  "description": "optional human note",
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Write|Edit",
        "hooks": [
          { "type": "command",
            "command": "bash ${CLAUDE_PLUGIN_ROOT}/hooks/validate.sh",
            "timeout": 30 }
        ]
      }
    ]
  }
}
```

- `matcher` is a `|`-joined tool-name alternation; omit it to match everything.
- `timeout` is seconds.
- The hook entry's `type` is `command` or `prompt`.

`prompt` type (CC only — shadow has no equivalent):

```json
{ "type": "prompt",
  "prompt": "Validate file write safety. Return 'approve' or 'deny'.",
  "timeout": 15 }
```

Supported on `Stop`, `SubagentStop`, `UserPromptSubmit`, `PreToolUse`.

### Hook stdin

```json
{
  "session_id": "abc123",
  "transcript_path": "/path/to/transcript.jsonl",
  "cwd": "/current/working/dir",
  "permission_mode": "ask",
  "hook_event_name": "PreToolUse",
  "tool_name": "Write",
  "tool_input": { "file_path": "…", "content": "…" }
}
```

Per-event extras: `PostToolUse` adds `tool_result`; `UserPromptSubmit` adds
`user_prompt`; `Stop`/`SubagentStop` add `reason`.

`transcript_path` is a real file the hook is expected to read. Real plugins do:
`ralph-loop` greps it for `"role":"assistant"`, takes the last 100 lines, and
parses the final text block with `jq`.

### Hook stdout / exit codes

| Exit | Effect |
|---|---|
| `0` | success, stdout visible in the transcript |
| `2` | **blocking** — stderr is fed back to the model |
| other | non-blocking error |

Structured output rides stdout as JSON:

```json
{ "decision": "approve|block",
  "reason": "…",
  "systemMessage": "extra context for Claude",
  "continue": true,
  "suppressOutput": false }
```

and for `PreToolUse` specifically:

```json
{ "hookSpecificOutput": {
    "permissionDecision": "allow|deny|ask",
    "updatedInput": { "field": "modified" } } }
```

### Hook environment

| Variable | Available in |
|---|---|
| `CLAUDE_PROJECT_DIR` | all command hooks |
| `CLAUDE_PLUGIN_ROOT` | all command hooks |
| `CLAUDE_ENV_FILE` | `SessionStart` only — append `export K=V` lines to persist env |
| `CLAUDE_CODE_REMOTE` | when running remotely |

## MCP

`.mcp.json` at plugin root is a **bare map** (no wrapper):

```json
{ "playwright": { "command": "npx", "args": ["@playwright/mcp@latest"] } }
```

Three transports, each with its own spelling:

```json
{ "local":  { "command": "node", "args": ["server.js"], "env": { "K": "V" } },
  "hosted": { "type": "sse",  "url": "https://mcp.example.com/sse" },
  "http":   { "type": "http", "url": "https://mcp.example.com/api" } }
```

`env` is a **JSON object** here — different from shadow's `KEY=VALUE` array.

## Marketplace (`marketplace.json`)

The distribution layer, not part of a plugin. `.claude-plugin/marketplace.json`
in a marketplace repo lists plugins with `name`, `description`, `author`,
`category` and a `source`:

```json
{ "source": "git-subdir",
  "url": "https://github.com/org/plugins.git",
  "path": "plugins/api-security-testing",
  "ref": "v1.5.5",
  "sha": "faf5305…" }
```

shadow has no marketplace concept. A ported plugin is a local directory the
operator copies into place.
