-- lib/catalog: 规则类别清单。
--
-- 加一个类别 = 在 lib/rules/ 下新建 <name>.lua（导出一个 `function(registry)`）
-- 并往下面的列表加一行。init.lua 与判定逻辑都不需要改动。
--
-- 每个规则文件通过 `require("lib.core")` 拿到同一套匹配辅助，自己往传入的
-- registry 里 `add{...}`。列表顺序即报告顺序，因此这里的排列就是读 reason 时
-- 看到的顺序——把最危险的类别放前面。

local builders = {
  -- git 写操作（本插件的由来）
  require("lib.rules.git"),
  -- 删除与文件破坏
  require("lib.rules.files"),
  -- 系统级破坏：权限 / 磁盘 / 管道执行
  require("lib.rules.system"),
  -- 工具选项误用（产出看似合法的假结果）
  require("lib.rules.tools"),
}

--- 把所有类别登记进 registry。
function install(registry)
  for _, build in ipairs(builders) do
    build(registry)
  end
end

return install
