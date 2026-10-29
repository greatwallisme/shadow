---
name: cc-plugin-port
description: Port a Claude Code plugin to shadow — read its plugin.json, commands, agents, skills, hooks and .mcp.json, map each component onto shadow's native faces, and know which CC features have no shadow equivalent before promising a faithful port.
when_to_use: Use when the operator asks to migrate, port or reimplement a Claude Code plugin (or marketplace entry) for shadow, asks whether a CC plugin can be ported, or asks what a CC component like PreToolUse, $ARGUMENTS, CLAUDE_PLUGIN_ROOT or .mcp.json corresponds to in shadow. Also use before promising "1:1 port" of any CC plugin.
version: 1
user_invocable: true
disable_model_invocation: false
---

# cc-plugin-port

A Claude Code plugin is a directory of six conventional component
directories plus a manifest. shadow has no plugin format at all — everything a
plugin can do is assembled from four separate shadow faces that live in
different places and load through different code paths.

So a port is never a format conversion. It is a **re-composition**: each CC
component is re-expressed in whichever shadow face can carry it, and the
components that have no carrier become an explicit, operator-visible cut.

Never say "ported 1:1" before checking every row of the surface map. A CC
plugin whose logic lives in a `prompt`-type hook cannot be ported faithfully,
because shadow has no prompt hook — and discovering that after the work is
done is the usual cost.

## The surface map

| CC component | Where it lives | shadow carrier | Fidelity |
|---|---|---|---|
| `plugin.json` manifest | `.claude-plugin/plugin.json` | none — no manifest exists | the fields become docs |
| Commands | `commands/*.md` | `.shadow/commands/*.md` (markdown) or a Lua `register_command` | high, with argument caveats |
| Agents | `agents/*.md` | `.shadow/agents/*.md` | high |
| Skills | `skills/<name>/SKILL.md` | `.shadow/skills/<name>/SKILL.md` | highest of the six |
| Hooks | `hooks/hooks.json` + scripts | `[hooks.<event>]` in `shadow.toml`, or a Lua `register_hook` | **partial — this is where ports break** |
| MCP servers | `.mcp.json` | `[mcp.servers.<name>]` in `shadow.toml` | high, config-shape only |
| `scripts/` | helper programs | unchanged, but see the reachability note | conditional |

The two right-hand columns matter more than the left. Read the rest of this
file before writing any port code.

## Ground rule: what a port is allowed to change

- The **plugin's own file formats** are free to become shadow file formats.
  No cross-harness consumer reads them.
- **Files the plugin shares with other tools** are frozen. A plugin that reads
  `task_plan.md`, a lint config, a TODO file, or an issue tracker is reading
  someone else's format — keep it byte-exact (`### Phase`, `**Status:** complete`,
  `- [x]`). Rewording a marker so the shadow port reads more naturally silently
  breaks the two-way workflow.
- **Behaviour the harness cannot express is a cut, not a simplification.**
  Deleting a feature to make the port tidy is forbidden; replacing it with a
  weaker mechanism while claiming parity is worse. Name the cut, name why, and
  let the operator decide.

## Commands

CC: `commands/<name>.md`, the file stem is `/<name>`, body is the prompt,
frontmatter carries `description`, `model`, `argument-hint`, and — since CC
merged custom commands into skills — the same tool fields a skill has:
`allowed-tools` and `disallowed-tools`. What they mean is spelled out under
Skills below; the short version is that `allowed-tools` **pre-approves** and
`disallowed-tools` **restricts**, and shadow only half-carries the first.

shadow: `.shadow/commands/<name>.md` with the same shape, or a Lua
`shadow.register_command`.

```markdown
---
description: Review the current diff for security issues
---
Review the following diff. Arguments were: ${SHADOW_ARGUMENTS}
```

The substitutions differ, and this is the part that silently corrupts ports:

