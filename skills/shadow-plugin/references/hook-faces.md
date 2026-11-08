# Hook faces — payload, return contract, caps

Per-event detail for `shadow.register_hook`. The body file has the decision
matrix; this file is the reference to read when a return value is not doing
what you expect.

Every row here was observed on a real binary with a plugin registering a hook
on all 23 events at once and logging the decoded context document per event.

## The context document

One JSON string, one argument, `args.context`. Thirteen keys, all present,
absent ones `null`:

```json
{
  "event": "pre_tool_use",
  "tool_name": "bash",
  "tool_input": {"command": "rm -rf /tmp/x"},
  "message": null,
  "command": "rm -rf /tmp/x",
  "cwd": "/home/me/proj",
  "old_cwd": null,
  "new_cwd": null,
  "added_dir": null,
  "dirs": [],
  "session_id": "01a17e0f-8522-70b3-976b-a8e7b8003f80",
  "effort": "high",
  "subagent": false
}
```

`dirs` is `[]` (an empty array), never `null`, on every event other than
`dir_added`. `effort` carries the session's effort level when one is set, and
is `null` at the default tier.

`subagent` is `false` on every hook fired from the parent loop, including the
`subagent_start` / `subagent_stop` faces — those are child lifecycle events
forwarded INTO the parent turn, not hooks dispatched from inside the child.

## Payload by event

| Event | `tool_name` | `tool_input` | `message` | `command` | other |
|---|---|---|---|---|---|
| `pre_tool_use` | yes | yes | — | yes on `bash`, else null | |
| `post_tool_use` | yes | yes (replayed) | — | yes on `bash`, else null | |
| `post_tool_use_failure` | yes | yes (replayed) | — | yes on `bash`, else null | |
| `task_created` | `TaskCreate` | null | — | — | |
| `task_completed` | `TaskUpdate` | null | — | — | |
| `permission_request` | yes | null | — | yes | |
| `permission_denied` | yes | null | — | null | |
| `notification` | — | — | the ask text | same ask text | |
| `user_prompt_submit` | — | — | the prompt | — | |
| `user_prompt_expansion` | — | — | the expanded prompt | — | |
| `post_tool_batch` | — | — | comma-joined tool names | — | |
| `pre_compact` / `post_compact` | — | — | `manual` / `auto threshold` / `auto recovery` | — | |
| `file_changed` | — | — | the file path | — | |
| `config_change` | — | — | the reload summary | — | |
| `cwd_changed` | — | — | — | — | `old_cwd`, `new_cwd` |
| `dir_added` | — | — | — | — | `added_dir`, `dirs` |
| `session_start` / `session_end` / `stop` / `stop_failure` / `subagent_*` | — | — | — | — | identity only |

`post_compact` in a `run` session is reached through the compaction round, not
through the `Compaction` event alone — a manual `/compact` and an automatic
threshold round both dispatch `pre_compact` before the summary request.

## Return contract by face

### `pre_tool_use` — veto and rewrite

```lua
-- veto
return { decision = "blocked", reason = "refusing: this deletes the worktree" }

-- rewrite (the call executes with the NEW arguments)
return { decision = "rewrite", input = { command = "echo safe" } }
```

- The `reason` of a veto reaches the model verbatim as the tool result
  `tool denied: <reason>`. It is the only channel the model has on a denied
  call — the call never runs, so nothing else is produced.
- A `rewrite` without an `input` field is not a rewrite; the original
  arguments proceed and nothing is recorded.
- A rewrite re-emits a `tool_call` event with the SAME call id and the new
  arguments, so every consumer sees what will actually execute. Measured: the
  original and rewritten `tool_call` both appear in the session stream, in
  that order.
- A rewrite does not bypass the permission gate: the rewritten command is
  evaluated by the policy like any other.

### `post_tool_use` — feedback attachment

```lua
return { decision = "block", reason = "fix the 3 placeholders you just wrote" }
```

- The tool already ran. This is an attachment, never a veto.
- The reason is sanitized, wrapped in a system-reminder, and appended to the
  model-visible tool result. Measured: the event stream carries a
  `hook_context_injected` row with
  `hook = "post_tool_use"`, `event = "post_tool_use"`, and the content
  `Contents of hook feedback from post_tool_use hook:<reason>`.
