# Worked ports

Four shapes, each taken from a real plugin in the official marketplace. Read
the shape that matches the plugin in front of you; the cuts are the same every
time.

## Shape 1 — hook-only guard (command hook, bash script)

The commonest CC plugin: one `PreToolUse` command hook that vets tool calls.

CC original:

```
guard/
├── .claude-plugin/plugin.json
└── hooks/
    ├── hooks.json
    └── validate.sh
```

```json
{ "hooks": { "PreToolUse": [
    { "matcher": "Bash",
      "hooks": [ { "type": "command",
                   "command": "bash ${CLAUDE_PLUGIN_ROOT}/hooks/validate.sh",
                   "timeout": 10 } ] } ] } }
```

Two shadow answers, and the choice depends on whether the script needs to see
the context document or keep state.

**A. Keep the script, move to a shadow shell hook** — faithful, cheapest:

```toml
# shadow.toml — a hooks command is a security key, so this belongs in
# .shadow.local/shadow.toml or the global layer, never the project layer.
[hooks.pre_tool_use]
command = "bash /abs/path/to/guard/hooks/validate.sh"
matcher = "bash*"
timeout_ms = 10000
name = "guard"
```

The script reads JSON on stdin in both harnesses, so the stdin parsing survives.
What changes:

- `CLAUDE_PLUGIN_ROOT` is not set. Use an absolute path or a path relative to
  the session cwd.
- The context document keys differ (`tool_input` stays, `transcript_path` is
  gone).
- Exit code 2 still blocks; the `hookSpecificOutput` shape does not exist, so a
  script emitting it must be changed to `{"decision":"block","reason":"…"}` or
  `{"decision":"blocked","reason":"…"}`.

**B. Rewrite in Lua** — needed when the logic wants the context document
directly, or wants cross-call state:

```lua
-- ~/.shadow/lua/guard/init.lua   (global tier if it spawns anything)
shadow.register_hook("pre_tool_use", function(args)
  local ok, ctx = pcall(shadow.json.decode, args.context)
  if not ok or ctx.tool_name ~= "bash" then return nil end
  local cmd = ctx.command or ""
  if cmd:find("rm -rf", 1, true) then
    return { decision = "blocked", reason = "recursive delete refused" }
  end
  return nil
end, "guard")
```

`matcher` disappears: `register_hook` has no matcher, so the tool-name check is
the plugin's own `if`. This is the one place where the CC config is *simpler*
than the shadow config, and forgetting it means the hook inspects every tool.

The reason text is the model-facing channel on `pre_tool_use` — a veto's reason
becomes the tool result `tool denied: <reason>`. Write the guidance there.

## Shape 2 — command with inline execution

CC command that runs a script and splices its output into the prompt. From
`ralph-loop/commands/ralph-loop.md`:

```markdown
---
description: "Start Ralph Loop in current session"
argument-hint: "PROMPT [--max-iterations N] [--completion-promise TEXT]"
allowed-tools: ["Bash(${CLAUDE_PLUGIN_ROOT}/scripts/setup-ralph-loop.sh:*)"]
---
# Ralph Loop Command

Execute the setup script to initialize the Ralph loop:

```!
"${CLAUDE_PLUGIN_ROOT}/scripts/setup-ralph-loop.sh" $ARGUMENTS
```

Please work on the task. …
```

Nothing on that face exists in shadow markdown commands: no `!` execution, no
`$ARGUMENTS` positional expansion, no skill-scoped `allowed-tools`
pre-approval. The last one is a *convenience* loss, not a boundary loss: CC's
field exists so the script runs without a prompt, and shadow's approval gate
(`permissions.mode` plus the `shadow.rules` command prefixes) is
session-scoped. Check whether the script's command is already allowed by
`shadow.rules` before calling it a cut — if it is, there is nothing to port.
The port is a Lua command:

```lua
-- .shadow/lua/ralph-loop/init.lua  (global tier: it spawns a script)
shadow.register_command("ralph-loop", function(args)
  local raw = (args and args.args) or ""
  if raw == "" then
    return "usage: /ralph-loop PROMPT [--max-iterations N] [--completion-promise TEXT]"
  end
  -- global tier only: shadow.process does not exist for project plugins
  local ok, out = pcall(shadow.process.run, "./scripts/setup-ralph-loop.sh " .. raw)
  if not ok then
    return "ralph-loop setup failed: " .. tostring(out)
  end
  return out .. "\n\nPlease work on the task. …"
end)
```

Three things to get right:

- **The return text REPLACES the operator's message.** Whatever comes back is
  the whole user prompt for that turn, so the request has to lead.
- `args.args` is the raw text after the command name — the operator's words are
  only reachable there.
- Command registration is operator-only and interactive; `run` / `rpc` / `serve`
  warn that commands are registered but unconsumed.

## Shape 3 — self-looping stop hook

`ralph-loop/hooks/stop-hook.sh` is the hardest shape in the marketplace: a bash
hook that parses a state file's frontmatter with `sed`, isolates sessions by
`session_id`, reads the **transcript** to find the last assistant text, checks a
`<promise>` tag with `perl`, atomically rewrites the iteration counter, and
prints `{"decision":"block","reason":<prompt>,"systemMessage":<note>}`.

