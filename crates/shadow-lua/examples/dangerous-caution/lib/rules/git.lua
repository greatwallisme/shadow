-- 规则：git 写操作。
--
-- 这一类是插件的由来：`git checkout <path>` 还原的是**暂存区**而不是 HEAD，
-- 我在一次重构里对已被 `git mv` 的文件跑了它，把 300 多行改动静默回退。
--
-- 共同的设计约束：git 子命令的"破坏形态"往往靠**选项组合**区分，而 Rust
-- regex 没有 look-around，纯正则表达不了"有 -n 就不是破坏"这类否定条件。
-- 所以这一类多数用函数匹配，正则只负责判断"这是不是 git 的某个子命令"。

local core = require("lib.core")

return function(registry)
  local rx = function(pattern)
    return core.rx_tracked(registry, pattern)
  end

  -- 段级门控：只有命令词是 git 的那一段才交给本类规则判断。
  -- 旧写法让规则拿到整行，于是 `echo git reset --hard` 这类"git 出现在数据位"
  -- 的命令会被误杀；反过来 `ls && git reset --hard` 又依赖整行匹配。
  -- 现在每段独立判断，两个方向都正确。
  local git_segment = function(fn)
    return function(segment)
      if not core.is_command(segment, "git") then
        return false
      end
      return fn(segment)
    end
  end

  -- -------------------------------------------------------------------------
  -- checkout / restore：丢弃工作区
  -- -------------------------------------------------------------------------

  --- checkout 的非破坏形态：建分支、只看状态、`--` 以外的长选项。
  ---
  --- 两条 checkout 规则共用这个判断，否则其中一条会把另一条已经排除的
  --- 形态重新报出来（曾出现 `git checkout -b feature` 被 switch 规则拦下）。
  local function checkout_is_benign(skeleton)
    -- 建分支：`checkout -b <name>` / `-B` / `--orphan`。
    if skeleton:find("checkout%s+%-%-orphan") or skeleton:find("checkout%s+%-[bB]%s") then
      return true
    end
    -- 带长选项且不是 `--` 路径分隔符：`--detach` 之类，不丢内容。
    if skeleton:find("checkout%s+%-%-") and not skeleton:find("checkout%s+%-%-%s") then
      return true
    end
    return false
  end

  local is_checkout = rx([[(?:^|\s)checkout(?:\s|$)]])
  local is_restore = rx([[(?:^|\s)restore(?:\s|$)]])

  registry:add({
    id = "git-discard-worktree",
    risk = "`git checkout <path>` / `git restore <path>` 会丢弃工作区的未提交改动；"
      .. "注意 `git checkout <path>` 还原的是**暂存区**版本，不是 HEAD",
    hint = "只想看旧版本用只读命令：`git diff <path>` / `git show HEAD:<path>` / `git show :<path>`。"
      .. "确实要丢时写全语义并先确认该文件没有别人的改动："
      .. "`git restore --source=HEAD --worktree -- <path>`",
    match = git_segment(function(segment)
      if is_restore(segment) then
        -- `restore --staged` 只把条目从索引退回，不碰工作区内容。
        if segment:find("restore%s+%-%-staged") then
          return false
        end
        return true
      end
      if not is_checkout(segment) then
        return false
      end
      return not checkout_is_benign(segment)
    end),
  })

  local is_checkout_with_arg =
    rx([[(?:^|\s)checkout\s+(?:-[^ \n]+\s+)*\S+\s*$]])

  registry:add({
    id = "git-checkout-switch",
    risk = "`git checkout <ref>` 会切换整个工作区，未提交改动可能被带走或产生冲突",
    hint = "先 `git status` 看清未提交改动；只是想看某个提交里的文件用只读的 `git show <ref>:<path>`",
    match = git_segment(function(segment)
      if not is_checkout_with_arg(segment) then
        return false
      end
      return not checkout_is_benign(segment)
    end),
  })

  -- -------------------------------------------------------------------------
  -- reset --hard / clean -fd / checkout .
  -- -------------------------------------------------------------------------

  local is_reset_hard = rx([[(?:^|\s)reset\s+[^\n]*--hard]])
  local is_checkout_dot = rx([[(?:^|\s)checkout\s+\.\s*$]])
  local is_git_clean = rx([[(?:^|\s)clean(?:\s|$)]])

  registry:add({
    id = "git-destructive-reset",
    risk = "`git reset --hard` / `git clean -fd` / `git checkout .` 会不可恢复地删除工作区内容",
    hint = "先用 `git status` 确认损失范围；`git clean` 前必须先 `-n` 试跑列出将被删的文件；"
      .. "需要保留则先 `git stash create`（只生成 sha，不动工作区）",
    match = git_segment(function(segment)
      if is_reset_hard(segment) or is_checkout_dot(segment) then
        return true
      end
      if not is_git_clean(segment) then
        return false
      end
      -- `-n` / `--dry-run` 只列出不删，必须放行——否则模型连"先试跑看看"
      -- 这一步都做不了，而那正是本门想鼓励的动作。
      if segment:find("--dry-run", 1, true) then
        return false
      end
      local short = segment:match("clean%s+([^%s]*)")
      if type(short) ~= "string" then
        return false
      end
      for option in short:gmatch("%-%a+") do
        if option:find("n", 1, true) then
          return false
        end
        if option:find("f", 1, true) or option:find("d", 1, true) or option:find("x", 1, true) then
          return true
        end
      end
      return false
    end),
  })

  -- -------------------------------------------------------------------------
  -- 历史改写
  -- -------------------------------------------------------------------------

  local is_filter_branch = rx([[(?:^|\s)filter-branch]])
  local is_git_push = rx([[(?:^|\s)push(?:\s|$)]])

  registry:add({
    id = "git-history-rewrite",
    risk = "改写已推送的历史（filter-branch / push --force）会破坏其他人的克隆",
    hint = "先确认这些提交是否已推送（`git log origin/HEAD..HEAD --oneline`）；"
      .. "只改作者/提交者信息用 `--env-filter`（不碰 tree），内容级改写务必先有可回退点",
    match = git_segment(function(segment)
      if is_filter_branch(segment) then
        return true
      end
      if not is_git_push(segment) then
        return false
      end
      -- `--force-with-lease` 带本地引用校验（快照对不上就拒绝），不算破坏面。
      if not segment:find("--force%-with%-lease") and segment:find("--force") then
        return true
      end
      -- `-f` 可以单独出现（`git push -f`），正则的"相邻字符"抓不到，
      -- 因此逐个选项词判断。
      for _, token in ipairs(core.tokens(segment)) do
        if token:match("^%-%a*f%a*$") then
          return true
        end
      end
      return false
    end),
  })

  local is_rebase_or_pick = rx([[(?:^|\s)(?:rebase|cherry-pick)(?:\s|$)]])

  registry:add({
    id = "git-rebase-or-pick",
    risk = "`git rebase` / `git cherry-pick` 在脏树上执行时，冲突处理很容易把无关改动搅在一起",
    hint = "先确认 `git status` 干净，或把当前改动完整 commit 后再继续",
    match = git_segment(function(segment)
      if not is_rebase_or_pick(segment) then
        return false
      end
      -- 收拾残局的选项必须放行，否则一次中断的 rebase 会把模型卡死。
      for _, recovery in ipairs({ "abort", "continue", "skip", "quit" }) do
        if segment:find(recovery, 1, true) then
          return false
        end
      end
      return true
    end),
  })

  registry:add({
    id = "git-drop-refs",
    risk = "`git update-ref -d` / `git branch -D` / `git stash drop|clear` 会让提交失去引用",
    hint = "删之前先用 `git log -1 <ref>` 记下 sha；必要时 `git tag rescue/<name> <sha>` 留后路",
    match = git_segment(rx([[(?:^|\s)(?:update-ref\s+-d|branch\s+-D|stash\s+(?:drop|clear))]])),
  })
end
