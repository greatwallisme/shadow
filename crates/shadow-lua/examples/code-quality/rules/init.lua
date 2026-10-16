-- code-quality 规则库：CC code-quality.sh 十语言 check_* 函数族的 lua 1:1 移植。
-- 保真单位 = CC 的一条 grep 表达式（alternation 整体首中即计，一行最多计一次）；
-- 报文文案与 CC 逐字同形。性能形：gates 由整文件内容预筛一次（触发词全文不存在的
-- 规则组整组跳过），行内只用 plain find / 两三段 seq / 少量 Lua pattern，零正则编译。

local rules = {}

local MARKERS = { "todo", "fixme", "xxx", "hack", "placeholder" }

-- 整组 gate 的词条（case-insensitive 规则查 lower 全文，case-sensitive 查原文）。
-- gate 必须保守：词条不在全文出现时对应规则组结构性不可能命中。
local GATES = {
  python = {
    markers = MARKERS,
    notimpl = { "implement" },
    mockdata = { "mock", "fake", "dummy", "placeholder", "hardcode" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work", "inefficient" },
    defer = { "for now", "coming soon", "implement" },
    stub = { "stub", "placeholder", "empty" },
    hardcoded = { "hardcoded", "hard", "magic", "testing" },
    general = { "placeholder", "mock", "dummy", "fake", "stub" },
    debug_orig = { "print(", "pprint(", "pp(", "pdb.", "breakpoint(", "import pdb" },
  },
  js_ts = {
    markers = MARKERS,
    notimpl = { "implement", "throw new error" },
    mockdata = { "mock", "fake", "dummy", "placeholder", "hardcode" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work", "inefficient" },
    defer = { "for now", "coming soon", "implement", "@ts-ignore", "@ts-nocheck" },
    stub = { "stub", "placeholder", "empty" },
    hardcoded = { "hardcoded", "hard", "magic", "testing", "todo", "fixme", "hack", "xxx" },
    general = { "placeholder", "mock", "dummy", "fake", "stub" },
    debug_orig = { "debugger" },
  },
  java = {
    markers = MARKERS,
    notimpl_orig = { "throw new NotImplementedException", "throw new UnsupportedOperationException" },
    notimpl = { "implement" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic" },
    debug_orig = { "System.out.print", "System.err.print", "printStackTrace()" },
  },
  c_cpp = {
    markers = MARKERS,
    notimpl = { "implement", "__builtin_unreachable", "__assert(", "assert(false)", "#error" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic", "testing" },
    debug_orig = { "printf(", "std::cout", "fprintf(", "std::cerr", "std::println", "std::print" },
  },
  go = {
    markers = MARKERS,
    notimpl = { "implement", "panic(", "log.fatal" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic" },
    debug_orig = { "fmt.Print", "log.Print", ".Println(", ".Printf(" },
  },
  rust = {
    markers = MARKERS,
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    hardcoded = { "stub", "placeholder", "hard", "magic", "testing", "fixme", "hack" },
    debug_orig = { "println!", "dbg!(", "eprintln!", "eprint!" },
    struct = { "use", "todo!(", "unimplemented!(", "unreachable!(", "panic!(", "#![allow", "#![expect" },
  },
  ruby = {
    markers = MARKERS,
    notimpl = { "implement" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic" },
  },
  php = {
    markers = MARKERS,
    notimpl = { "implement", "throw new" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic" },
    debug_orig = { "var_dump(", "print_r(", "echo", "die(", "var_export(", "var_debug", "dd(", "dump(" },
  },
  swift = {
    markers = MARKERS,
    notimpl = { "implement", "fatalerror" },
    fatal_orig = { "fatalError(", "preconditionFailure(", "assertionFailure(" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic" },
    debug_orig = { "print(", "debugPrint(", "dump(", "NSLog" },
  },
  kotlin = {
    markers = MARKERS,
    notimpl_orig = { "TODO(", "NotImplementedError" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic" },
    debug_orig = { "println(", "print(" },
  },
  csharp = {
    markers = MARKERS,
    notimpl_orig = { "throw new NotImplementedException", "throw new NotSupportedException" },
    mockdata = { "mock", "fake", "dummy", "placeholder" },
    simplified = { "simplif", "for now", "temporar", "quick" },
    refactor = { "refactor", "not optimal", "suboptimal", "work" },
    stub = { "stub", "placeholder", "hardcoded", "hard", "magic" },
    directive = { "#pragma", "#if" },
    debug_orig = { "Console.Write", "Console.Print", "Debug.Write" },
  },
}

local function has(text, token)
  return text:find(token, 1, true) ~= nil
end

-- a.*b 同行两段序（plain find 两跳，避免逐行正则编译）。
local function seq(text, a, b)
  local p = text:find(a, 1, true)
  if not p then
    return false
  end
  return text:find(b, p + #a, true) ~= nil
end

local function seq3(text, a, b, c)
  local p = text:find(a, 1, true)
  if not p then
    return false
  end
  local q = text:find(b, p + #a, true)
  if not q then
    return false
  end
  return text:find(c, q + #b, true) ~= nil
end

local function any(text, tokens)
  if not tokens then
    return false
  end
  for _, token in ipairs(tokens) do
    if text:find(token, 1, true) then
      return true
    end
  end
  return false
end

-- CC `grep -o '{' | wc -l` 的无分配等价。
local function count_char(text, ch)
  local n, pos = 0, 1
  while true do
    local p = text:find(ch, pos, true)
    if not p then
      return n
    end
    n = n + 1
    pos = p + 1
  end
end

local function earliest_head(low, heads)
  local best
  for _, head in ipairs(heads) do
    local p = low:find(head, 1, true)
    if p and (not best or p < best) then
      best = p
    end
  end
  return best
end

-- lower 保字节长度，low 与 orig 位置一一对应；从原文截取注释保大小写。
local function extract_comment(low, orig, heads)
  local pos = earliest_head(low, heads)
  if not pos then
    return nil
  end
  return (orig:sub(pos):gsub("^%s+", ""))
end

-- CC 注释 marker 计数：todo 优先，次 fixme，其余入 placeholder。
local function marker_counter(text_low)
  if text_low:find("todo", 1, true) then
    return "todo"
  end
  if text_low:find("fixme", 1, true) then
    return "fixme"
  end
  return "placeholder"
end

local function comment_marker_rule(low, orig, heads, report, line_no)
  local best
  for _, head in ipairs(heads) do
    local hp = low:find(head, 1, true)
    if hp then
      for _, m in ipairs(MARKERS) do
        if low:find(m, hp + #head, true) then
          if not best or hp < best then
            best = hp
          end
          break
        end
      end
    end
  end
  if best then
    local comment = (orig:sub(best):gsub("^%s+", ""))
    report(line_no, comment, marker_counter(comment:lower()))
  end
end

-- CC python marker 计数怪癖：对整行数 marker 词出现次数（grep -o 每处一行），
-- case 恰匹到单个 TODO/FIXME 才入对应计数，其余（含多词同行）全入 placeholder。
local function py_marker_rule(low, orig, report, line_no)
  local pos = 1
  while true do
    local s, e = low:find("#%s*", pos)
    if not s then
      return
    end
    for _, m in ipairs(MARKERS) do
      if low:find(m, e + 1, true) == e + 1 then
        local total, only = 0, nil
        for _, tok in ipairs(MARKERS) do
          local from = 1
          while true do
            local p = low:find(tok, from, true)
            if not p then
              break
            end
            total = total + 1
            only = tok
            from = p + #tok
          end
        end
        local counter = "placeholder"
        if total == 1 and only == "todo" then
          counter = "todo"
        elseif total == 1 and only == "fixme" then
          counter = "fixme"
        end
        report(line_no, "Marker: " .. orig:sub(s), counter)
        return
      end
    end
    pos = e + 1
  end
end

local function mockdata_rule(low, report, line_no, with_hardcode)
  if seq(low, "mock", "data") or seq(low, "fake", "data")
    or seq(low, "dummy", "data") or seq(low, "placeholder", "data")
    or (with_hardcode and seq3(low, "test", "data", "hardcode")) then
    report(line_no, "Mock/fake data placeholder", "placeholder")
  end
end

-- temporar 已覆盖 temporary.*solution（y 或 .y 都以 temporar 起头），version/hack 按语言变体；
-- rust 是 CC 全表唯一不用裸 temporar 的语言（仅 temporary.*solution 全形），经变体关裸词开全形。
local function simplified_rule(low, report, line_no, variants)
  local hit = has(low, "simplified") or seq(low, "simplify", "later")
    or (variants.version and seq(low, "simplify", "version"))
    or (variants.temporar ~= false and has(low, "temporar"))
    or (variants.temporary_solution and seq(low, "temporary", "solution"))
    or has(low, "for now") or has(low, "quick fix") or seq(low, "quick", "dirty")
    or (variants.hack and seq(low, "quick", "hack"))
  if hit then
    report(line_no, "Simplified/temporary code", "placeholder")
  end
end

local function refactor_rule(low, report, line_no, variants)
  local hit = seq(low, "should", "refactor") or seq(low, "refactor", "later")
    or (variants.need and seq(low, "need", "refactor"))
    or has(low, "not optimal") or has(low, "suboptimal")
    or (variants.inefficient and seq3(low, "inefficient", "but", "work"))
    or has(low, "workaround") or (variants.work_around and seq(low, "work", "around"))
  if hit then
    report(line_no, "Refactor/workaround marker", "placeholder")
  end
end

local function defer_rule(low, report, line_no, ts)
  local hit = has(low, "skip for now") or has(low, "ignore for now")
    or has(low, "coming soon") or seq3(low, "will", "implement", "later")
  if ts then
    hit = hit or has(low, "@ts-ignore") or has(low, "@ts-nocheck")
  end
  if hit then
    report(line_no, ts and "Deferred implementation or TS ignore" or "Deferred implementation", "placeholder")
  end
end

-- stub/hardcode 合并族的共享实现；extra 为语言特有替身（lua pattern/boolean）。
local function stub_hard_rule(low, report, line_no, message, extra)
  local hit = has(low, "stub") or has(low, "hardcoded") or low:find("hard.code")
    or seq(low, "magic", "number")
  if not hit and extra then
    hit = extra()
  end
  if hit then
    report(line_no, message, "placeholder")
  end
end

-- CC `^\s*(pub\s+)?(async\s+)?(unsafe\s+)?fn\s+\w+`：lua pattern 不支持组量化
-- （`(x)?` 的 ? 会被当字面问号），按序消耗可选前缀词复刻同语义。
local function fn_line(orig)
  local lead = orig:match("^%s*") or ""
  local rest = orig:sub(#lead + 1)
  for _, keyword in ipairs({ "pub", "async", "unsafe" }) do
    if rest:sub(1, #keyword) == keyword then
      local after = rest:sub(#keyword + 1)
      local ws = after:match("^%s+")
      if not ws then
        return false
      end
      rest = after:sub(#ws + 1)
    end
  end
  return rest:find("^fn%s+%w+") ~= nil
end

-- CC check_rust 的上下文状态机（1:1 含其怪癖：cfg(test) 一旦置位不复位、
-- 命中行跳过括号计数、fn 行把 test-function 态复位）。
local function rust_context(state, orig)
  if orig:find("#[cfg(test)]", 1, true) then
    state.in_test_module = true
    return
  end
  if state.in_test_module and orig:find("^%s*mod%s+%w+%s*{") then
    return
  end
  if orig:find("#[test]", 1, true) or orig:find("#[tokio::test]", 1, true)
    or orig:find("#[async_std::test]", 1, true) then
    state.in_test_function = true
    return
  end
  if fn_line(orig) then
    state.in_function = true
    if state.in_test_function then
      state.in_test_function = false
    end
  end
  local open = count_char(orig, "{")
  if open > 0 then
    state.brace_depth = state.brace_depth + open
  end
  local close = count_char(orig, "}")
  if close > 0 then
    state.brace_depth = state.brace_depth - close
    if state.brace_depth == 0 and state.in_function then
      state.in_function = false
    end
  end
end

local checkers = {}

checkers.python = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "print(") or has(orig, "pprint(") or has(orig, "pp(")
    or has(orig, "pdb.") or has(orig, "breakpoint(") or has(orig, "import pdb")) then
    report(line_no, "Found print/debug statement", "debug")
  end
  if orig:find("^%s*pass%s*$") then
    report(line_no, "Empty pass statement (possible placeholder)", "placeholder")
  end
  if g.markers then
    py_marker_rule(low, orig, report, line_no)
  end
  if g.notimpl and (has(low, "not implemented") or has(low, "notimplemented")
    or seq3(low, "not", "implemented", "yet") or has(low, "unimplemented")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, true)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, { version = true, hack = true })
  end
  if g.refactor then
    refactor_rule(low, report, line_no, { need = true, inefficient = true, work_around = true })
  end
  if g.defer then
    defer_rule(low, report, line_no, false)
  end
  if g.stub and (has(low, "stub") or seq(low, "placeholder", "function")
    or seq(low, "empty", "implement")) then
    report(line_no, "Stub/empty implementation", "placeholder")
  end
  if g.hardcoded and (has(low, "hardcoded") or low:find("hard.code")
    or seq(low, "magic", "number") or seq3(low, "for", "testing", "only")) then
    report(line_no, "Hardcoded value marker", "placeholder")
  end
  if g.general and (has(low, "placeholder") or has(low, "mock")
    or has(low, "dummy") or has(low, "fake") or has(low, "stub")) then
    report(line_no, "Placeholder marker found", "placeholder")
  end
end

checkers.js_ts = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and has(orig, "debugger") then
    report(line_no, "Found debugger statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "/*", "<!--" }, report, line_no)
  end
  if g.notimpl and (has(low, "not implemented") or has(low, "notimplemented")
    or seq3(low, "not", "implemented", "yet") or has(low, "unimplemented")
    or seq3(low, "throw new error", "not", "implemented")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, true)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, { version = true, hack = true })
  end
  if g.refactor then
    refactor_rule(low, report, line_no, { need = true, inefficient = true })
  end
  if g.defer then
    defer_rule(low, report, line_no, true)
  end
  if g.stub and (has(low, "stub") or seq(low, "placeholder", "function")
    or seq(low, "empty", "implement") or low:find("{%s*}.*//.*placeholder")) then
    report(line_no, "Stub/empty implementation", "placeholder")
  end
  if g.hardcoded and (has(low, "hardcoded") or low:find("hard.code")
    or seq(low, "magic", "number") or seq3(low, "for", "testing", "only")
    or seq(low, "//", "todo") or seq(low, "//", "fixme")
    or seq(low, "//", "hack") or seq(low, "//", "xxx")) then
    report(line_no, "Hardcoded value or marker", marker_counter(low))
  end
  if g.general then
    local pos = earliest_head(low, { "//", "/*" })
    if pos then
      local tail = low:sub(pos)
      if has(tail, "placeholder") or has(tail, "mock") or has(tail, "dummy")
        or has(tail, "fake") or has(tail, "stub") then
        report(line_no, (orig:sub(pos):gsub("^%s+", "")), "placeholder")
      end
    end
  end
end

checkers.java = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "System.out.print") or has(orig, "System.err.print")
    or has(orig, "printStackTrace()")) then
    report(line_no, "Found debug print statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "/*" }, report, line_no)
  end
  -- CC 这条是全表少见的 case-sensitive grep（无 -i），对原文匹配。
  if g.notimpl and (g.notimpl_orig and (has(orig, "throw new NotImplementedException")
      or has(orig, "throw new UnsupportedOperationException"))
    or orig:find("not.*implemented")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, {})
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return seq(low, "placeholder", "method")
  end)
end

checkers.c_cpp = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "printf(") or has(orig, "std::cout") or has(orig, "fprintf(")
    or has(orig, "std::cerr") or has(orig, "std::println") or has(orig, "std::print")) then
    report(line_no, "Found debug print statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "/*" }, report, line_no)
  end
  if g.notimpl and (has(low, "not implemented") or has(low, "unimplemented")
    or has(low, "__builtin_unreachable()") or has(low, "__assert(0")
    or has(low, "assert(false)") or seq(low, "#error", "todo")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, { hack = true })
  end
  if g.refactor then
    refactor_rule(low, report, line_no, { work_around = true })
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return seq(low, "placeholder", "function") or seq3(low, "for", "testing", "only")
  end)
end

checkers.go = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "fmt.Print") or has(orig, "log.Print")
    or has(orig, ".Println(") or has(orig, ".Printf(")) then
    report(line_no, "Found debug print statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//" }, report, line_no)
  end
  if g.notimpl and (has(low, "not implemented") or has(low, "unimplemented")
    or has(low, "panic(") or has(low, "log.fatal")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, {})
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return has(low, "placeholder")
  end)
end

checkers.rust = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.struct then
    rust_context(state, orig)
  end
  if g.debug_orig and (has(orig, "println!") or has(orig, "dbg!(")
    or has(orig, "eprintln!") or has(orig, "eprint!")) then
    report(line_no, "Found debug print macro", "debug")
  end
  if g.struct and orig:find("^%s*use%s+") and not state.in_test_function
    and not state.in_test_module and state.in_function and state.brace_depth > 0 then
    report(line_no, "use statement inside function body (move to file top)", "placeholder")
  end
  if g.struct and (has(orig, "todo!(") or has(orig, "unimplemented!(")) then
    local macro = orig:match("%w+!") or "todo!"
    report(line_no, macro .. " placeholder macro (never allowed)", "placeholder")
  end
  if g.struct and has(orig, "unreachable!(")
    and not low:find("_%s*=>%s*unreachable!%(")
    and not (seq(low, "//", "unreachable") or seq(low, "//", "exhaustive")
      or seq3(low, "//", "cannot", "happen"))
    and not state.in_test_function and not state.in_test_module then
    report(line_no, "unreachable! macro without exhaustive match context", "placeholder")
  end
  if g.struct and has(orig, "panic!(") and not state.in_test_function
    and not state.in_test_module
    and not (seq3(low, "//", "unwrap", "contract") or seq3(low, "//", "must", "never")
      or seq(low, "//", "invariant") or seq3(low, "//", "expect", "failed"))
    -- CC 的消息豁免是 case-sensitive（无 -i），对原文匹配；注释豁免才是 -i。
    and not orig:find('panic%(".*must') and not orig:find('panic%(".*never')
    and not orig:find('panic%(".*contract') then
    report(line_no, "panic! in production code (use Result instead)", "placeholder")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "/*" }, report, line_no)
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, { temporar = false, temporary_solution = true })
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  if g.hardcoded and (has(low, "stub") or seq(low, "placeholder", "function")
    or has(low, "hardcoded") or low:find("hard%.code") or seq(low, "magic", "number")
    or seq3(low, "for", "testing", "only") or seq(low, "//", "fixme")
    or seq(low, "//", "hack")) then
    -- rust 的 const 数字豁免（case-sensitive，对原文，CC 同形）。
    if not orig:find("^%s*pub%s+const%s+[A-Z_]+.*=.*%d")
      and not orig:find("^%s*const%s+[A-Z_]+.*=.*%d") then
      report(line_no, "Stub/hardcoded marker", "placeholder")
    end
  end
  if g.struct and (seq(low, "#![allow(", "dead_code)") or has(low, "#![expect(")) then
    report(line_no, "Compiler directive placeholder", "placeholder")
  end
end

checkers.ruby = function(state, line_no, orig, low, report)
  local g = state.gates
  -- CC `^\s*(puts|p|pp)\s`：lua 无 alternation，按首词前缀判定。
  local lead = orig:match("^%s*")
  local rest = orig:sub(#lead + 1)
  if rest:find("^puts%s") or rest:find("^pp%s") or rest:find("^p%s")
    or has(orig, "byebug") or has(orig, "debugger") or has(orig, "binding.pry") then
    report(line_no, "Found debug statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "#" }, report, line_no)
  end
  if g.notimpl and (has(low, "not implemented") or has(low, "unimplemented")
    or seq(low, "raise", "notimplemented")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, {})
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return has(low, "placeholder")
  end)
end

checkers.php = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "var_dump(") or has(orig, "print_r(") or orig:find("echo%s+%$")
    or has(orig, "die(") or has(orig, "var_export(") or has(orig, "var_debug")
    or has(orig, "dd(") or has(orig, "dump(")) then
    report(line_no, "Found debug output statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "#", "/*" }, report, line_no)
  end
  if g.notimpl and (has(low, "not implemented") or has(low, "unimplemented")
    or seq(low, "throw new", "exception")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, {})
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return has(low, "placeholder")
  end)
end

checkers.swift = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "print(") or has(orig, "debugPrint(")
    or has(orig, "dump(") or has(orig, "NSLog")) then
    report(line_no, "Found debug print statement", "debug")
  end
  if g.fatal_orig and (has(orig, "fatalError(") or has(orig, "preconditionFailure(")
    or has(orig, "assertionFailure(")) then
    report(line_no, "Fatal placeholder", "placeholder")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "/*" }, report, line_no)
  end
  if g.notimpl and (has(low, "not implemented") or has(low, "unimplemented")
    or has(low, "fatalerror")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, {})
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return has(low, "placeholder")
  end)
end

checkers.kotlin = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "println(") or has(orig, "print(")) then
    report(line_no, "Found println debug statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "/*" }, report, line_no)
  end
  if g.notimpl_orig and (has(orig, "TODO(") or has(orig, "NotImplementedError(")
    or has(orig, "throw NotImplementedError")) then
    report(line_no, "Not implemented placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, {})
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return has(low, "placeholder")
  end)
end

checkers.csharp = function(state, line_no, orig, low, report)
  local g = state.gates
  if g.debug_orig and (has(orig, "Console.Write") or has(orig, "Console.Print")
    or has(orig, "Debug.Write")) then
    report(line_no, "Found debug print statement", "debug")
  end
  if g.markers then
    comment_marker_rule(low, orig, { "//", "/*" }, report, line_no)
  end
  if g.notimpl_orig and (has(orig, "throw new NotImplementedException")
    or has(orig, "throw new NotSupportedException")) then
    report(line_no, "Exception placeholder", "placeholder")
  end
  if g.mockdata then
    mockdata_rule(low, report, line_no, false)
  end
  if g.simplified then
    simplified_rule(low, report, line_no, {})
  end
  if g.refactor then
    refactor_rule(low, report, line_no, {})
  end
  stub_hard_rule(low, report, line_no, "Stub/hardcoded marker", function()
    return has(low, "placeholder")
  end)
  if g.directive and (seq3(low, "#pragma", "warning", "disable")
    or seq3(low, "#if", "false", "#endregion")) then
    report(line_no, "Compiler directive placeholder", "placeholder")
  end
end

-- 每文件一次：预筛 gates（无任何组命中直接免扫），rust 另备状态机槽位。
function rules.checker(lang, content)
  local spec = GATES[lang]
  if not spec then
    return nil
  end
  local low_all = content:lower()
  local gates = {}
  local any_active = false
  for key, tokens in pairs(spec) do
    -- case-sensitive 组（*_orig）在 lower 全文预筛后再对原文补一遍，其余只查 lower。
    local active = any(low_all, tokens)
    if key == "debug_orig" or key == "fatal_orig" or key == "notimpl_orig" then
      active = active or any(content, tokens)
    end
    gates[key] = active
    if active then
      any_active = true
    end
  end
  -- 无 gate 词条的锚定规则（ruby debug 形态）恒开。
  if lang == "ruby" then
    gates.debug_orig = true
    any_active = true
  end
  if not any_active then
    return nil
  end
  local state = { gates = gates }
  if lang == "rust" then
    state.in_test_function = false
    state.in_test_module = false
    state.in_function = false
    state.brace_depth = 0
  end
  local check = checkers[lang]
  return function(line_no, orig, low, report)
    check(state, line_no, orig, low, report)
  end
end

return rules
