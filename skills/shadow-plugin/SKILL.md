---
name: shadow-plugin
description: Write or fix a shadow Lua plugin — a sandboxed module in .shadow/lua that registers a tool, lifecycle hook or slash command, reads the injected context document, picks a hook event and its return value, and uses the shadow.* stdlib.
when_to_use: Use when the operator is writing, debugging or reviewing Lua plugin code for shadow — the files under .shadow/lua/, a hook on a lifecycle event, a custom tool the model calls, or a slash command. Covers why a plugin does not load, fire or inject, which hook event to pick, how to block or rewrite a tool call, what shadow.fs / shadow.regex / shadow.process can do, and how to verify it offline.
version: 1
user_invocable: true
disable_model_invocation: false
---

# shadow-plugin

A shadow plugin is one directory of Lua under `.shadow/lua/`, loaded into its
own sandboxed Lua 5.4 VM at session start. Everything a plugin can do is one of
three `shadow.register_*` calls plus the `shadow.*` standard library.

Every claim below was measured against a real shadow binary. Where the platform
limits what you can build, this file names the limit and the real boundary —
several of them cannot be worked around from Lua, and finding that out mid-build
is the usual cost.

## What a plugin can reach

| Face | Declaration | Who triggers it |
|---|---|---|
| Tool | `shadow.register_tool(name, desc, schema, fn)` | the model decides to call it |
| Hook | `shadow.register_hook(event, fn[, name[, options]])` | the harness, on a lifecycle event |
| Command | `shadow.register_command(name, fn)` | the operator types `/name ...` |

Only the tool is model-reachable. The hook fires by itself. The command is
operator-only — nothing convinces the model to invoke it.

## Step 0: the two gates, both of which fail silently

A plugin does not load unless **both** are true:

```toml
# shadow.toml — both keys, in one file; getting one wrong prints nothing
[lua]
enabled = true

[flags]
experimental_lua = true
```

Measured: with only one set, shadow starts clean, says nothing about Lua, and
simply does not register the module. There is no partial state to notice. If a
plugin "does not exist", check this first; second check is project trust — an
untrusted project's `.shadow/lua/` is skipped with one stderr line naming
`SHADOW_TRUST_PROJECT=1`.

## Step 1: the layout

```
<project>/.shadow/lua/<module>/init.lua     project tier: needs project trust
~/.shadow/lua/<module>/init.lua             global tier: operator's own
```

- One directory is one module, one VM. The entry must be `<module>/init.lua`.
- Registration happens at **load time** — top-level code. A hook registered
  inside a function that never runs is not registered.
- `require("lib.helper")` loads `<module>/lib/helper.lua` (or
  `<module>/lib/helper/init.lua`) into the same VM. Sibling modules are
  unreachable, so one module cannot depend on another by design.
- A loose `.lua` at the lua root is not loaded; it gets a named migration
  warning. Deeper nesting is fine — it is module-internal code.

Tier decides the stdlib: `shadow.process`, `shadow.http` and `shadow.vault`
exist **only** at the global tier. A project-tier plugin calling
`shadow.process` loads successfully and fails at call time with
`attempt to index a nil value (field 'process')`. Anything needing a subprocess
or an HTTP call must live in `~/.shadow/lua/`.

## Step 2: the context document — a hook's only input

Every hook gets one argument: a table with a single `context` field holding a
**JSON string** — the same document a shell hook receives on stdin.

```lua
shadow.register_hook("user_prompt_submit", function(args)
  local ok, ctx = pcall(shadow.json.decode, args.context)
  if not ok or type(ctx) ~= "table" then return nil end
  local prompt = ctx.message        -- what the operator typed
  local session = ctx.session_id    -- stable per session; the dedup key
  return "context for: " .. prompt
end, "inject")
```

Thirteen keys, always all present, absent ones `null` rather than empty
string: `event`, `tool_name`, `tool_input`, `message`, `command`, `cwd`,
`old_cwd`, `new_cwd`, `added_dir`, `dirs`, `session_id`, `effort`,
`subagent`.

Which key carries data follows the event's **payload shape**, not its name:

