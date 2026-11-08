-- skill-forced-eval：每次提交提示后强制模型先评估、再激活、最后动手。
--
-- 上游是 CC 的 `~/.claude/hooks/skill-forced-eval-hook.sh`（settings.json 的
-- UserPromptSubmit 钩子）。CC 那边由 shell 往 stdout 打一段固定规程，宿主管道
-- 把它当附加上下文追加在提交原文之后；shadow 这边同一个面是 lua 注入器，
-- 字符串返回即正文。
--
-- 三处必须改写的宿主差异（照抄 CC 原文会让模型去找不存在的工具）：
--   1. CC 的 Skill(name) 工具在 shadow 不存在——技能靠 read 工具打开
--      <available_skills> 里那一行给出的 SKILL.md 路径来装载。
--   2. CC 的 Agent(name) 在 shadow 就是 task 工具，agent 名走参数
--      {"agent": "<name>", "prompt": "<the task>"}。
--   3. shadow 的两份清单是 <available_skills> 与 <available_agents>，都可能为空
--      （无自定义 agent 时整段不渲染），所以「没有可评估项」必须是一条合法路径。

local INSTRUCTION = table.concat({
  "INSTRUCTION: MANDATORY SKILL/AGENT ACTIVATION SEQUENCE",
  "",
  "Step 1 - EVALUATE (do this in your response):",
  "For each skill in <available_skills>, state: [skill-name] - YES/NO - [reason]",
  "For each agent in <available_agents>, state: [agent-name] - YES/NO - [reason]",
  "A listing that is absent or empty means there is nothing to evaluate on that face.",
  "",
  "Step 2 - ACTIVATE (do this immediately after Step 1):",
  "IF any skill is YES: use the read tool on that skill's SKILL.md at the load path",
  "the listing gives, then follow its instructions.",
  "IF any agent is YES: call the task tool with",
  '{"agent": "<name>", "prompt": "<the task>"}.',
  'IF nothing is YES: state "No skills/agents needed" and proceed.',
  "",
  "Step 3 - IMPLEMENT:",
  "Only after Step 2 is complete, proceed with implementation.",
  "",
  "CRITICAL: you MUST activate in Step 2. The evaluation in Step 1 is WORTHLESS",
  "unless something is actually loaded or spawned by Step 2; do not skip from",
  "Step 1 straight to implementation.",
}, "\n")

-- 注入面纪律：字符串返回即正文，宿主统一清洗与包裹；hook 抛错会被当成失败钩子
-- 对待，所以整段包 pcall 并在失败时返回 nil——少一次提醒，不打断回合。
shadow.register_hook("user_prompt_submit", function(args)
  local ok, result = pcall(function()
    if type(args) ~= "table" or type(args.context) ~= "string" then
      return nil
    end
    local decoded_ok, payload = pcall(shadow.json.decode, args.context)
    if not decoded_ok or type(payload) ~= "table" then
      return nil
    end
    return INSTRUCTION
  end)
  if not ok then
    return nil
  end
  return result
end, "forced-eval")
