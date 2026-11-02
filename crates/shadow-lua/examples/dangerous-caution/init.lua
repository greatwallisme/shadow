-- dangerous-caution: pre_tool_use 危险命令门（入口 / 装配层）。
--
-- 由来（2026-10-26）：我在一次重构里对已被 `git mv` 的文件跑了
-- `git checkout <path>`，把 300 多行改动静默回退——因为那条命令还原的是
-- **暂存区**而不是 HEAD。教训不是"我以后不用 checkout"，而是**危险命令在
-- 执行前必须被拦一次**：让模型停下来判断"这条真的该跑吗、它到底做什么"。
-- rm / reset --hard / 管道进 shell 之类同理。
--
-- 本文件只做三件事：装配规则、判定、渲染 reason。规则本身按类别住在
-- lib/rules/<类别>.lua 里（清单见 lib/catalog.lua），匹配辅助与判定引擎在
-- lib/core.lua。加一条规则不需要碰这个文件。
--
-- 挂 pre_tool_use：这个面只有 block / rewrite 两个杠杆（`allowed_decisions`），
-- 没有 feedback。block 的 reason 会作为工具结果回灌给模型
-- （core 的 `backfill_hook_denials` 渲染成 `tool denied: <reason>`），
-- 所以这里渲染的 reason 就是模型会读到的那段话。
--
-- 两段式，避免把正常开发流程拦死：
--   1. 命中高危模式 → BLOCK，reason 说明「命中什么 / 后果 / 该怎么做」；
--   2. 模型据 reason 自检后认为确有必要 → 在命令里带上完整 marker 重试，
--      插件看到 marker 即放行（必须整段短语，单个词不算，防止侥幸通过）。
--
-- 设计纪律：
--   - 外层 pcall 全包，任何异常一律放行——插件绝不能打断 agent 循环；
--   - 只在 pre_tool_use + bash 面生效，其它工具零开销直接放行；
--   - 不解析 shell AST：这是**提示性门**，靠模式召回危险形状，不做语义判定；
--     宁可漏报也不误杀（误杀会让模型绕过这道门）；
--   - 每条规则给出具体后果与可执行的替代做法，而不是"这个命令很危险"。
--   - 例外是**本文件自身失败**：pcall 兜不住的是 VM 级失败（脚本被期限杀掉、
--     返回值不是合法 UTF-8 之类），那时决策根本不存在。这道门对此必须按
--     "不知道"而不是按"没命中"处理——注册时声明 failure = "block" 与
--     on_timeout = "block"，宿主便拒绝执行，而不是把一次故障读成放行。

local core = require("lib.core")
local install_rules = require("lib.catalog")

-- 确认标记：模型看过 reason 后，把完整 marker 写进命令重试即放行。
local MARKER = "DANGEROUS-CAUTION-ACK"

-- 命中明细的行帽：一次只讲前 N 条，避免 reason 过长淹没工具结果。
local MAX_HITS = 6

-- 原命令回显的字节帽。
local MAX_COMMAND_BYTES = 400

-- 装配：registry 建一次，全部类别往里登记。
local registry = core.new_registry()
install_rules(registry)

-- 注册期自检：任何一条正则编译失败都要**大声报出来**，而不是让它变成
-- 永不命中的死规则。报错走 shadow.terminal.write（加载期诊断面），
-- 不影响插件继续工作——其余规则照常生效。
do
  local broken = registry:compile_gate()
  for _, pattern in ipairs(broken) do
    shadow.terminal.write(
      "dangerous-caution: rule pattern failed to compile and will never match: " .. pattern
    )
  end
end

local function acknowledged(command)
  local ok, hit = pcall(shadow.regex.is_match, MARKER, command)
  return ok and hit == true
end

-- reason 是模型读到的那段话：命中项、各自后果、替代做法、如何确认放行。
local function build_reason(hits, command)
  local total = #hits
  local shown = total
  if shown > MAX_HITS then
    shown = MAX_HITS
  end
  local lines = {}
  lines[#lines + 1] = string.format(
    "Dangerous command blocked BEFORE execution (%d rule(s) matched). "
      .. "Check whether this command is really the one you want to run.",
    total
  )
  for index = 1, shown do
    local entry = hits[index]
    lines[#lines + 1] = string.format(
      "  [%d/%d] %s\n      risk: %s\n      safer: %s",
      index,
      total,
      entry.id,
      entry.risk,
      entry.hint
    )
  end
  if total > shown then
    lines[#lines + 1] = string.format("  … and %d more rule(s) matched", total - shown)
  end
  lines[#lines + 1] = "  Nothing was executed; no file was changed."
  lines[#lines + 1] = "  If it really is the right command, re-issue it with `# "
    .. MARKER
    .. "` appended, and state in your reply what you verified first."
  local flattened = command:gsub("\n", " ⏎ ")
  flattened = core.truncate_utf8(flattened, MAX_COMMAND_BYTES)
  lines[#lines + 1] = "  Command: " .. flattened
  return table.concat(lines, "\n")
end

--- 从 hook args 里取出要审查的 bash 命令；不是本门负责的面则返回 nil。
local function command_of(args)
  local decoded_ok, payload = pcall(shadow.json.decode, args.context)
  if not decoded_ok or type(payload) ~= "table" then
    return nil
  end
  if payload.event ~= "pre_tool_use" or payload.tool_name ~= "bash" then
    return nil
  end
  local tool_input = payload.tool_input
  if type(tool_input) ~= "table" then
    return nil
  end
  local command = tool_input.command
  if type(command) ~= "string" or command == "" then
    return nil
  end
  return command
end

shadow.register_hook("pre_tool_use", function(args)
  -- 外层全包：解析或判定出任何异常都放行，绝不打断 agent 循环。
  local ok, verdict = pcall(function()
    local command = command_of(args)
    if not command then
      return nil
    end
    if acknowledged(command) then
      return nil
    end
    local hits = core.evaluate(registry, command)
    if #hits == 0 then
      return nil
    end
    -- 返回 table：宿主适配器序列化成 JSON 并以 exit 2 上报，
    -- pre_tool_use 的 blocked 决策因此生效（见 LuaHookCallable::call）。
    return { decision = "blocked", reason = build_reason(hits, command) }
  end)
  if not ok then
    return nil
  end
  return verdict
end, "caution-gate", { failure = "block", on_timeout = "block" })
