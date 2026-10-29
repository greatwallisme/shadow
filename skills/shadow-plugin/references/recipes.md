# Recipes — copy, paste, adapt

Five skeletons covering the shapes people actually build. Each one has been
run on a real binary; the comments call out the line that makes it work.

## 1. Inject context every turn (idempotent)

The most common plugin: put something into the model's context at the start of
a turn. The fingerprint is not optional — without it the injection changes the
turn tail every round and the provider cache stops hitting.

```lua
-- .shadow/lua/todo-inject/init.lua
local STATE = ".todo_state"        -- new files land in the MODULE dir
local TODO = "TODO.md"             -- an existing project file reads in place

local function fingerprint(text) return shadow.hashing.sha256(text) end

local function current_body()
  local ok, text = pcall(shadow.fs.read_file, TODO)
  if not ok or type(text) ~= "string" then return nil end
  local lines = {}
  for line in text:gmatch("([^\n]*)") do
    if line:find("^%- %[ %]") then lines[#lines + 1] = line end
  end
  if #lines == 0 then return nil end
  return "Open items in " .. TODO .. ":\n" .. table.concat(lines, "\n")
end

shadow.register_hook("user_prompt_submit", function(args)
  local ok, ctx = pcall(shadow.json.decode, args.context)
  if not ok or type(ctx) ~= "table" then return nil end
  local ok_body, body = pcall(current_body)
  if not ok_body or not body then return nil end
  -- session + content: two sessions in one project must not share a slot
  local key = tostring(ctx.session_id) .. "\0" .. fingerprint(body)
  local seen_ok, seen = pcall(shadow.fs.read_file, STATE)
  if seen_ok and seen == key then return nil end
  pcall(shadow.fs.write_file, STATE, key)
  return body
end, "todo-inject")
```

Why each line is there: `pcall` around every native call (a missing file is an
ERROR, not `nil`); the fingerprint keyed on `session_id`; `return nil` on
"nothing changed" so the cache stays hit.

## 2. Block a dangerous tool call and teach the model

`pre_tool_use` is the only pre-execution face. The `reason` is the whole
message the model gets — the call never runs.

```lua
-- .shadow/lua/guard/init.lua
local MARKER = "I-UNDERSTAND-THE-RISK"

shadow.register_hook("pre_tool_use", function(args)
  local ok, ctx = pcall(shadow.json.decode, args.context)
  if not ok then return nil end
  if ctx.tool_name ~= "bash" then return nil end
  local cmd = ctx.command or ""
  if cmd:find(MARKER, 1, true) then return nil end   -- acknowledged: let it through

  -- plain find, not a regex: '$' and '.' in a shell command would trip a pattern
  if cmd:find("git checkout", 1, true) and not cmd:find(" -b ", 1, true) then
    return {
      decision = "blocked",
      reason = table.concat({
        "This `git checkout <path>` would restore the STAGED version of the file,",
        "discarding everything edited since the last `git add`.",
        "On a `git mv`-renamed path it silently reverts the whole refactor.",
        "",
        "Use `git restore --source=HEAD <path>` for an explicit target, or",
        "`git diff` first to see what would be lost.",
        "If it is genuinely intended, append `" .. MARKER .. "` to the command.",
      }, "\n"),
    }
  end
  return nil
end, "git-guard")
```

Why: the reason teaches the alternative and offers an explicit escape hatch.
The marker check uses `plain = true` (`find(..., 1, true)`) so shell
metacharacters are not interpreted as Lua patterns.

## 3. Attach quality feedback after a write

```lua
-- .shadow/lua/lint/init.lua
local SCAN = { write = true, edit = true }

local function relative(path, cwd)
  if path:sub(1, 1) ~= "/" then return path end
  local prefix = (cwd or ""):gsub("/+$", "")
  if prefix ~= "" and path:sub(1, #prefix) == prefix
     and path:sub(#prefix + 1, #prefix + 1) == "/" then
    return path:sub(#prefix + 2)
  end
  return nil                     -- outside the project: nothing we can read
end

shadow.register_hook("post_tool_use", function(args)
  local ok = pcall(function()
    local ctx = shadow.json.decode(args.context)
    if not SCAN[ctx.tool_name] then return nil end
    local input = ctx.tool_input
    if type(input) ~= "table" then return nil end
    local path = input.path or input.file_path
    if type(path) ~= "string" or path == "" then return nil end
    local rel = relative(path, ctx.cwd)
    if not rel or not rel:match("%.rs$") then return nil end

    local read_ok, text = pcall(shadow.fs.read_file, rel)
    if not read_ok then return nil end

    local hits = {}
    for n, line in ipairs(text:gmatch("[^\n]*")) do
      if line:find("dbg!", 1, true) then hits[#hits + 1] = n end
    end
    if #hits == 0 then return nil end
    return {
      decision = "block",
      reason = string.format("%s: %d debugging macro call(s) at line(s) %s. Remove them.",
        rel, #hits, table.concat(hits, ", ")),
    }
  end)
  return ok
end, "dbg-macros")
```