| Event family | Keys that carry data |
|---|---|
| tool faces (`pre_tool_use`, `post_tool_use`, `post_tool_use_failure`, `task_created`, `task_completed`) | `tool_name`, `tool_input` |
| `permission_request`, `permission_denied` | `tool_name`, `command` (the audited operation text) |
| `notification` | `message` and `command` (the same text in both) |
| `user_prompt_submit`, `user_prompt_expansion`, `pre_compact`, `post_compact`, `post_tool_batch`, `file_changed`, `config_change` | `message` |
| `cwd_changed` | `old_cwd`, `new_cwd` |
| `dir_added` | `added_dir`, `dirs` |
| `session_start`, `session_end`, `stop`, `stop_failure`, `subagent_*` | nothing — identity keys only |

`tool_input` on the post faces is the arguments **replayed by call id**, not
the result. A tool's output is not in the context document at all — read the
file yourself with `shadow.fs.read_file`.

Measured gotcha: `post_tool_use` fires on every successful call including
`TaskCreate` / `TaskUpdate`, so a hook that assumes "post means a file was
written" must check `tool_name` itself. `register_hook` has no matcher
parameter — matching is always your own `if`.

## Step 3: the return value is the decision

A hook returns `nil`, a string, or a table. Which returns *work* depends on the
event.

| Return | Meaning |
|---|---|
| `nil` | nothing; the operation proceeds |
| a string | on `user_prompt_submit` injects this text; elsewhere a plain run with no effect |
| `{ decision = "block", reason = "..." }` | veto / feedback / continuation, per the matrix |
| `{ decision = "blocked", reason = "..." }` | identical to `block` (both spellings accepted) |
| `{ decision = "rewrite", input = {...} }` | on `pre_tool_use` replaces the tool's arguments |
| any other table | JSON-serialized; on `user_prompt_submit` injected as text, elsewhere inert |
| anything else (number, boolean) | classified as a **failed** hook |

The decision matrix — measured, not inferred:

| Event | What `block` does | `rewrite`? |
|---|---|---|
| `pre_tool_use` | vetoes the call; `reason` becomes the tool result `tool denied: <reason>` | yes |
| `post_tool_use` | attaches `reason` to the model-visible tool result as feedback; the tool already ran | no |
| `stop` | the turn does not complete; `reason` re-enters as a continuation instruction | no |
| `subagent_stop` | `reason` is injected into the parent as feedback | no |
| every other event | recorded, no effect | no |

On `stop`, silence is the only release: return `nil`. There is no "announce but
allow" shape — any `{decision="block"}` is a veto whatever the reason text says,
including a reason that reads "allowing stop".

After a veto on `pre_tool_use`, the denied call never reaches the tool, so the
reason is the entire signal the model gets. Write the guidance into the reason.

### The traps

**Injection and veto are mutually exclusive on `user_prompt_submit`.** A string
injects. `{decision="block"}` classifies the run as failed and injects nothing.
Measured across all four arms: a string injects; a plain table injects as JSON;
`{decision="continue", ...}` injects as JSON; `block` injects nothing.

**Injectors compose, in registration order.** Several hooks returning text on
one event all contribute: each non-empty body becomes one labeled segment, and
the segments land in a single tail message (blank line between them) as one
`hook_context_injected` record naming every contributor. Empty output and
failed runs contribute nothing and block nobody.

**A hook that raises is a failed hook, not a release.** Unwrapped, it becomes a
`hook_failed` event reading `failed to spawn hook: lua hook callable failed:
script error: ...` and the turn continues (the default policy is
`failure = "continue"`). Wrapped in a `pcall` returning `nil`, it becomes a
silent no-op with no diagnostic at all. Wrap the body *and* log what you
swallow — the wrapper is what makes a broken rule invisible.

**A gate must declare that it fails closed.** A failed hook under the default
policy is indistinguishable from a clean pass — exactly wrong for a veto gate,
whose whole job is to say no. Declare it in the fourth `register_hook` argument:

```lua
shadow.register_hook("pre_tool_use", gate, "gate",
  { failure = "block", on_timeout = "block" })
```

| Key | Values | Default | Meaning |
|---|---|---|---|
| `failure` | `"continue"` / `"block"` | `continue` | the hook RAN BUT FAILED: proceed or refuse |
| `on_timeout` | `"pass"` / `"block"` | `pass` | the hook TIMED OUT: proceed or refuse |

Unknown keys and unknown values are registration errors, not silent no-ops: a
typo must not leave a gate that reads as closed while still failing open.
Declaring `block` on an event with no veto lever (any face but `pre_tool_use`)
warns at startup because the declaration can never take effect.