| CC | shadow |
|---|---|
| `$ARGUMENTS` (all args, one string) | `${SHADOW_ARGUMENTS}` |
| `$1`, `$2` (positional) | **no equivalent** — take the whole string and split in Lua |
| `` !`cmd` `` (inline shell, output spliced into the prompt) | **no equivalent** in markdown commands |
| `${CLAUDE_PLUGIN_ROOT}` | `${SHADOW_SKILL_DIR}` on the command face |
| `${CLAUDE_PROJECT_DIR}` | `${SHADOW_PROJECT_DIR}` |
| `$CLAUDE_ENV_FILE` | **no equivalent** |

Two consequences that decide the port's shape:

**Inline `!` execution must move into a Lua command.** A CC command like
`Run tests: !\`npm test $1\`` runs the command and pastes the output into the
prompt. In shadow that has to be a `shadow.register_command` returning the
assembled text — the markdown face cannot execute anything. Port such a
command to Lua, not to a markdown file with the backticks left in.

**Positional arguments are gone.** A CC command using `$1` and `$2` must
either take `${SHADOW_ARGUMENTS}` whole and parse it, or grow `argument-hint`
in the description. A silent `${SHADOW_ARGUMENTS}`-less command swallows
whatever the operator typed — the return text of a Lua command *replaces* the
user message.

`allowed-tools` is **not** a restriction in CC and must not be described as
one. Read it out of the official skills page: "Tools Claude can use without
asking permission during the turn that invokes this skill. The grant clears
when you send your next message … **It does not restrict which tools are
available**: every tool remains callable." So in CC a skill's `allowed-tools`
is a turn-scoped **pre-approval** (it suppresses permission prompts), and the
field that actually restricts is `disallowed-tools` — "Tools removed from
Claude's available pool while this skill is active".

The scoped form is the load-bearing half of a pre-approval:

```yaml
allowed-tools: Bash(git add *) Bash(git commit *)
```

That pattern exists so a skill can run a bundled script with no prompt
(`Bash(${CLAUDE_SKILL_DIR}/scripts/render.sh *)`). It is a *permission
shortcut*, not a boundary.

shadow has neither half for skills:

- `allowed-tools` — parsed and carried on the activation record, **gates
  nothing** (contract 234 retired the 217 enforcement; the field is
  declarative). Since CC's own semantics are "pre-approve", the shadow field
  is a *weaker* relative of a real CC feature, not a same-named restriction.
- `disallowed-tools` — **not parsed at all**. It is not in shadow's skill key
  list, so it falls into the `_ => {}` arm and is dropped silently, with no
  diagnostic. A CC skill that removed `WebSearch`/`AskUserQuestion` for an
  autonomous loop ports with that removal *gone*.

So the honest port cost of a CC skill's tool fields is:

| CC field | shadow | what to do |
|---|---|---|
| `allowed-tools: Read Grep` | parsed, no effect | drop it; it granted nothing you need |
| `allowed-tools: Bash(script *)` | parsed, no effect | harmless **only if** shadow would not prompt anyway |
| `disallowed-tools: WebSearch` | **silently dropped** | re-express it, or record it as a cut |

A `disallowed-tools` entry is the one that changes behaviour, because shadow
will keep offering those tools to the model. Re-express it as a
`pre_tool_use` hook that blocks by tool name, and say in the cut list that the
frontmatter form was dropped. Do not let the inventory script's silence on this
field read as "no interference" — the script only looks for the scoped
pre-approval form.

shadow's actual approval gate is orthogonal: `permissions.mode`
(`ask`/`allow`/`never`, contract 032/042) plus the `.rules` allow/deny
command-prefix layer, both session- or project-scoped. There is no
skill-scoped or command-scoped pre-approval, and adding one would be a
platform feature — not a port decision. If a CC command's whole purpose is
"run this one script without a prompt", check whether the operator's
`shadow.rules` already allows it before declaring a cut.

