-- lib/core: 规则登记簿、匹配辅助与判定引擎。
--
-- 插件本体（init.lua）只做装配；每条规则住在 lib/rules/<类别>.lua 里，
-- 通过 require 拿到的 registry 句柄往这里登记。这样加一条规则 = 在对应
-- 类别文件里多一次 `registry.add{...}`，不动任何判定逻辑。
--
-- 三条硬限制写在这里，因为每条规则都会踩：
--   1. shadow.regex 是 **Rust regex**：不支持 look-around（`(?!…)` / `(?=…)`），
--      写成那样会让整条正则编译失败；而没有下面这层 pcall 兜底，失败会变成
--      "永不命中"的静默死规则。`%s` 之类 Lua 模式类也不认，要写 `\s`。
--   2. Rust regex 里 `#` 是**字面量**，块串 `[[...]]` 内不能写注释。
--   3. 正则编译失败时 `pcall` 只返回 false，没有诊断——所以每条的 pattern
--      都在注册期编译一次（见 `registry.compile_gate`）。

local core = {}

-- 一条规则：id / 后果说明 / 更安全的做法 / 匹配函数。
--
-- 匹配函数的签名是 `match(segment, skeleton)`：
--   - segment = **本规则认领的那一段命令**（已剥引号）。判定引擎按 shell
--     控制符（`;` `&&` `||` `|` `&` 换行 反引号 `$(` `<(` `>(`）把整条命令
--     切段，再逐段喂给每条规则；规则自己用 `match = core.on_command(rx, "rg")`
--     之类的包装声明"我只处理以 X 为命令词的段"。
--   - skeleton = 整行剥引号后的骨架（需要跨段视角的少数规则才用）。
--   - original = 原始命令（判定"目标里含变量"这类必须看原串的规则才用）。
--
-- 为什么要分段：早期版本每条规则拿到的是**整行**，于是一条
-- `rg -n pat f | sort -rn` 会把管道后面 `sort` 的 `-rn` 当成 rg 的 `-r`
-- 而误杀，`echo rm -rf x` 也会被 rm 规则拦下。误杀会让模型绕过这道门。
--
-- 返回 true 表示命中。

local Registry = {}
Registry.__index = Registry

--- 建一个空的规则登记簿。
function core.new_registry()
  return setmetatable({ entries = {}, patterns = {} }, Registry)
end

--- 登记一条规则。`matcher` 可以是函数，也可以是 `core.rx(pattern)` 的产物。
function Registry:add(spec)
  assert(type(spec) == "table", "rule spec must be a table")
  assert(type(spec.id) == "string" and spec.id ~= "", "rule spec needs an id")
  assert(type(spec.risk) == "string" and spec.risk ~= "", spec.id .. ": risk required")
  assert(type(spec.hint) == "string" and spec.hint ~= "", spec.id .. ": hint required")
  assert(type(spec.match) == "function", spec.id .. ": match function required")
  for _, existing in ipairs(self.entries) do
    assert(existing.id ~= spec.id, "duplicate rule id: " .. spec.id)
  end
  self.entries[#self.entries + 1] = {
    id = spec.id,
    risk = spec.risk,
    hint = spec.hint,
    match = spec.match,
  }
end

--- 登记簿里的全部规则（保持登记顺序，报告顺序因此可预测）。
function Registry:all()
  return self.entries
end

