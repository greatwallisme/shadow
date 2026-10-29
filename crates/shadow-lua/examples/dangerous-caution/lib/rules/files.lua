-- 规则：删除与文件破坏。
--
-- 这一类判的是"命令会删掉/覆盖什么"。核心难点是 rm 的目标形态：
--   - `rm -rf <normal-path>` 是**合法且常用**的，只提醒仍要核对；
--   - `rm -rf /` `~` `*` `..` 则是波及范围失控，必须拦；
--   - `rm -rf "$DIR/x"` 在 DIR 为空时等于 `rm -rf /x`，属于变量面。
-- 三者分开成三条规则，命中项各自说清自己的后果，比一条"rm 很危险"有用。

local core = require("lib.core")

return function(registry)
  local rx = function(pattern)
    return core.rx_tracked(registry, pattern)
  end

  registry:add({
    id = "rm-recursive-force",
    risk = "`rm -r` / `rm -f` 递归或强制删除，不经过确认且不可恢复",
    hint = "先用 `ls` 或 `fd` 列出目标内容核对；能用 `rm -i` 交互确认更好；"
      .. "批量删除前先把命令里的路径单独 echo 出来看清",
    -- 限定在命令词就是 rm 的段：否则 `echo rm -rf x` 会被误杀。
    match = core.on_command("rm",
      rx([[(?:^|\s)-[a-zA-Z]*[rf][a-zA-Z]*(?:\s|$)|(?:^|\s)-(?:r|f|rf|fr)(?:\s|$)]])),
  })

  -- 变量目标：必须读段里的原始形态，变量常常就写在引号里，
  -- 剥引号后的骨架会把它抹掉。
  registry:add({
    id = "rm-variable-target",
    risk = "`rm` 的目标里含变量或命令替换，展开为空或错值时可能删掉整个工作目录",
    hint = "先把展开结果打印出来核对：`echo \"<目标>\"`，确认非空且是在预期目录内，再执行删除",
    match = core.on_command("rm", function(segment)
      return core.has_expansion(segment)
    end),
  })

  -- 危险根路径。四组形态各自编译并登记，`compile_gate` 会逐条验证。
  -- 正则里不再写 `rm` 前缀：段本身就是 rm 的段（见 register_gate）。
  local root_shapes = {
    rx([[(?:^|\s)/(?:\s|$)]]),
    rx([[(?:^|\s)~/?\s*$]]),
    rx([[(?:^|\s)/?\*\s*$]]),
    rx([[(?:^|\s)\.\./?\s*$]]),
  }

  registry:add({
    id = "rm-dangerous-root",
    risk = "删除目标落在根、家目录、上级目录或顶层通配符上，波及范围远超预期",
    hint = "核对绝对路径后再删；`rm -rf /`、`rm -rf ~`、`rm -rf *`、`rm -rf ..` 都不该出现在自动化命令里",
    match = core.on_command("rm", function(segment)
      for _, shape in ipairs(root_shapes) do
        if shape(segment) then
          return true
        end
      end
      return false
    end),
  })

  -- -------------------------------------------------------------------------
  -- 覆盖 / 移动
  -- -------------------------------------------------------------------------

  -- 只判**覆盖型**重定向（`>` / `>|` / `2>`），不判追加（`>>`）。
  -- 早期正则 `>\s*...` 会把 `>>` 一起吃掉，于是 `echo x >> README.md`
  -- 被当成截断而误杀——而追加正是这条规则 hint 里推荐的安全做法。
  -- 用字符类排除第二个 `>`（Rust regex 没有 look-ahead，不能写 `(?!>)`）。
  registry:add({
    id = "truncating-redirect",
    risk = "`>` 重定向会在命令执行**之前**就截断目标文件，命令失败也无法恢复原内容",
    hint = "改用追加 `>>`，或先备份：`cp <file> <file>.bak`；"
      .. "需要整文件重写时用写文件工具而不是 shell 重定向",
    match = rx(
      [[(?:^|[^>])>[^>]\s*(?:\.git/|~?/\.(?:bashrc|zshrc|profile|gitconfig)|~?/\.ssh/|\S+\.(?:toml|json|lock|md|py|sh|rs))]]
    ),
  })

  registry:add({
    id = "mv-overwrite",
    risk = "`mv` 到已存在的目标会静默覆盖；跨文件系统的 `mv` 中途失败会只搬一半",
    hint = "先 `ls` 确认目标不存在或本就要覆盖；批量移动用 `mv -v` 逐条观察结果",
    match = core.on_command("mv", rx([[(?:^|\s)-[^\s]+|(?:^|\s)\S+\s+\S]])),
  })
end
