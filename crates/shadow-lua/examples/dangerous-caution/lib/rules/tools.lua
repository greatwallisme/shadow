-- 规则：工具选项误用。
--
-- 这一类不破坏数据，但会产出**看起来完全合法**的假结果——危害不比删除小：
-- 伪造出的文件路径与符号会被当成检索证据引用，而且没有任何报错提示。
--
-- 每条规则的判据都必须先实测确认，不能凭印象。这里记录的实测结果：
--   `rg -r "n" "a" file`  → `foo/bnr/bnz`（每条匹配替换成 n 后打印，退出码 0）
--   `rg -nr "X" "a" file` → `1:XlphX betX`（不报错，纯粹伪造）
--   `rg -rn "X" "a" file` → `rg: a: No such file`（`-r` 吃掉 `n` 当替换串）
-- `rg --help` 里 `-r, --replace=REPLACEMENT`，且全部短选项里只有 `-r` 含 `r`，
-- 所以"短选项簇里出现 r"是精确判据。
--
-- 判据必须作用在**本命令自己的段**上。早期版本只问"整行里出现过 rg 或
-- ripgrep 吗"，随后扫描整行所有 token，于是下面这条常见管道被误杀：
--   `rg -n pat f | sort -rn | head`   ← sort 的 `-rn` 被当成 rg 的 `-r`
-- 误杀会让模型绕过这道门，比漏报更糟。现在由 `core.on_command` 把规则
-- 限定在命令词就是该程序的那一段。

local core = require("lib.core")

return function(registry)
  -- 段级判据：段内出现 --replace，或出现含 r 的短选项簇。
  local function replace_flag(segment)
    local after_separator = false
    for _, token in ipairs(core.tokens(segment)) do
      if token == "--" then
        -- `--` 之后的词一律是 pattern / path 数据：`rg -- -rfoo` 里的
        -- `-rfoo` 是合法 pattern，不是选项，不判。
        after_separator = true
      elseif not after_separator then
        if token == "--replace" or token:match("^%-%-replace=") then
          return true
        end
        -- 短选项簇：`-` 后全为字母且含 `r`（`-r` / `-rn` / `-nr`）。
        -- `--` 开头的长选项走上面的分支，此处不会误判。
        if token:match("^%-[a-zA-Z]+$") and token:find("r", 2, true) then
          return true
        end
      end
    end
    return false
  end

  registry:add({
    id = "rg-replace-flag",
    risk = "`rg -r` / `ripgrep -r` 是 `--replace`（把匹配替换后打印），不是 grep 的\"递归\"；"
      .. "输出结构正常、退出码 0，但内容已被改写，据此引用的路径与符号都是伪造的",
    hint = "递归本来就是 rg 的默认行为，不需要任何选项：直接写 `rg <pattern> <path>`。"
      .. "限制深度用 `--max-depth N`，只列文件名用 `-l`，要计数用 `-c`",
    -- 两个二进制名都要认：`rg` 是默认入口，`ripgrep` 是同一个程序的正式名，
    -- 显式调用时命令词完全不同，只认一个会漏掉另一个。
    match = core.on_command({ "rg", "ripgrep" }, replace_flag),
  })
end
