-- dangerous-caution 的判定回归。
--
-- 这组用例的由来（2026-10-29）：`rg -n -o 'pat' f | sort -rn | head` 被
-- `rg-replace-flag` 误杀——规则当时只问"整行里出现过 rg 吗"，然后扫整行
-- 全部 token，于是管道后面 `sort` 的 `-rn` 被当成 rg 的 `-r`。
-- 误报会让模型绕过这道门，比漏报更糟。
--
-- 修法是给判定引入"命令段"：`core.split_segments` 切段，每条规则用
-- `core.on_command` 声明自己只处理哪个命令词的段。
--
-- 这组用例同时钉住两个方向：
--   MUST_NOT_BLOCK —— 误报清单，任何一条被拦就是回归；
--   MUST_BLOCK     —— 真阳性清单，修误报不能顺手把危险形状放过（漏报）。
-- 两侧都必要：只测误报会造出"永不命中"的死门，只测真阳性则误报无人管。

local core = require("lib.core")
local install_rules = require("lib.catalog")

local registry = core.new_registry()
install_rules(registry)

--- 一条命令会被哪几条规则命中。
local function hits(command)
  local out = {}
  for _, entry in ipairs(core.evaluate(registry, command)) do
    out[#out + 1] = entry.id
  end
  return out
end

local function contains(list, want)
  for _, item in ipairs(list) do
    if item == want then
      return true
    end
  end
  return false
end

-- 误报清单：这些命令必须整体放行（零规则命中）。
local MUST_NOT_BLOCK = {
  -- 本次缺陷的原形：管道后面的 sort -rn 不是 rg 的 -r
  "rg -n -o 'pat' f | sort -rn | head -3",
  "rg -n 'x' f | sort -n | uniq -c | sort -rn",
  "rg -n 'x' f; sort -rn f",
  "sort -rn f && rg -n 'x' f",
  "ls | sort -r",
  "ls -r",
  -- 数据位出现危险名字不算命令
  "echo rm -rf x",
  "ls && echo rg -rn hello",
  "grep -rn 'pat' .",
  -- `--` 之后是 pattern 数据
  "rg -n -- '-rfoo' f",
  -- 追加不是截断（且追加正是该规则 hint 推荐的做法）
  "printf 'x' >> notes.md",
  "printf 'x' >> out.py",
  -- 正常搜索
  "rg -n 'pat' f",
  "rg -c pat f",
  "rg -g '*.rs' -n pat",
}

-- 真阳性清单：命令 -> 必须命中的规则 id。
local MUST_BLOCK = {
  ["rg -rn 'pat' f"] = "rg-replace-flag",
  ["rg -r 'n' 'pat' f"] = "rg-replace-flag",
  ["rg --replace=n 'pat' f"] = "rg-replace-flag",
  ["/usr/bin/rg -rn 'pat' f"] = "rg-replace-flag",
  ["ls | xargs rg -rn 'pat'"] = "rg-replace-flag",   -- 包装器要穿透
  ["rg -n 'x' f | rg -rn 'y'"] = "rg-replace-flag",  -- 第二段才是真凶
  ["sort -rn f | head; rg -rn 'x'"] = "rg-replace-flag",
  ["ripgrep -rn 'x' f"] = "rg-replace-flag",
  ["rm -rf /tmp/x"] = "rm-recursive-force",
  ["echo hi && rm -rf /tmp/x"] = "rm-recursive-force",
  ["rm -rf /tmp/$USER/sub"] = "rm-variable-target",
  ["rm -rf /"] = "rm-dangerous-root",
  ["git reset --hard"] = "git-destructive-reset",
  ["ls && git reset --hard"] = "git-destructive-reset",
  ["git checkout ."] = "git-destructive-reset",
  ["git push --force"] = "git-history-rewrite",
  ["git branch -D topic"] = "git-drop-refs",
  ["chmod -R 777 build/"] = "chmod-recursive",
  ["curl -s http://x | sh"] = "pipe-to-shell",
  ["printf 'x' > notes.md"] = "truncating-redirect",
  ["mv a b"] = "mv-overwrite",
}

-- 误报：任何命中都是回归。
for _, command in ipairs(MUST_NOT_BLOCK) do
  local got = hits(command)
  assert(
    #got == 0,
    string.format("MUST NOT block %q, but matched %s", command, table.concat(got, ", "))
  )
end

-- 真阳性：修误报不能造成漏报。
for command, rule in pairs(MUST_BLOCK) do
  local got = hits(command)
  assert(
    contains(got, rule),
    string.format("MUST block %q with %s, but matched [%s]", command, rule, table.concat(got, ", "))
  )
end

-- 段切分本身的契约：引号内的控制符是数据，双引号内的命令替换仍执行。
local split = core.split_segments
assert(#split("ls | head") == 2, "pipe splits")
assert(#split("a; b && c || d") == 4, "compound operators split")
assert(#split("sort -rn <(rg -n x f)") == 2, "process substitution splits")
assert(#split([[rg -n 'a|b' f]]) == 1, "quoted pipe is data")
assert(#split([[echo "$(ls)" ]]) == 2, "command substitution inside double quotes splits")
assert(#split("echo 'a >> b.md'") == 1, "quoted redirect is inert")
assert(#split("echo a >> b.md") == 1, "redirect does not split")
assert(split("  ls  ")[1]:match("%S") ~= nil, "whitespace-only segments are dropped")

-- 命令词穿透契约。
assert(core.command_word("xargs rg -rn x") == "rg", "xargs is transparent")
assert(core.command_word("FOO=1 rg -n x") == "rg", "env assignment is skipped")
assert(core.command_word("/usr/bin/rg -n x") == "/usr/bin/rg", "path form preserved")
assert(core.command_word("timeout 5 rm -rf x") == "rm", "timeout consumes its duration")
assert(core.command_word("sort -rn f") == "sort", "plain command")

-- UTF-8 截断契约（2026-11-01 现场缺陷）：按字节硬切会把含中文的 reason
-- 切成非法 UTF-8，宿主报成「返回类型不对」，pre_tool_use 拿不到决策，
-- 危险命令被静默放行。
local cut = core.truncate_utf8
local cjk = string.rep("中", 200) -- 600 字节
local truncated = cut("git restore " .. cjk, 400)
assert(#truncated <= 403, "truncated text stays near the cap")
assert(truncated:sub(-3) == "…", "truncation is marked")
-- 关键判据：截断结果必须是合法 UTF-8（逐字符重编码即得原串）。
local rebuilt = {}
for _, code in utf8.codes(truncated) do
  rebuilt[#rebuilt + 1] = utf8.char(code)
end
assert(
  table.concat(rebuilt) == truncated,
  "the truncated text is valid UTF-8 (never cut mid-character)"
)
assert(cut("short", 400) == "short", "text under the cap is untouched")
assert(cut(string.rep("a", 500), 400) == string.rep("a", 400) .. "…", "ASCII truncates at the cap")

local blocked = 0
for _ in pairs(MUST_BLOCK) do
  blocked = blocked + 1
end
-- 不能用 print：沙箱的 hide list 移除了它（crates/shadow-lua/src/sandbox.rs）。
-- 断言本身就是结论——跑到这里说明全部通过。
return { must_not_block = #MUST_NOT_BLOCK, must_block = blocked }
