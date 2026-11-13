-- planning-with-files 的 shadow lua 移植：计划目录解析。
--
-- CC 版 scripts/resolve-plan-dir.sh 的解析顺序是
--   $PLAN_ID → .planning/.active_plan → 最新 mtime 的计划目录 → 项目根 task_plan.md
-- 第三级用真实的文件 mtime（shadow.fs.stat，2026-10-24 新增），与 CC 同口径。
-- 字典序只作为 mtime 不可取时的兜底（宿主不支持 stat 或文件系统无时间），
-- 因为 init 面按 `YYYY-MM-DD-<slug>` 命名，字典序仍是时间序的近似。

local resolve = {}

-- 状态字面量的单一来源在 plan.lua（plan.lua 自身零依赖，不会成环）。
local plan = require("lib.plan")

local STATUS_COMPLETE = plan.STATUS_COMPLETE
local STATUS_IN_PROGRESS = plan.STATUS_IN_PROGRESS
local STATUS_PENDING = plan.STATUS_PENDING

-- 计划 slug 的安全标识：拒绝空串、路径分隔符、前导点。与 CC 的
-- `^[A-Za-z0-9_][A-Za-z0-9._-]*$` 同形——挡住 .active_plan 的垃圾内容。
local function slug_is_valid(slug)
  if type(slug) ~= "string" or slug == "" then
    return false
  end
  if not slug:match("^[A-Za-z0-9_]") then
    return false
  end
  return slug:match("^[A-Za-z0-9_%.%-]+$") ~= nil
end

-- 去掉首尾空白的纯 lua 实现（保持本模块自足，不跨到 shadow.strings）。
local function trim(text)
  return (text:gsub("^%s+", ""):gsub("%s+$", ""))
end

-- 读一个文件；不存在 / 不可读 → nil。
local function read_or_nil(path)
  local ok, content = pcall(shadow.fs.read_file, path)
  if not ok or type(content) ~= "string" then
    return nil
  end
  return content
end

-- .planning/<slug>/task_plan.md 存在可读 → true。
local function plan_dir_exists(slug)
  if not slug_is_valid(slug) then
    return false
  end
  return read_or_nil(".planning/" .. slug .. "/task_plan.md") ~= nil
end

-- 列出一个计划目录的写入时间（epoch 秒，含小数）。
--
-- 取 task_plan.md 与 progress.md 里较新的那个：CC 版按目录 mtime 排序，而
-- 目录 mtime 在"只改文件内容"时不更新，两个候选文件的时间更大更接近"这个计划
-- 最近被推进"的语义。两者都取不到时返回 nil（调用方退回字典序）。
local function plan_mtime(slug)
  local newest = nil
  for _, name in ipairs({ "task_plan.md", "progress.md" }) do
    local ok, meta = pcall(shadow.fs.stat, ".planning/" .. slug .. "/" .. name)
    if ok and type(meta) == "table" and type(meta.mtime) == "number" then
      if newest == nil or meta.mtime > newest then
        newest = meta.mtime
      end
    end
  end
  return newest
end

