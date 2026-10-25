-- planning-with-files 的 shadow lua 移植：task_plan.md 解析。
--
-- 与 CC 版保持字节级兼容的判定标记（这是跨工具共读同一份计划的唯一前提）：
--   - 阶段标题 `### Phase`（check-complete.sh 的 grep -c "### Phase"）
--   - 状态字面量 `**Status:** complete` / `**Status:** in_progress` /
--     `**Status:** pending`（grep -F 精确匹配，翻译模板也保留英文 token）
--   - 勾选框 `- [x]` / `- [ ]`
-- 绝不改这些拼写：改一个字节就无法与 CC 共用计划文件。

local plan = {}

local STATUS_COMPLETE = "**Status:** complete"
local STATUS_IN_PROGRESS = "**Status:** in_progress"
local STATUS_PENDING = "**Status:** pending"

-- 逐行切分。lua 的 gmatch("([^\n]*)") 在尾随换行处会多给一个空串，
-- 这里统一用显式循环，保证行数与原文件一致（行号用于明细定位）。
local function lines_of(text)
  local lines = {}
  local start = 1
  while true do
    local nl = text:find("\n", start, true)
    if not nl then
      lines[#lines + 1] = text:sub(start)
      break
    end
    lines[#lines + 1] = text:sub(start, nl - 1)
    start = nl + 1
  end
  return lines
end

local function strip_cr(line)
  if line:sub(-1) == "\r" then
    return line:sub(1, -2)
  end
  return line
end

-- 计划的结构化视图。
--
-- 返回表：
--   title        = 首个 `# ` 标题行
--   goal         = `## Goal` 段正文（去空行，首段）
--   next_step    = `## Next Step` 段正文
--   current      = `## Current Phase` 段正文
--   phases       = { {heading=, status=, body=}, ... } 按文档序
--   total/complete/in_progress/pending = 计数
--   checked      = `- [x]` 行数（并行写守卫的进度信号）
--   structured   = 是否存在 `### Phase` 标题（无则回退 head 视图）
function plan.parse(text)
  local lines = lines_of(text or "")
  local view = {
    title = "",
    goal = "",
    next_step = "",
    current = "",
    phases = {},
    decision_rows = {},
    total = 0,
    complete = 0,
    in_progress = 0,
    pending = 0,
    checked = 0,
    structured = false,
  }

  -- 段名 → 累积缓冲。只有 Goal / Next Step / Current Phase 三段要正文。
  local section = nil
  local buffers = { goal = {}, next_step = {}, current = {} }
  local current_phase = nil
  -- Decisions Made 表格的数据行（跳过表头与分隔行）。
  local in_decisions = false
  local decision_header_seen = false
  local decision_sep_seen = false

  for _, raw in ipairs(lines) do
    local line = strip_cr(raw)
    local trimmed = line:gsub("^%s+", ""):gsub("%s+$", "")

    if view.title == "" and line:match("^#%s") then
      view.title = trimmed
    end

    -- 二级标题切换段落。标题行本身不计入正文（下面用 `is_heading` 跳过）。
    local is_heading = false
    if line:match("^##%s") then
      is_heading = true
      local name = trimmed:gsub("^##%s*", "")
      if name == "Goal" then
        section = "goal"
      elseif name == "Next Step" then
        section = "next_step"
      elseif name == "Current Phase" then
        section = "current"
      elseif name == "Decisions Made" then
        section = nil
        in_decisions = true
      else
        section = nil
        in_decisions = false
      end
    end

    -- Decisions Made 的表格数据行：前两行是表头与分隔行。
    if in_decisions and trimmed:match("^|") then
      if not decision_header_seen then
        decision_header_seen = true
      elseif not decision_sep_seen then
        decision_sep_seen = true
      else
        view.decision_rows[#view.decision_rows + 1] = trimmed
      end
    end

    -- 阶段标题：开一个新阶段，文本随后的状态行决定其状态。
    if trimmed:match("^###%s+Phase") then
      view.structured = true
      current_phase = {
        heading = trimmed:gsub("^###%s*", ""),
        status = "unknown",
        body = {},
      }
      view.phases[#view.phases + 1] = current_phase
      view.total = view.total + 1
      section = nil
    end

    -- 阶段内的状态行。
    if current_phase then
      if trimmed:find(STATUS_COMPLETE, 1, true) then
        -- 一个阶段只认第一次出现的状态行（混排时首个胜）。
        if current_phase.status == "unknown" then
          current_phase.status = "complete"
        end
      elseif trimmed:find(STATUS_IN_PROGRESS, 1, true) then
        if current_phase.status == "unknown" then
          current_phase.status = "in_progress"
        end
      elseif trimmed:find(STATUS_PENDING, 1, true) then
        if current_phase.status == "unknown" then
          current_phase.status = "pending"
        end
      end
      if line:match("^%s*%-%s") then
        current_phase.body[#current_phase.body + 1] = line
      end
    end

    -- 勾选框计数（并行写守卫的信号：正常工作时只增不减）。
    --
    -- 2026-10-25 修正：原写法 `%[xX%]` 把方括号转义成**字面量**，要求文本里
    -- 真的出现 `[xX]` 三个字符，于是 checked 恒为 0（实测 match=false）。字符
    -- 类必须写在未转义的方括号里：`%[[xX]%]` = 字面 `[` + 集合{x,X} + 字面 `]`。
    -- 影响面：并行写守卫的"勾选数下降"信号此前从未生效，stop 门的进展信号
    -- 也只剩 complete 一项。
    if line:match("^%s*%-%s*%[[xX]%]") then
      view.checked = view.checked + 1
    end

    -- 段落正文累积。标题行本身不进正文（否则 `## Goal` 会在包裹体里出现两次）。
    if section and buffers[section] and not is_heading and line:match("%S") then
      buffers[section][#buffers[section] + 1] = line
    end
  end

  for _, phase in ipairs(view.phases) do
    if phase.status == "complete" then
      view.complete = view.complete + 1
    elseif phase.status == "in_progress" then
      view.in_progress = view.in_progress + 1
    elseif phase.status == "pending" then
      view.pending = view.pending + 1
    end
  end

  local function join(tbl, limit)
    local out = {}
    for index, line in ipairs(tbl) do
      if limit and index > limit then
        break
      end
      out[#out + 1] = line
    end
    return table.concat(out, "\n")
  end
  view.goal = join(buffers.goal, 6)
  view.next_step = join(buffers.next_step, 4)
  view.current = join(buffers.current, 2)

  return view
end

-- 首个 in_progress 阶段的标题（stop 门禁的 reason 只带名字，不带正文）。
function plan.first_in_progress(view)
  for _, phase in ipairs(view.phases) do
    if phase.status == "in_progress" then
      return phase.heading
    end
  end
  return nil
end

-- 全部阶段完成（无阶段时不算完成——CC issue #191：无 `### Phase` 不是“0/0 完成”）。
function plan.all_complete(view)
  return view.total > 0 and view.complete == view.total
end

plan.STATUS_COMPLETE = STATUS_COMPLETE
plan.STATUS_IN_PROGRESS = STATUS_IN_PROGRESS
plan.STATUS_PENDING = STATUS_PENDING

return plan