It is portable, but only if the rewrite keeps all six behaviours. The trap is
that a Lua rewrite looks easy and silently drops three of them.

What maps:

| CC mechanism | shadow |
|---|---|
| `{"decision":"block","reason":prompt}` on Stop | `{decision="block", reason=prompt}` on `stop` — the reason re-enters as the continuation instruction |
| `systemMessage` | fold into the reason (one channel only) |
| `iteration` / `max_iterations` counters in a state file | a state file in the **module directory** (new files cannot land in the project) |
| `session_id` isolation | `ctx.session_id` in the context document |
| `transcript_path` + `jq` to read the last assistant text | **NO EQUIVALENT — this is the cut that kills the port** (see below) |
| `sed` frontmatter parsing | there is no frontmatter helper in the stdlib — write a small line parser, or store the state as JSON |
| atomic rewrite via temp file + `mv` | **no rename face** — read, rewrite in place |

### The transcript read does not port

CC hooks read `transcript_path` to see what the model has said *so far*. shadow
writes the session file in one batch at the turn boundary, so a `stop` hook
sees a session file that still lacks this turn's assistant text. Measured on a
real binary:

```
stop-time view : files=1 asst=0 user=1     <- zero assistant_text rows
after the turn : assistant_text appears twice
```

`ralph-loop`'s whole completion check — grep the transcript for the last
assistant block, pull the `<promise>` tag, compare with `completion_promise` —
therefore has no replacement. The honest port options are:

1. **Require the model to signal through another channel.** A tool the model
   calls (`register_tool("loop_done", …)`) is a real signal: it lands before
   `stop` fires and the hook can read the plugin's own state file. This changes
   the plugin's contract — the prompt must tell the model to call the tool — so
   it is a rewrite, not a port.
2. **Port the loop without the completion check**: iterate a fixed number of
   times. Loses the promise gate entirely.
3. **Reject the port.** For a plugin whose entire value is "detect that the
   model really finished", this is the honest answer.

Cross-session reads are different and DO work: a catch-up face reading
*previous* sessions sees complete files. It is only the current turn that is
not yet on disk.

A cut you must state: the harness caps `stop` at **5 consecutive continuations
per turn**; the 6th emits `hook_failed { hook = "stop-continuation-cap" }` and
the turn completes. A loop plugin whose own `max_iterations` is higher than 5
will be cut off by the harness first.

## Shape 4 — plan-file plugin (hooks + commands + a tool)

`planning-with-files` is the richest shape: a skill describing a workflow, six
lifecycle hooks, an injector script, and a completion gate — all operating on
`task_plan.md` / `progress.md` / `findings.md` in the project.

The port is most of a rewrite, and the reason is the CC-vs-shadow information
model rather than any missing API:

| CC piece | shadow re-expression |
|---|---|
| `UserPromptSubmit` injector shell script | `user_prompt_submit` Lua hook returning a string (the injection face) |
| `PostToolUse` nudge after `Write`/`Edit` | `post_tool_use` Lua hook returning `{decision="block", reason=…}` (feedback) |
| `Stop` completion gate | `stop` Lua hook, release with `nil` |
| `/plan`, `/session-catchup` commands | Lua `register_command`, or markdown + `${SHADOW_ARGUMENTS}` |
| editing the plan file | a model-callable `register_tool`, since the model cannot run shell in a project-tier plugin |
| reading the session store for catch-up | `.shadow/sessions/*.jsonl` under the project root — previous sessions only, never the current turn |

Two disciplines that come out of this shape and apply to any port:

**Cache discipline is mandatory, not optional.** Every injected byte after a
tool result or a prompt starts a provider cache miss from that point. Any hook
that injects must fingerprint its body and return `nil` when nothing changed.
The harness's steady-state target is ≥99% prefix hit rate; a plugin that
injects a timestamp every turn destroys it.

**Shared on-disk formats stay byte-exact.** The plan files are read by the
original CC plugin and the shadow port. `### Phase`, `**Status:** complete` and
`- [x]` are the contract. Reword one and the two harnesses silently stop
agreeing — which looks like "the port has a bug" for weeks.

## The cut list format

Every port ends with one. Keep it short and concrete:

```
CUT  prompt-type PreToolUse hook -> rewritten as a deterministic Lua rule.
     Lost: judgment about intent. Affects: "validate-bash" on ambiguous commands.
CUT  $1 positional argument -> whole-string ${SHADOW_ARGUMENTS} + a hint line.
     Affects: /deploy's second argument must now be passed as `deploy env=prod`.
CUT  transcript_path (current turn) -> NO replacement; the session file does not
     hold this turn's assistant text until the turn ends. Affects: the
     <promise> completion check; replaced by a model-called loop_done tool.
KEPT cross-session read -> .shadow/sessions/*.jsonl over PREVIOUS sessions,
     verified on a real session file (header line skipped).
```

A cut the operator cannot see is a defect; a cut stated up front is a scope
decision.