-- 列出 .planning 下带 task_plan.md 的计划 slug，**最新在前**。
--
-- 排序键 = 真实 mtime（与 CC 的 st_mtime 同口径）；mtime 取不到的条目用
-- 字典序参与比较——两者混排时 mtime 条目恒在前，因为"有时间"比"没时间"新。
local function list_slugs()
  local ok, entries = pcall(shadow.fs.list_dir, ".planning")
  if not ok or type(entries) ~= "table" then
    return {}
  end
  local slugs = {}
  for _, name in ipairs(entries) do
    -- 点开头的是状态文件（.active_plan / .mode），不是计划目录。
    if type(name) == "string" and name:sub(1, 1) ~= "." and slug_is_valid(name) then
      if read_or_nil(".planning/" .. name .. "/task_plan.md") ~= nil then
        slugs[#slugs + 1] = { slug = name, mtime = plan_mtime(name) }
      end
    end
  end
  table.sort(slugs, function(left, right)
    if left.mtime and right.mtime then
      if left.mtime ~= right.mtime then
        return left.mtime > right.mtime
      end
      return left.slug > right.slug
    end
    if left.mtime then
      return true
    end
    if right.mtime then
      return false
    end
    return left.slug > right.slug
  end)
  local names = {}
  for _, entry in ipairs(slugs) do
    names[#names + 1] = entry.slug
  end
  return names
end

-- 计划清单：每个计划目录的 slug 与阶段计数。
--
-- 用途（2026-10-28）：模型在注入头里只能看到**当前**计划，看不到同一个项目里
-- 还有哪些计划、各自完成到什么程度，于是「这次该复用既有计划还是新建」只能猜。
-- 这份清单把事实送到它眼前；判断仍由它做——机制不该替模型读 Goal。
--
-- **只取内容派生信息（slug + 阶段计数），绝不取 mtime**：清单进入注入体并参与
-- 指纹，一旦带上时间就每回合都变，provider 前缀缓存会被逐回合切断。
--
-- 行序同理必须由内容决定，**不能沿用 list_slugs 的 mtime 序**：2026-11-12 实测
-- 该序会在负载下翻转——两次重写落在同一微秒时两份计划 mtime 相等（按 slug 兜底），
-- 跨微秒时变成较新的那份在前，于是「只 touch 不改内容」的回合注入字节不同、
-- 指纹失效、每回合重新注入。排序键固定为 slug 降序：`YYYY-MM-DD-<slug>` 命名下
-- 它仍是「新在前」的近似，且与 list_slugs 的 mtime 不可取时的兜底同形。
--
-- 成本：要读每个计划的 task_plan.md 全文（真实 6 份约 49KB）。计划多到明显拖慢
-- 每回合注入时只展示最近 MAX_LISTED 份，并在尾部标注被省略的数量。
local MAX_LISTED = 12

-- 清单专用的 slug 序：字典序降序，与任何时间值无关。
local function inventory_slugs()
  local names = {}
  for _, slug in ipairs(list_slugs()) do
    names[#names + 1] = slug
  end
  table.sort(names, function(left, right)
    return left > right
  end)
  return names
end

local function plan_counts(dir)
  local text = read_or_nil(dir .. "/task_plan.md")
  if not text then
    return nil
  end
  local total, complete, in_progress, pending = 0, 0, 0, 0
  for line in text:gmatch("[^\n]*") do
    if line:match("^###%s+Phase") then
      total = total + 1
    end
    -- 一个阶段只认第一次出现的状态行（与 plan.parse 同口径）。
    if line:find(STATUS_COMPLETE, 1, true) then
      complete = complete + 1
    elseif line:find(STATUS_IN_PROGRESS, 1, true) then
      in_progress = in_progress + 1
    elseif line:find(STATUS_PENDING, 1, true) then
      pending = pending + 1
    end
  end
  return {
    total = total,
    complete = complete,
    in_progress = in_progress,
    pending = pending,
  }
end

-- 返回 rows, omitted：
--   rows    = { {slug=, total=, complete=, in_progress=, pending=}, ... } slug 降序
--   omitted = 因为超出 MAX_LISTED 而未列出的计划数
-- 读不到计数的条目仍列出（slug 在、计数为 nil）——「有个计划但它没按格式写」
-- 本身就是模型需要知道的事实。
function resolve.inventory()
  local names = inventory_slugs()
  local rows = {}
  for index, slug in ipairs(names) do
    if index <= MAX_LISTED then
      local counts = plan_counts(".planning/" .. slug)
      rows[#rows + 1] = {
        slug = slug,
        total = counts and counts.total or nil,
        complete = counts and counts.complete or nil,
        in_progress = counts and counts.in_progress or nil,
        pending = counts and counts.pending or nil,
      }
    end
  end
  return rows, math.max(0, #names - MAX_LISTED)
end

resolve.MAX_LISTED = MAX_LISTED
resolve.plan_counts = plan_counts

-- 解析本会话应当使用的计划目录。
--
-- 返回 dir, scope, how：
--   dir   = 计划目录（"." 表示项目根旧式布局），无计划时为 nil
--   scope = "scoped"（.planning/<slug>）| "root"（项目根）
--   how   = 选中方式的短名，进注入头便于排错
--
-- cwd 参数只用于诊断（stdlib 的 fs 根已在装配期固定），不参与路径拼接。
function resolve.plan_dir(_cwd)
  -- 一级：.active_plan 指针。
  local active = read_or_nil(".planning/.active_plan")
  if active then
    local slug = trim(active)
    if plan_dir_exists(slug) then
      return ".planning/" .. slug, "scoped", "active_plan"
    end
    -- 指针指向不存在的计划：不静默回退到别的计划，落到下一级重新判定。
  end

  -- 二级：.planning 下最新的计划目录（按真实 mtime，与 CC 同口径）。
  local slugs = list_slugs()
  if #slugs > 0 then
    return ".planning/" .. slugs[1], "scoped", "newest"
  end

  -- 三级：项目根旧式布局。
  if read_or_nil("task_plan.md") ~= nil then
    return ".", "root", "legacy_root"
  end

  return nil, nil, "none"
end

-- 计划目录下的文件路径。dir 为 "." 时不加前缀，与 CC 的 ${PLAN_PREFIX} 同形。
function resolve.file(dir, name)
  if dir == "." then
    return name
  end
  return dir .. "/" .. name
end

-- 读计划目录下的可选文件，缺失返回 nil。
function resolve.read(dir, name)
  return read_or_nil(resolve.file(dir, name))
end

-- `.mode` 标记的 token 集合（空白分隔）。根 `.mode` 是下限：slug 可以加严、
-- 不能关掉项目已定的严格项——与 CC issue #238 同语义。
function resolve.mode_tokens(dir)
  local tokens = {}
  local own = resolve.read(dir, ".mode")
  local root = read_or_nil(".mode")
  for _, text in ipairs({ own or "", root or "" }) do
    for token in text:gmatch("%S+") do
      tokens[token] = true
    end
  end
  return tokens
end

resolve.slug_is_valid = slug_is_valid
resolve.list_slugs = list_slugs
resolve.plan_mtime = plan_mtime

return resolve
