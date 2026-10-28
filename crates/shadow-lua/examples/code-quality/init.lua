-- code-quality: post_tool_use 代码质量门。
-- CC `~/.claude/hooks/code-quality.sh`（PostToolUse Edit|Write|MultiEdit）的 shadow lua 移植，
-- 语义 1:1：十语言规则族、四计数（Debug/Placeholders/FIXME/TODO）、前 10 条明细、
-- block+reason 经 post_tool_use feedback 面回灌模型可见工具结果（contract 229）。
-- 性能形（CC 的病根是逐行 fork/exec grep，每行 15-20 个子进程）：
-- 整文件一次读入、全文预筛规则组、逐行单趟 lower + plain find，零子进程、零行帽。

local rules = require("rules")

-- CC matcher=Edit|Write|MultiEdit 的 shadow 对应面（shadow 写面工具 = write / edit）。
local SCAN_TOOLS = { write = true, edit = true }

local MAX_DETAILS = 10

-- CC 跳过面（bash =~ 子串语义，大小写敏感，与 CC 逐字同表）。
local SKIP_TOKENS = {
  ".min.", ".bundle.", "node_modules/", "vendor/", "venv/", ".venv/",
  "target/", ".claude/", ".md", ".sh", ".json",
}

-- CC get_file_type 同表（bash case 大小写敏感，此处同为精确匹配）。
local EXT_LANG = {
  py = "python",
  js = "js_ts", jsx = "js_ts", mjs = "js_ts", cjs = "js_ts",
  ts = "js_ts", tsx = "js_ts",
  java = "java",
  c = "c_cpp", h = "c_cpp",
  cpp = "c_cpp", cc = "c_cpp", cxx = "c_cpp", hpp = "c_cpp", hxx = "c_cpp",
  go = "go",
  rs = "rust",
  rb = "ruby",
  php = "php",
  swift = "swift",
  kt = "kotlin", kts = "kotlin",
  cs = "csharp",
}

local function skipped_path(rel)
  for _, token in ipairs(SKIP_TOKENS) do
    if rel:find(token, 1, true) then
      return true
    end
  end
  return false
end

-- tool_input 的路径通常为绝对路径；shadow.fs 拒绝对路径，须剥 cwd 前缀换算成
-- 项目相对路径。剥不掉（项目界外）与盘符路径一样不可达，放行。
local function to_relative(path, cwd)
  if path:find("^%a:[/\\]") then
    return nil
  end
  if path:sub(1, 1) == "/" then
    local prefix = cwd or ""
    if prefix:sub(-1) == "/" then
      prefix = prefix:sub(1, -2)
    end
    if #prefix > 0 and path:sub(1, #prefix) == prefix
      and path:sub(#prefix + 1, #prefix + 1) == "/" and #path > #prefix + 1 then
      return path:sub(#prefix + 2)
    end
    return nil
  end
  return path
end

local function scan(rel, lang, content)
  local counters = { debug = 0, placeholder = 0, fixme = 0, todo = 0 }
  local issues = {}
  local check = rules.checker(lang, content)
  if not check then
    return nil
  end
  local line_no = 0
  for line in content:gmatch("([^\n]*)") do
    line_no = line_no + 1
    if #line > 0 then
      local low = line:lower()
      check(line_no, line, low, function(no, message, counter)
        counters[counter] = counters[counter] + 1
        -- 明细只留前 MAX_DETAILS 条（CC 只打印前 10），其余只计数不存串。
        if #issues < MAX_DETAILS then
          issues[#issues + 1] = string.format("  → %s:%d - %s", rel, no, message)
        end
      end)
    end
  end
  local total = counters.debug + counters.placeholder + counters.fixme + counters.todo
  if total == 0 then
    return nil
  end
  -- CC 报文逐字同形：header + " |" + 每条明细前置换行，帽 10 条 + 尾注。
  local reason = string.format(
    "Code quality issues in %s (%d total), you **must** review and fix: Debug: %d, Placeholders: %d, FIXME: %d, TODO: %d",
    rel, total, counters.debug, counters.placeholder, counters.fixme, counters.todo
  )
  local details = {}
  for _, issue in ipairs(issues) do
    details[#details + 1] = "\n" .. issue
  end
  if total > MAX_DETAILS then
    details[#details + 1] = string.format("\n  ... (%d more issues)", total - MAX_DETAILS)
  end
  return { decision = "block", reason = reason .. " |" .. table.concat(details) }
end

shadow.register_hook("post_tool_use", function(args)
  local ok, payload = pcall(shadow.json.decode, args.context)
  if not ok or type(payload) ~= "table" then
    return nil
  end
  if payload.event ~= "post_tool_use" or not SCAN_TOOLS[payload.tool_name] then
    return nil
  end
  local tool_input = payload.tool_input
  if type(tool_input) ~= "table" then
    return nil
  end
  -- CC 取 `.tool_input.file_path // .tool_input.path`（file_path 优先）；
  -- shadow 写面参数键是 `path`，落在兜底臂。
  local path = tool_input.file_path or tool_input.path
  if type(path) ~= "string" or path == "" then
    return nil
  end
  local rel = to_relative(path, payload.cwd)
  if not rel or skipped_path(rel) then
    return nil
  end
  local ext = rel:match("%.([^%.]+)$")
  local lang = ext and EXT_LANG[ext]
  if not lang then
    return nil
  end
  local ok_read, content = pcall(shadow.fs.read_file, rel)
  if not ok_read or type(content) ~= "string" then
    return nil
  end
  return scan(rel, lang, content)
end, "scan")