**Read your own return shape before blaming the hook logic.** A string return
must be valid UTF-8 — Lua's `#` and `string.sub` count BYTES, so cutting a
reason that contains CJK text at a byte offset splits a character, and the host
reports `lua hook returned a string that is not valid UTF-8 (...)`; the hook
fails, and under a fail-closed policy the operation is refused. Truncate on a
character boundary. A table that cannot be serialized, and a `decision` field
that is not a string, are named separately too — the three used to collapse into
one "wrong return type" message that pointed the investigation at the wrong
layer.

**The `stop` face is capped at 5 consecutive blocks per turn** by the harness.
Measured: the 6th block emits
`hook_failed { hook = "stop-continuation-cap", reason = "continuation cap 5 reached; the turn completes" }`.
A plugin's own gate should count lower than 5, otherwise the harness cap is the
only thing that ever releases.

## Step 4: the lifecycle — when each event fires

23 event names parse; not all of them fire in every entry point. Measured on
`shadow run` with a plain prompt, one tool call, a task mutation and a denied
approval:

| Event | Fires | Notes |
|---|---|---|
| `session_start` | yes | once per session, first turn only |
| `session_end` | yes | exit funnel, 10 s cap |
| `user_prompt_submit` | yes | per submitted prompt |
| `pre_tool_use` | yes | per call, awaited, can veto or rewrite |
| `post_tool_use` / `post_tool_use_failure` | yes | per successful / failed call |
| `post_tool_batch` | yes | once per resolved batch; `message` = comma-joined tool names |
| `stop` | yes | at the pure-text completion exit |
| `task_created` / `task_completed` | yes | on the built-in task tools only |
| `permission_request` / `permission_denied` | yes | when a call needs an approval decision, and when refused |
| `notification` | yes | when the harness parks for an operator answer |
| `pre_compact` / `post_compact` | yes | around a compaction round |
| `cwd_changed` / `dir_added` | yes | host-produced, awaited, 10 s cap |
| `file_changed` | yes | per externally modified file the freshness scan finds |
| `config_change` | interactive only | no producer in `run`/`serve`; that face warns at startup |
| `user_prompt_expansion` | interactive only | armed by a slash-command or MCP-prompt expansion |
| `subagent_start` / `subagent_stop` | child events forwarded into the parent turn | the `subagent` key stays `false` on the parent face |
| `stop_failure` | yes | on a provider or turn error |

Return values are discarded on `session_start`, `session_end`, `pre_compact`
and `post_compact` even though those fire — a string return there injects
nothing (verified).

Hooks are **sync only**. A background form fails loudly with
`lua hook supports sync mode only`; there is no fire-and-forget hook.

## Step 5: cache discipline — an injecting plugin must be idempotent

`user_prompt_submit` injection appends after the submitted prompt, so the
stable prefix survives. `post_tool_use` feedback appends after a tool result,
which **does** break the prefix from that point. A body that changes every turn
starts a cache miss every turn.

Fingerprint the state and return `nil` when nothing changed:

```lua
local STATE = ".plugin_state"          -- lands in the MODULE dir, see Step 6

shadow.register_hook("user_prompt_submit", function(args)
  local ok, ctx = pcall(shadow.json.decode, args.context)
  if not ok then return nil end
  local body = compose_body(ctx)
  local fp = shadow.hashing.sha256(body)
  local key = tostring(ctx.session_id) .. "\0" .. fp
  local seen_ok, seen = pcall(shadow.fs.read_file, STATE)
  if seen_ok and seen == key then return nil end
  pcall(shadow.fs.write_file, STATE, key)
  return body
end, "inject")
```

Key on `session_id` as well as content: two sessions in one project otherwise
swallow each other's injections.

## Step 6: the stdlib, and the gaps that shape designs

Fifteen modules under `shadow.*`; twelve at every tier, `process` / `http` /
`vault` global only.

| Module | Faces |
|---|---|
| `fs` | `read_file`, `write_file`, `list_dir`, `stat` |
| `path` | `join`, `basename`, `dirname` |
| `json` | `encode`, `decode` |
| `regex` | `is_match`, `find` — **Rust regex, not Lua patterns** |
| `glob` | `expand` — root-relative results |
| `time` | `now` (RFC 3339 string), `epoch` |
| `env` | `get` — allowlist `PATH`/`HOME`/`LANG`/`TMPDIR`; credential names always denied |
| `terminal` | `write` |
| `hashing` | `fnv1a` (16 hex), `sha256` (64 hex) |
| `strings` | `upper`, `lower`, `trim`, `split`, `join` |
| `compression` | `gzip_compress`, `gzip_decompress` — text only |
| `os` | `platform` |
| `process` (global) | `run`, `run_with_timeout` — platform shell, tree-killed on timeout |
| `http` (global) | `get`, `post`, `request` — non-2xx is an error, body discarded |
| `vault` (global) | `get` — an opaque handle, never the plaintext |

