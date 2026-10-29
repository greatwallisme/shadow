-- 规则：系统级破坏（权限、磁盘、管道执行）。
--
-- 这一类命中后果不可逆且难以局部撤销，所以 hint 一律要求"先看清目标再动手"，
-- 而不是给出一个替代命令——这类操作通常确实需要人来看一眼。

local core = require("lib.core")

return function(registry)
  local rx = function(pattern)
    return core.rx_tracked(registry, pattern)
  end

  registry:add({
    id = "chmod-recursive",
    risk = "`chmod -R` 会递归改权限；`chmod -R 777` 常被误用来\"修\"权限问题，实际是放大风险",
    hint = "先 `ls -l` 看清到底哪个文件的权限不对，只改那一个；递归改之前用 `find` 列出受影响范围",
    -- 段级门控：`echo chmod -R 777` 这类数据位出现 chmod 的命令不该被拦。
    match = core.on_command("chmod",
      rx([[-[a-zA-Z]*R[a-zA-Z]*|\s[0-7]{3,4}\s+(?:/|~|\*)]])),
  })

  registry:add({
    id = "disk-overwrite",
    risk = "`dd of=/dev/…` / `mkfs` / 重定向到块设备会永久破坏数据",
    hint = "先 `lsblk` + `findmnt` 确认目标设备不是当前根盘；这类命令在自动化流程里应当停下来问人",
    -- dd / mkfs 按命令词认领；重定向到块设备没有命令词约束（任何命令都能写），
    -- 那条分支保留段内判断。
    match = function(segment)
      if core.is_command(segment, "dd") then
        return rx([[(?:^|\s)of=/dev/]])(segment)
      end
      if core.is_command(segment, "mkfs") or segment:match("^%s*mkfs%.%w+") then
        return true
      end
      return rx([[(?:^|[^>])>[^>]\s*/dev/(?:sd|nvme|hd|vd)]])(segment)
    end,
  })

  registry:add({
    id = "pipe-to-shell",
    risk = "把下载内容或任意输出直接管道进 shell 会执行未经检查的代码",
    hint = "先落盘：`curl -o /tmp/x.sh`，用 `less` 看完内容确认来源可信，再执行",
    -- 管道形态天然跨段：`curl … | sh` split 之后是两段，单看 `sh` 那段
    -- 已经看不到 curl。因此这是少数仍需整行视角的规则，用第二参数判断。
    match = function(_segment, skeleton)
      if not (skeleton:find("curl") or skeleton:find("wget")) then
        return false
      end
      return rx([[\|\s*(?:ba|z|da|k)?sh(?:\s|$)]])(skeleton)
        or rx([[(?:ba|z)?sh\s+<\s*\(\s*(?:curl|wget)]])(skeleton)
    end,
  })
end