## Agents

CC: `agents/<name>.md` with `name`, `description`, `model`, `color`,
`tools`. shadow: `.shadow/agents/<name>.md` with a slightly different field
set.

| CC field | shadow field | note |
|---|---|---|
| `name` | `name` | both required |
| `description` | `description` | shadow also uses it as the "when to use" hint |
| `tools` | `tools` | **this is the subagent restriction field** — an allowlist, empty = all |
| `disallowedTools` | `disallowedTools` / `disallowed_tools` | shadow parses both spellings; same meaning (denylist, applied after `tools`) |
| — | `permissionMode` | `allow` / `ask` / `never` |
| `model` | **ignored** | shadow children inherit the session's provider; unknown keys are ignored silently |
| `color` | **ignored** | no TUI affordance |
| body | body | the body IS the child's system prompt |
| — | `initialPrompt` | takes precedence over the body when both exist |

**`tools` is the subagent field, not `allowed-tools`.** That is the one place
in the CC plugin surface where a tool allowlist is genuinely enforced, and it
ports faithfully: `SubagentSpec::allowed_tools` / `disallowed_tools` are
applied when the child registry is built (`shadow-core/src/subagent/mod.rs`,
admission `allowed && !denied`), independent of the retired skill gate
(contract 234 explicitly leaves this mechanism alone). So a CC agent's
`tools: Read, Grep, Glob` is the one tool restriction in a port that needs no
cut decision at all.

One asymmetry to state: `tools: []` means "all built-ins" in shadow, so a CC
agent that tried to grant nothing ends up with everything. An absent or empty
`tools` is the same value on both sides — just be explicit if the original
intent was "no tools".

`model: inherit` ports as "drop the key". Any other `model:` value is a real
cut — say so, because a CC plugin that pins a cheaper model for its subagent
was relying on that pin.

## Skills

The closest match; usually a straight directory copy.

- CC frontmatter `name` + `description` + `version` carry over verbatim.
- shadow ships `license` / `compatibility` / `metadata` as declarative
  metadata; keep them if the CC skill had them, nothing reads them.
- **`allowed-tools` / `disallowed-tools`: see the section above.** Both are
  real CC skill fields (the official skills page documents both; 10 of the
  installed marketplace skills use `allowed-tools`, 2 use `disallowed-tools`).
  shadow parses only the first, and parses it as inert metadata. The second is
  dropped with no diagnostic — grep the plugin for it and handle it explicitly.
- CC `model`, `effort`, `context`, `agent`, `background`, `hooks`, `shell`,
  `arguments`, `user-invocable: false` are **not** parsed by shadow's skill
  loader either (unknown keys hit `_ => {}`). A `context: fork` skill loses its
  forked execution; a `hooks`-declaring skill loses its hooks. Check for each
  and record it, rather than assuming a clean copy.
- **The description is the whole triggering mechanism in shadow too**, so a CC
  description written as "This skill should be used when the user asks to
  …" keeps working. Do not rewrite it into a capability statement during the
  port — that is the classic way a ported skill stops firing.
- `${CLAUDE_SKILL_DIR}` becomes `${SHADOW_SKILL_DIR}` in the body text.

Beware a trap when auditing CC plugin sources: the official marketplace has
skills whose frontmatter says `tools: Read, Glob, Grep, Bash`. `tools` is a
**subagent** field, not a skill field — those skills are malformed, and CC
ignores the key. Do not copy `tools:` into a shadow SKILL.md expecting the
shadow loader to honour it: shadow's skill loader does not parse `tools`
either. Only the agent loader does, which is the next section's table.

## Hooks — where ports break

CC hooks are configured in `hooks/hooks.json` (wrapped in `{"hooks": {...}}`)
and come in two kinds:

- **`command`** hooks: run a program, JSON on stdin, exit code 2 = block.
- **`prompt`** hooks: the harness asks a model to decide. Supported events in
  CC: `Stop`, `SubagentStop`, `UserPromptSubmit`, `PreToolUse`.