- Multiple `post_tool_use` hooks' reasons ACCUMULATE, joined by newlines — the
  `user_prompt_submit` injectors likewise compose (each body becomes its own
  labeled segment inside one tail message).
- This is the face that costs cache: every attachment adds bytes after a tool
  result. Fingerprint and skip when you have nothing new to say.

### `stop` — continuation

```lua
return { decision = "block", reason = "phase 3 is still in_progress; finish it" }
```

- The turn does not complete; the reason re-enters the model context as a
  continuation instruction, wrapped the same way as a feedback injection.
- The harness caps this at 5 consecutive blocks per turn; the 6th emits
  `hook_failed { hook = "stop-continuation-cap" }` and the turn completes.
- Release by returning `nil`. A non-block table is not a softer release.
- Nothing you return here is shown to the operator — only the trail line
  records the run. If an explanation matters, put it in the reason of a block
  the operator will see elsewhere, or inject it on a face that surfaces text.

### `subagent_stop` — parent feedback

Same shape as `stop`, but the reason is injected into the PARENT context as
feedback, bounded by the same per-turn cap (5), with
`hook_failed { hook = "subagent-feedback-cap" }` when exceeded. The child is
already gone; nothing is resurrected.

### `user_prompt_submit` — the injection face

```lua
return "extra context for this turn"                        -- injected
return { note = "x" }                                       -- injected as JSON
return { decision = "continue", note = "x" }                -- injected as JSON
return { decision = "block", reason = "nope" }              -- NOT injected; run fails
```

- The text is appended AFTER the submitted prompt, wrapped in a
  system-reminder, never replacing what the operator wrote.
- Composition: every non-empty injector among the event's hooks contributes a
  labeled segment, in registration order, inside ONE tail message (blank line
  between segments). Empty stdout and failed runs contribute nothing.
- The injected text passes through the trusted-content sanitizer (invisible
  characters stripped, a forged `</system-reminder>` neutralized) once per
  segment.
- The persisted record is `hook_context_injected`, whose `hook` field names
  every contributing plugin label (`<module>` or `<module>#<name>`),
  comma-joined.

### Faces whose returns are discarded

`session_start`, `session_end`, `pre_compact`, `post_compact` all fire, and
all ignore what you return. Verified with a hook returning a non-empty string
on each: no injection, no failure, no operator-visible text.

## Diagnosability

| Symptom | Event emitted | Where the reason lives |
|---|---|---|
| hook raised | `hook_failed` | `reason = "failed to spawn hook: lua hook callable failed: script error: ..."` |
| hook returned a number/boolean | `hook_failed` | `"lua hook must return a string, nil or a decision table (got another type)"` |
| hook exceeded the Lua deadline | `hook_failed` | `"... sandbox limit exceeded: script timed out"` |
| hook exceeded its dispatch timeout | `hook_failed` | timed-out classification |
| stop loop hit the cap | `hook_failed` | `hook = "stop-continuation-cap"` |
| subagent feedback hit the cap | `hook_failed` | `hook = "subagent-feedback-cap"` |

The `hook` field of `hook_failed` is the plugin label, so with several plugins
installed the failing one is named.

`/status` in an interactive session shows a bounded `hooks:` panel with the
most recent runs as `<label> · <event> · exit N <duration>` — the operator's
view of attribution. Name your hooks, or several hooks on one event read
identically there.

## Timeouts and limits that apply to hooks

- The Lua sandbox deadline (`lua.timeout_secs`, default 30 s, 1..=600) bounds
  every hook call, coroutines included.
- The Lua memory ceiling (`lua.memory_mb`, default 128, 16..=1024) bounds the
  VM the hook runs in.
- The host-produced faces (`session_end`, `cwd_changed`, `dir_added`) carry a
  10 s outer cap; exceeding it produces a warning line, never a blocked exit.
- `pre_tool_use` is awaited inline: its cost lands directly in the turn's tool
  path. `post_tool_use` and `stop` are also awaited. `session_end` and the
  observability faces (`task_*`, `post_tool_batch`, `notification`,
  `file_changed`) are backgrounded.