### The gaps (measured, not workaroundable from Lua)

| Need | Reality |
|---|---|
| create a directory | **impossible** — no mkdir anywhere; `write_file("sub/x.txt", ...)` fails with `No such file or directory` |
| append to a file | no append face — read the whole file, rewrite it |
| write a new file into the project | lands in the **module directory**, not cwd |
| rewrite an existing project file | works — an existing in-bounds file is rewritten in place |
| read env beyond the allowlist | denied, silently (`nil`) |

So plugin state lives beside `init.lua` (a dot-file in the module directory),
and any design resting on "create this directory tree" must be reshaped.

### `shadow.regex` is Rust regex

Every Lua-pattern reflex is wrong, and each mistake fails **silently** inside a
`pcall`:

| You write | Result |
|---|---|
| `%s`, `%d`, `%w` | literal characters — never matches |
| `(?!...)`, `(?=...)` | the whole pattern fails to compile |
| `%[...%]` escaping | Lua escaping; Rust wants the class unescaped |
| `\s`, `\d`, `\b` | correct |

Measured: `is_match("a%sb", "a b")` is `false`; `is_match("a\\sb", "a b")` is
`true`. Compile every pattern you ship in one throwaway probe before trusting
a rule — inside `pcall` a bad pattern is a matcher that returns `false` forever
with no error, log or diagnostic.

### Lua strings are byte strings

`text:sub(1, n)` on CJK content splits a 3-byte character, and every
`shadow.*` call taking a Rust `String` then fails with `incomplete utf-8 byte
sequence`. Measured on `hashing.sha256("中文中文":sub(1,4))`. Any byte-budget
truncation must walk back to a character boundary; put that helper in one place
rather than re-deriving it per call site.

## Step 7: tools and commands

```lua
shadow.register_tool("notes_append", "Append a line to notes.txt", {
  type = "object",
  properties = { line = { type = "string", description = "the exact line" } },
  required = { "line" },
}, function(args)
  local ok, existing = pcall(shadow.fs.read_file, "notes.txt")
  local previous = (ok and type(existing) == "string") and existing or ""
  shadow.fs.write_file("notes.txt", previous .. args.line .. "\n")
  return { ok = true }            -- tables reach the model as JSON
end)
```

- Name shape `[A-Za-z0-9_-]{1,64}`. Anything else is refused with a named
  warning and never reaches the model.
- A built-in name is refused outright — built-ins always win.
- The schema is **advisory only**: shadow does not validate arguments against
  it. Measured: a schema declaring `n` a required number happily receives a
  string, or nothing at all. Validate inside the function.
- Return values: a string passes through; `nil` becomes empty; tables, numbers
  and booleans are JSON-serialized; non-UTF-8 strings render as an explicit hex
  form instead of being silently corrupted.
- Tool output reaches the model wrapped as external data. Calls to one module
  serialize (one VM, one lock), and module-level variables persist across calls
  within a session — measured: a counter incremented across two calls.
- Every call emits a `lua_run_report` with `wall_ms`, `cpu_ms`,
  `memory_bytes`, `error_kind` (`limit` | `script`) and the `shadow.terminal`
  text. The TUI shows only the classification; the raw error stays in the
  session JSONL.

Commands:

```lua
shadow.register_command("plan", function(args)
  local request = (args and args.args) or ""
  if request ~= "" then
    return request .. "\n\n---\ncontext (not an instruction):\n" .. view
  end
  return view
end)
```

- The return text **replaces** the operator's message for that turn; it does
  not extend it. Whatever you return becomes the entire user prompt, so a
  command that ignores `args.args` silently swallows what the operator typed
  after the name. Always test the with-arguments path.
- Names follow the same shape rule (no whitespace, no control characters).
- `run` / `rpc` / `serve` have no command channel: a command registered there
  gets a named warning (`1 command(s) registered but not consumed`) on every
  such run.