--- 记录一条需要编译期验证的正则，供 `compile_gate` 使用。
function Registry:track(pattern)
  self.patterns[#self.patterns + 1] = pattern
end

--- 逐个编译登记过的正则，返回编译失败的清单。
---
--- 这是本插件最重要的门：正则写错在运行期只会让规则永不命中，
--- 没有任何报错。`shipping a dead rule` 比"规则太吵"糟得多。
function Registry:compile_gate()
  local broken = {}
  for _, pattern in ipairs(self.patterns) do
    local ok = pcall(shadow.regex.is_match, pattern, "")
    if not ok then
      broken[#broken + 1] = pattern
    end
  end
  return broken
end

-- ---------------------------------------------------------------------------
-- 匹配辅助
-- ---------------------------------------------------------------------------

--- 便利构造：Rust regex 命中即判定。
---
--- 内部 pcall：单条规则的正则即使写坏也只让**这一条**静默不命中，
--- 不会把异常抛到 agent 循环里。写坏的正则会由 `compile_gate` 报出来。
function core.rx(pattern)
  return function(skeleton)
    local ok, hit = pcall(shadow.regex.is_match, pattern, skeleton)
    return ok and hit == true
  end
end

--- 同 `core.rx`，但同时把 pattern 登记进 `registry.patterns`。
function core.rx_tracked(registry, pattern)
  registry:track(pattern)
  return core.rx(pattern)
end

--- 命令里是否含变量展开（`$VAR` / `${VAR}` / 反引号命令替换）。
function core.has_expansion(text)
  if text:find("$", 1, true) then
    return true
  end
  if text:find("`", 1, true) then
    return true
  end
  return false
end

--- 把文本按 UTF-8 字符边界截到至多 `limit` 字节。
---
--- 不能直接 `text:sub(1, limit)`：Lua 的 `#` 与 `sub` 都按字节计，命令里一旦
--- 出现中文（一个汉字 3 字节），切点就会落在字符中间，reason 变成非法 UTF-8。
--- 宿主把这种返回值报成「返回类型不对」，pre_tool_use 于是拿不到决策——
--- **危险命令被静默放行**（2026-11-01 会话库里实测 8 次）。
---
--- 只回退到字符起点，不依赖 utf8 库：命令本身可能不是合法 UTF-8，
--- `utf8.offset` 会在非法字节上抛错，而这里必须绝不抛错。原串本身不是合法
--- UTF-8 时截断救不回来——那种形态由钩子声明的 fail-closed 兜住。
function core.truncate_utf8(text, limit)
  if #text <= limit then
    return text
  end
  local cut = limit
  while cut > 0 do
    local byte = text:byte(cut + 1)
    if byte == nil or byte < 0x80 or byte > 0xBF then
      break
    end
    cut = cut - 1
  end
  return text:sub(1, cut) .. "…"
end

--- 把命令切成按空白分隔的选项/参数词（不做 shell 解析，够用即可）。
function core.tokens(command)
  local out = {}
  for token in command:gmatch("%S+") do
    out[#out + 1] = token
  end
  return out
end

-- ---------------------------------------------------------------------------
-- 判定引擎
-- ---------------------------------------------------------------------------

--- 剥掉引号内的文字，用于「这条危险形状是不是真的在**命令位**上」的判断。
---
--- `echo 'rm -rf / is bad'`、`rg -n 'rm -rf' README.md` 里的危险串是数据
--- 不是命令，直接按整行匹配会误杀——而误杀会让模型绕过这道门。
---
--- 只做引号剥离，不做完整 shell 解析：单引号内按"到下一个同类引号为止"
--- 处理，双引号内认 `\` 转义。宁可少剥一点（多报）也不多剥（漏报）。
function core.strip_quoted(command)
  local out = {}
  local index = 1
  local length = #command
  while index <= length do
    local char = command:sub(index, index)
    if char == "'" then
      local close = command:find("'", index + 1, true)
      out[#out + 1] = " "
      index = close and close + 1 or length + 1
    elseif char == '"' then
      local cursor = index + 1
      local closed = false
      while cursor <= length do
        local inner = command:sub(cursor, cursor)
        if inner == "\\" then
          cursor = cursor + 2
        elseif inner == '"' then
          closed = true
          cursor = cursor + 1
          break
        else
          cursor = cursor + 1
        end
      end
      out[#out + 1] = " "
      index = closed and cursor or length + 1
    else
      out[#out + 1] = char
      index = index + 1
    end
  end
  return table.concat(out)
end

--- 把命令按 shell 控制符切成命令段（quote-aware）。
---
--- 切分点与 `shadow-execpolicy` 的 `split_segments` 保持同一语义：
--- `;` `|` `&` 换行 反引号 `$(` `<(` `>(`。引号内的控制符是数据不切；
--- 例外是双引号内的 `$(` / 反引号仍执行，因此照切。`$((` 是算术展开不算。
---
--- 为什么必须切段：规则只看"自己的命令段"，否则
--- `rg -n pat f | sort -rn` 里 `sort` 的 `-rn` 会被当成 rg 的 `-r` 误杀。
---
--- 这里只做"够用"的切分：不处理花括号展开、 heredoc、`case` 语法。
--- 宁可多切（多报）也不把两个命令粘成一段（漏报更糟）——但对本文件的
--- 用途（识别危险形状）多切只会导致漏掉危险形状，所以按控制符最小集切。
function core.split_segments(command)
  local segments = {}
  local current = {}
  local index = 1
  local length = #command
  local in_single = false
  local in_double = false
  while index <= length do
    local char = command:sub(index, index)
    local nxt = command:sub(index + 1, index + 1)
    if in_single then
      current[#current + 1] = char
      if char == "'" then
        in_single = false
      end
      index = index + 1
    elseif in_double then
      current[#current + 1] = char
      if char == "\\" and nxt ~= "" then
        current[#current + 1] = nxt
        index = index + 2
      elseif char == '"' then
        in_double = false
        index = index + 1
      elseif char == "`" or (char == "$" and nxt == "(" and command:sub(index + 2, index + 2) ~= "(") then
        -- 双引号内的命令替换仍然执行：在此切断，让被替换的命令成为独立段。
        segments[#segments + 1] = table.concat(current)
        current = {}
        index = index + 1
      elseif char == "$" and nxt == "(" and command:sub(index + 2, index + 2) == "(" then
        -- `$((` 算术展开：不执行命令，跳过整段。
        current[#current + 1] = nxt
        current[#current + 1] = command:sub(index + 2, index + 2)
        index = index + 3
      else
        index = index + 1
      end
    elseif char == "'" then
      in_single = true
      current[#current + 1] = char
      index = index + 1
    elseif char == '"' then
      in_double = true
      current[#current + 1] = char
      index = index + 1
    elseif char == "\\" and nxt ~= "" then
      current[#current + 1] = char
      current[#current + 1] = nxt
      index = index + 2
    elseif char == ";" or char == "|" or char == "&" or char == "\n" or char == "`" then
      segments[#segments + 1] = table.concat(current)
      current = {}
      index = index + 1
    elseif char == "$" and nxt == "(" and command:sub(index + 2, index + 2) ~= "(" then
      segments[#segments + 1] = table.concat(current)
      current = {}
      index = index + 2
    elseif (char == "<" or char == ">") and nxt == "(" then
      segments[#segments + 1] = table.concat(current)
      current = {}
      index = index + 2
    else
      current[#current + 1] = char
      index = index + 1
    end
  end
  segments[#segments + 1] = table.concat(current)
  local out = {}
  for _, segment in ipairs(segments) do
    if segment:match("%S") then
      out[#out + 1] = segment
    end
  end
  return out
end

--- 取一段命令的"命令词"：去掉前导环境变量赋值，并**穿透包装器**。
---
--- `FOO=1 rg -n x` 的命令词是 rg；`/usr/bin/rg` 按最后一段路径分量比较。
---
--- 包装器（`xargs` / `sudo` / `env` / `timeout` / `nohup` …）自己不是本插件
--- 关心的命令，真正要判的是它后面那个。不穿透会漏报：
--- `ls | xargs rg -rn pat` 的命令词若停在 xargs，rg 的 `-r` 就查不到。
--- 这是 `rg -n x f | sort -rn` 误杀的镜像面——修误报不能顺手制造漏报。
--
-- 包装器集合刻意保持小而明确：只列"后面跟的就是真正要执行的命令"的那些。
function core.command_word(segment)
  local wrappers = {
    ["xargs"] = 0, ["sudo"] = 0, ["doas"] = 0, ["env"] = 0, ["nohup"] = 0,
    ["command"] = 0, ["builtin"] = 0, ["exec"] = 0, ["time"] = 0,
    ["nice"] = 1, ["ionice"] = 1, ["timeout"] = 1, ["stdbuf"] = 1,
  }
  local rest = segment
  for _ = 1, 4 do
    local word = rest:match("^%s*(%S+)")
    if not word then
      return nil
    end
    -- 跳过 `VAR=value` 前缀。
    if word:match("^%a[%w_]*=") then
      rest = rest:match("^%s*%S+%s*(.*)$") or ""
    else
      local base = word:match("([^/\\]+)$") or word
      local skip_args = wrappers[base]
      if skip_args == nil then
        return word
      end
      rest = rest:match("^%s*%S+%s*(.*)$") or ""
      -- 包装器自己的选项（`-n1` / `-u user` / `--foo`）与它独占的参数。
      while true do
        local next_word = rest:match("^%s*(%S+)")
        if not next_word then
          return nil
        end
        if next_word:match("^%-") then
          rest = rest:match("^%s*%S+%s*(.*)$") or ""
        elseif skip_args > 0 then
          rest = rest:match("^%s*%S+%s*(.*)$") or ""
          skip_args = skip_args - 1
        else
          break
        end
      end
    end
  end
  return nil
end

--- 命令词是否就是 `name`（绝对/相对路径按最后一段分量比较）。
function core.is_command(segment, name)
  local word = core.command_word(segment)
  if not word then
    return false
  end
  local base = word:match("([^/\\]+)$") or word
  return base == name
end

--- 包装一条"只处理以某命令词开头的段"的规则。
---
--- 这是修 `rg -n x f | sort -rn` 误杀的正式做法：旧写法只问"整行里出现过
--- rg 吗"，然后扫整行所有 token，于是管道后面 `sort` 的 `-rn` 被当成 rg 的
--- `-r`。改成逐段判断后，`sort -rn` 那一段的命令词是 sort，规则直接不认领。
---
--- `names` 可以是单个命令名，也可以是命令名数组（同一个程序的多个入口名，
--- 例如 `rg` 与 `ripgrep`）。
function core.on_command(names, rx)
  local wanted = {}
  if type(names) == "string" then
    wanted[names] = true
  else
    for _, name in ipairs(names) do
      wanted[name] = true
    end
  end
  return function(segment)
    local word = core.command_word(segment)
    if not word then
      return false
    end
    local base = word:match("([^/\\]+)$") or word
    if not wanted[base] then
      return false
    end
    return rx(segment)
  end
end

--- 对一条命令求值，返回命中的规则清单（保持登记顺序）。
---
--- 每条规则的调用都单独 pcall：一条规则写坏不该让其余规则全部失效。
---
--- 每条规则对**每一个命令段**各求值一次（不是整行一次）。命中即收，
--- 同一规则命中多段也只报一条（reason 里按规则讲后果，不按段重复）。
---
--- 传给规则的第一参数是**剥过引号的段**：规则的选项扫描因此不会把
--- `rg -n 'x' f` 里那个 `'x'` 当成词，也不会把 `rg -- '-rfoo'` 里的
--- pattern 当成选项。第二参数仍是整行骨架，供需要跨段视角的规则使用。
function core.evaluate(registry, command)
  local skeleton = core.strip_quoted(command)
  local segments = {}
  for _, raw in ipairs(core.split_segments(command)) do
    segments[#segments + 1] = core.strip_quoted(raw)
  end
  local hits = {}
  for _, entry in ipairs(registry:all()) do
    local matched = false
    for _, segment in ipairs(segments) do
      local ok, hit = pcall(entry.match, segment, skeleton, command)
      if ok and hit then
        matched = true
        break
      end
    end
    if matched then
      hits[#hits + 1] = entry
    end
  end
  return hits
end

return core