shadow has only the `command` shape, plus a Lua in-process callable. **There is
no prompt-hook equivalent.** A ported `prompt` hook must become either a
deterministic `command`/Lua rule (losing the "reason about intent" behaviour)
or a Lua hook that does its own reasoning — and the second is usually a bad
idea inside a turn. Name this cut explicitly.

### Event mapping

| CC event | shadow event | fidelity |
|---|---|---|
| `PreToolUse` | `pre_tool_use` | high — both can deny; shadow can also rewrite |
| `PostToolUse` | `post_tool_use` (ok) / `post_tool_use_failure` (failed) | **splits into two** |
| `Stop` | `stop` | high — both continue the turn on block |
| `SubagentStop` | `subagent_stop` | high |
| `UserPromptSubmit` | `user_prompt_submit` | high — both inject |
| `SessionStart` | `session_start` | fires once per session, first turn |
| `SessionEnd` | `session_end` | fires at the exit funnel |
| `PreCompact` | `pre_compact` | fires; **returns discarded** |
| `Notification` | `notification` | fires when the harness parks for an operator answer |
| — | `post_tool_batch`, `task_created`, `task_completed`, `file_changed`, `cwd_changed`, `dir_added`, `permission_request`, `permission_denied`, `stop_failure`, `config_change`, `user_prompt_expansion` | shadow-only faces with no CC source |

`PostToolUse` splitting into two events is the most commonly missed mapping: a
CC plugin whose `PostToolUse` hook handles both outcomes must register two
hooks in shadow, or it will silently stop seeing failures.

### Input mapping

CC delivers JSON on stdin with `session_id`, `transcript_path`, `cwd`,
`permission_mode`, `hook_event_name`, plus per-event fields (`tool_name`,
`tool_input`, `tool_result`, `user_prompt`, `reason`).

shadow delivers a **13-key context document** as one JSON string, and for a Lua
hook it arrives as `args.context` (decode it). Mapping:

| CC stdin field | shadow context key |
|---|---|
| `session_id` | `session_id` |
| `cwd` | `cwd` |
| `hook_event_name` | `event` |
| `tool_name` | `tool_name` |
| `tool_input` | `tool_input` |
| `user_prompt` | `message` |
| `tool_result` | **absent** — read the file, or recompute |
| `transcript_path` | **absent and NOT substitutable mid-turn** — see the warning below |
| `permission_mode` | **absent** |

### `transcript_path` has no mid-turn replacement

This is the single most dangerous assumption in a CC port, and it is worth
being blunt: a CC hook that reads `transcript_path` is reading the conversation
*as it happens*. shadow writes the session file in ONE batch at the turn
boundary, so inside a hook the file for the current turn does not yet contain
the turn's own assistant text.

Measured on a real binary (`stop` hook, two-turn fixture):

```
stop-time view : files=1 asst=0 user=1     <- assistant_text count is ZERO
after the turn : assistant_text appears twice
```

Consequences for a port:

- A `Stop` hook cannot inspect what the model just said by reading
  `.shadow/sessions/*.jsonl`. Real CC plugins do exactly this — `ralph-loop`
  greps the transcript for the last assistant block to find a `<prompt>` tag —
  so **that plugin's core mechanism does not port**.
- The session store IS readable from a plugin (the project root is a fs root),
  which is enough for a *cross-session* catch-up face: a hook that reads
  PREVIOUS sessions works, because those files are complete.
- Do not promise "we can reconstruct transcript_path from the session store"
  without saying which turn you are reading. Reading the previous turn works;
  reading the current one does not.

### Output mapping

CC hooks answer with a JSON body on stdout and exit codes (0 ok, 2 blocking).
shadow's decisions are a smaller vocabulary:

| CC output | shadow |
|---|---|
| `{"decision":"approve"}` | return `nil` |
| `{"decision":"block","reason":"..."}` | `{decision="block", reason="..."}` |
| `{"hookSpecificOutput":{"permissionDecision":"deny"}}` | `{decision="blocked", reason="..."}` on `pre_tool_use` |
| `{"hookSpecificOutput":{"updatedInput":{...}}}` | `{decision="rewrite", input={...}}` on `pre_tool_use` |
| `{"systemMessage":"..."}` | fold it into the `reason` — there is no separate channel |
| `{"continue":false}` | no equivalent; there is no "halt everything" lever |
| `suppressOutput` | no equivalent |

`systemMessage` is the one that hurts: CC keeps "the message the model sees"
and "the decision" separate, shadow has exactly one string per decision. Merge
them into the reason deliberately, and keep the text short enough that it reads
as one message.

### The `CLAUDE_PLUGIN_ROOT` / portability rule

CC insists every intra-plugin path goes through `${CLAUDE_PLUGIN_ROOT}` because
plugins install in unpredictable locations. shadow has the same requirement for
a different reason: **a Lua plugin's fs root is the module directory, and a
shell hook's cwd is the session directory.** So:

- Lua plugin: use paths **relative to the module directory**. `shadow.fs`
  resolves them against the module root, and `require("lib.x")` is module-local.
- Shell hook (`[hooks.<event>] command`): the process cwd is the session's
  working directory, so a plugin-relative path must be spelled out explicitly.
  There is no `${SHADOW_PLUGIN_ROOT}` variable.

This asymmetry is why "just shell out and use the plugin's script" usually
breaks. A helper script invoked from a Lua hook has to be reachable from the
module directory, and `shadow.process` exists only at the **global** tier
(`~/.shadow/lua/`). A project-tier Lua plugin cannot spawn a subprocess at all.

## Scripts and third-party programs

This is the decision that determines whether a port is even possible. Read it
before agreeing to port a plugin that ships `scripts/*.sh`, `*.py`, `*.js` or
a bundled CLI.

| The plugin needs | shadow can do it? |
|---|---|
| pure text transformation, file reading/writing | yes — Lua + `shadow.fs` |
| read the project's files, glob, hash, gzip | yes |
| a shell command, `git`, `jq`, `node`, `python` | **only** from a global-tier Lua plugin, or from a `[hooks.*] command` shell hook |
| a long-lived child process | no |
| bind a port, run a daemon | no |
| network calls | `shadow.http`, global tier only |
| write outside the sandbox roots | no |

So a CC plugin that is "a bash script the hook calls" has two shapes in shadow:

1. **Keep the script, call it from a shell hook.** Port
   `hooks/hooks.json` → `[hooks.<event>]` sections with `command = "bash …"`.
   The script itself is unchanged. This is faithful and is the right answer
   when the CC hook was already `command`-type.
2. **Rewrite it in Lua inside a global-tier plugin.** Needed when the logic
   must see the context document, keep state across calls, or run in-process.
   A project-tier plugin cannot do this — move the module to `~/.shadow/lua/`.

Do not promise a Lua rewrite of a script that shells out to `jq`, `perl`,
`sed -n '/^---$/,/^---$/p'` and reads the transcript file, unless the rewrite
keeps the behaviour. That shape exists in real plugins — `ralph-loop`'s
`stop-hook.sh` is exactly it — and a naive Lua rewrite drops the
frontmatter-parsing quirks, the atomic temp-file rewrite, and the
session-isolation check.

## MCP

CC: `.mcp.json` at plugin root (a bare map of server name → config) or
`mcpServers` inline in `plugin.json`.

```json
{ "playwright": { "command": "npx", "args": ["@playwright/mcp@latest"] } }
```

shadow: TOML under `[mcp.servers.<name>]`, two shapes:

```toml
[mcp.servers.playwright]              # stdio
command = "npx"
args = ["-y", "@playwright/mcp@latest"]
env = ["LOG_LEVEL=debug"]             # "KEY=VALUE" strings, not a table

[mcp.servers.docs]                    # remote
url = "http://127.0.0.1:8080/mcp"     # sse://, sse+tls:// also parse
trusted = false                        # true = tool output skips the data boundary
connect_timeout_secs = 10
```

Translation notes that bite:

- `env` is an **array of `KEY=VALUE` strings**, not a JSON object.
- `"type": "sse"` / `"type": "http"` become the **URL scheme**, not a field.
- `${CLAUDE_PLUGIN_ROOT}` in `command`/`args` has no shadow spelling; MCP
  entries are project-or-global config, so a plugin-bundled server path must
  be written as an explicit path.
- shadow MCP config is **not** per-plugin. It lives in `shadow.toml`, so a
  ported plugin's MCP servers become session-wide, not plugin-scoped. Say so:
  two ported plugins wanting different versions of one server is a conflict
  the operator has to resolve by hand.
- `trusted` defaults to `false`, which wraps tool output in the data boundary.
  A CC plugin whose MCP output was consumed as instructions needs rethinking,
  not `trusted = true`.

## The port procedure

1. **Inventory before touching anything.** Read `plugin.json`, list every
   component directory, and read each hook's `type`. The plan depends entirely
   on how many `prompt` hooks and how much script logic exists.
2. **Classify every hook**: `command` → shell hook or Lua; `prompt` → cut.
   Write the list down; the operator should see it before the work starts.
3. **Decide the tier.** Any plugin needing subprocesses must be global
   (`~/.shadow/lua/`). Project tier otherwise.
4. **Port the easy faces first** — skills (copy), agents (field map), commands
   (argument rewrite). They are mechanical and their failures are loud.
5. **Port hooks last, one at a time**, each with a driver that proves the
   decision, not the wording. A hook that returns the right prose with the
   wrong control field is the standard failure.
6. **Verify with the harness, not by reading.** `shadow-plugin`'s
   `scripts/smoke_plugin.py` drives a real binary with a scripted provider and
   shows which hooks fired, what `hook_context_injected` carried, and whether a
   tool was denied.
7. **Write the cut list.** Every feature shadow cannot express, with the reason.
   This is a deliverable, not an apology.

## Verification checklist

- [ ] Every hook's CC `type` recorded, and every `prompt` hook resolved into a
      named cut.
- [ ] `PostToolUse` split into `post_tool_use` + `post_tool_use_failure` where
      the original handled failures.
- [ ] Command positional args (`$1`, `$2`) either parsed or surfaced as a hint.
- [ ] Inline `` !`cmd` `` commands moved to Lua; no backticks left in markdown.
- [ ] `allowed-tools` dropped as the no-op it is, and **`disallowed-tools`
      handled explicitly** (shadow drops it silently; re-express or cut it).
- [ ] Agent `tools` / `disallowedTools` confirmed porting as real allow/deny
      lists (the one enforced tool surface).
- [ ] Shared on-disk formats byte-identical to the original.
- [ ] Tier chosen by whether the plugin spawns processes.
- [ ] MCP `env` converted to `KEY=VALUE` array form; scheme-not-type for remote.
- [ ] Each ported hook driven by a probe that asserts the decision.
- [ ] Cut list written and shown.

## Reference material in this skill

- `references/cc-schema.md` — the CC plugin formats as they actually appear on
  disk: every component's frontmatter/JSON fields, the hooks.json wrapper, the
  stdin JSON, the exit-code contract.
- `references/port-recipes.md` — four worked ports covering the shapes you will
  meet: a hook-only guard, a command with inline execution, a self-looping
  stop hook, and a plan-file plugin.
- `scripts/cc_plugin_inventory.py` — reads a CC plugin directory and prints the
  component inventory plus which hooks need a cut decision. Run this first.