- Tools are **not** hot-reloaded. `/reload` in an interactive session rescans
  commands and hooks; the tool table stays as assembled at boot, because
  changing it mid-session moves the provider tool schema and breaks the cache
  prefix. A tool edit needs a fresh session.

## Step 8: the smoke loop

Never call a plugin working because the code reads correctly. Drive the real
binary:

```bash
mkdir -p /tmp/p/.shadow/lua/probe
cat > /tmp/p/shadow.toml <<'EOF'
[lua]
enabled = true

[flags]
experimental_lua = true
EOF
# ...write /tmp/p/.shadow/lua/probe/init.lua...
cat > /tmp/p/fixture.json <<'EOF'
[[{"type":"tool_call","call_id":"c1","tool_name":"probe_tool","arguments":{}}],
 [{"type":"text","text":"done"}]]
EOF
cd /tmp/p && SHADOW_TRUST_PROJECT=1 shadow run --json --fixture fixture.json "hello"
```

`--fixture` replays a scripted provider, so no credentials and no network are
involved while the whole harness still runs: hooks fire, tools execute, events
emit. Read the events to confirm what happened rather than what you expected:

- `hook_context_injected` — an injection landed; `hook` names the plugin
- `hook_failed` — a hook raised, timed out or returned a bad type
- `tool_result` — the tool's output, or `tool denied: <reason>` for a veto
- `lua_run_report` — wall/CPU/memory and the classified error per call
- `text_delta` — the scripted replies, one per continuation round

Add `--debug` to dump the real provider request, which is how you confirm a
tool actually reached the model's table.

Startup diagnostics go to stderr with a `shadow: warning:` prefix naming the
module's `init.lua`:

| Message contains | Meaning |
|---|---|
| `no init.lua entry` | the directory has no entry file |
| `top-level scripts are no longer loaded` | a loose `.lua` at the lua root |
| `syntax error` / `runtime error` | the module failed to load; skipped, others unaffected |
| `no tool registered` | loaded, but registered nothing |
| `name violates [A-Za-z0-9_-]{1,64}` | bad tool name |
| `a built-in tool owns that name` | name collision, tool refused |
| `hook not registered (unknown hook event ...)` | typo in the event name |
| `script wrote to shadow.terminal during load` | load-time writes surface here |
| `project lua tool scripts skipped` | untrusted project |

## Step 9: templates worth reading

- `crates/shadow-lua/examples/code-quality/` — a single `post_tool_use` hook
  that scans written source and feeds problems back with `block` + `reason`.
  The smallest complete example of the feedback face.
- `crates/shadow-lua/examples/planning/` — three hooks, a slash command, a
  model-callable tool, and a `lib/` split via `require`. The template for
  anything beyond one hook.
- `crates/shadow-lua/examples/skill-forced-eval/` — one `user_prompt_submit`
  injector returning a constant instruction: the smallest complete example of
  the injection face. It is a port of a CC `UserPromptSubmit` shell hook, and
  its header names the two rewrites that port needed (a skill loads via the
  `read` tool; an agent spawns via the `task` tool).

The installed copy is separate from the source copy. Editing
`crates/shadow-lua/examples/<name>/init.lua` changes nothing on screen until it
is copied into `.shadow/lua/` — and a smoke test that skipped the copy silently
exercises the old code, which reads exactly like "my fix did not work".

For per-event payload detail, the full stdlib signature table and copy-paste
skeletons, read `references/hook-faces.md`, `references/stdlib.md` and
`references/recipes.md`. Read them when you are writing more than one hook, or
when a return value is not doing what the matrix says it should.

## Checklist

- [ ] Both gates set (`[lua] enabled`, `[flags] experimental_lua`).
- [ ] Module is a directory with `init.lua`; registration at load time.
- [ ] Hook bodies wrapped in `pcall`, and what they swallow is logged.
- [ ] Every hook named via the third argument — two unnamed hooks on one event
      are indistinguishable on every operator surface.
- [ ] Each return value matches its face's decision matrix.
- [ ] An injecting hook fingerprints its body and returns `nil` when unchanged.
- [ ] Tools validate their own arguments; the schema is advisory.
- [ ] No design resting on mkdir, append, or writing new files into the project.
- [ ] Regex uses `\s`/`\d`, unescaped classes, no look-around.
- [ ] Byte truncation walks back to a character boundary.
- [ ] Proved with `--fixture` on the real binary, by reading the events.