Notes: `tool_input.path` because shadow's write tools use `path`; the
absolute-path strip because `tool_input` carries the path the model sent;
`block` on `post_tool_use` means "feedback", not "veto".

## 4. Completion gate on `stop`

```lua
-- .shadow/lua/gate/init.lua
local CAP = 3          -- the harness cap is 5; stay under it
local blocks = 0

shadow.register_hook("stop", function(args)
  if blocks >= CAP then return nil end        -- always release eventually
  local ok, ctx = pcall(shadow.json.decode, args.context)
  if not ok then return nil end

  local ok_plan, text = pcall(shadow.fs.read_file, "task_plan.md")
  if not ok_plan then return nil end
  local open = 0
  for line in text:gmatch("[^\n]*") do
    if line:find("in_progress", 1, true) then open = open + 1 end
  end
  if open == 0 then return nil end            -- nothing left: release

  blocks = blocks + 1
  return {
    decision = "block",
    reason = string.format(
      "task_plan.md still has %d phase(s) in_progress. Mark each one complete or " ..
      "move it back to pending before ending the turn.", open),
  }
end, "completion-gate")
```

The two release paths are what make this survivable: the counter and the
"nothing open" check. A gate with only a counter pins every turn to the cap.

## 5. A model-callable tool, with its own validation

```lua
-- .shadow/lua/plan-edit/init.lua
shadow.register_tool(
  "plan_set_status",
  "Set one phase's status in task_plan.md. Other bytes are preserved.",
  {
    type = "object",
    properties = {
      phase = { type = "string", description = "Exact phase heading text" },
      status = {
        type = "string",
        description = "pending | in_progress | complete",
        enum = { "pending", "in_progress", "complete" },
      },
    },
    required = { "phase", "status" },
  },
  function(args)
    -- the schema is advisory: validate here or a wrong type reaches your code
    local phase, status = args.phase, args.status
    if type(phase) ~= "string" or phase == "" then
      return "error: `phase` must be a non-empty string"
    end
    if status ~= "pending" and status ~= "in_progress" and status ~= "complete" then
      return "error: `status` must be pending, in_progress or complete"
    end

    local ok, text = pcall(shadow.fs.read_file, "task_plan.md")
    if not ok then return "error: task_plan.md is not readable" end

    local out, replaced = {}, false
    for line in (text .. "\n"):gmatch("([^\n]*)\n") do
      if line == phase then
        out[#out + 1] = line
      elseif not replaced and line:find("**Status:**", 1, true) and #out > 0
             and out[#out]:sub(1, 3) == "###" then
        out[#out + 1] = "**Status:** " .. status
        replaced = true
      else
        out[#out + 1] = line
      end
    end
    if not replaced then
      return "no phase matched `" .. phase .. "`; nothing was written"
    end
    shadow.fs.write_file("task_plan.md", table.concat(out, "\n"))
    return { updated = phase, status = status }
  end
)
```

Notes: the return is a table, so the model receives JSON. Error strings are
returned rather than raised — a raised error still reaches the model but as a
classified `tool <name> failed: script error: ...` wrapper, which is noisier
and carries a stack trace. Returning a plain sentence is usually better.

State caveat: `replaced` guards against writing a second `**Status:**` line,
but the phase-matching rule here is deliberately naive. Match whatever your
file format actually guarantees, and test the no-match path — it must not
write.

## 6. Debugging a plugin that does not fire

```bash
# 1. is it even loading? both gates, trust, and a deliberate terminal write
cat > /tmp/p/.shadow/lua/probe/init.lua <<'EOF'
shadow.terminal.write("LOADED probe")
shadow.register_tool("probe_ok", "probe", { type = "object", properties = {} },
  function() return "reachable" end)
EOF
cd /tmp/p && SHADOW_TRUST_PROJECT=1 shadow run --json --fixture fixture.json "x" 2>&1 >/dev/null | grep -i 'lua\|probe'
# stderr naming "probe/init.lua: script wrote to shadow.terminal during load"
# proves the file was found AND executed.

# 2. does the model see the tool?
cd /tmp/p && SHADOW_TRUST_PROJECT=1 shadow run --debug --json --fixture fixture.json "x" 2>&1 >/dev/null \
  | grep -o '"name":"probe_ok"' | head -1

# 3. did the hook fire? write one file per event — write_file TRUNCATES,
#    so a shared log file keeps only the last hit and looks like "never fired"
```

Step 3 is worth spelling out because it cost a full round to notice: a hook
that does `write_file("fired.log", event .. "\n")` for every event leaves
exactly one event in the file, and reading it makes the other 22 look dead.
Use one file per event, or read-modify-write (there is no append face).
