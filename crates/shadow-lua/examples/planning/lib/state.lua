-- planning-with-files 的 shadow lua 移植：跨调用状态。
--
-- 状态必须**跨进程**活下来：`session_id` 是持久化的（uuid v7 写进会话文件头，
-- `store.resume(id)` 靠它重放整条链），进程退出后 `--resume` 归来还是同一个 id。
-- 视图抑制的指纹、连续阻断计数、并行写守卫的基线，都是「下次启动还要记得」的东西。
--
-- 落点因此必须是**会话私有 + 项目本地**：`.shadow/pwf-state/<session>.json`。
-- 三个被否掉的落点及其理由（都会重犯同一个错，所以写死在这里）：
--
--   - 模块目录（2026-10-28 之前的实现）：插件装到 ~/.shadow/lua 后被多个项目
--     共写。实测一个 .pwf_state 里挤了 109 个键 / 54 个 session_id / 2 个计划
--     目录 —— 跨项目、跨会话全糊在一个文件里。
--   - 项目的 .planning/：那是**每项目**共享，而这里的语义是**每会话**；两个并发
--     会话在整文件读-改-写上互相覆盖，且会给 CC 侧留一个它不认识的垃圾文件。
--   - Lua 内存表：进程一死全丢，与上面的持久化需求直接冲突。
--
-- 为什么不放 `.shadow/sessions/<id>/`（位置语义上最贴切）：2026-10-28 起
-- `.shadow/sessions/**` 与 `.shadow/audit/**` 进了沙箱写面的取证面 denylist
-- （改写它们等于伪造历史与审计），插件状态不能占用被保护的面。
--
-- 没有 session_id 时退化为 `.shadow/pwf-state/_no-session.json`：此时同一项目
-- 的并发会话无法区分，退化是诚实的，且不再跨项目串味。

local state = {}

local STATE_DIR = ".shadow/pwf-state"
local NO_SESSION = "_no-session"

-- 会话 id 直接进路径，必须先筛形状：只放行 uuid 会出现的字符，杜绝 `..` 与
-- 路径分隔符经会话 id 混进路径。
local function safe_session(session)
  if type(session) ~= "string" or session == "" then
    return nil
  end
  if not session:match("^[%w%-_]+$") then
    return nil
  end
  return session
end

-- 当前状态文件路径。目录在首次使用时创建（`shadow.fs.mkdir` 是 2026-10-28 才
-- 有的面，更老的宿主上它会失败，此时退回模块目录下的同名文件，行为不变）。
function state.path_for(session)
  local leaf = safe_session(session) or NO_SESSION
  local ok = pcall(shadow.fs.mkdir, STATE_DIR)
  if ok then
    return STATE_DIR .. "/" .. leaf .. ".json"
  end
  return ".pwf_state." .. leaf
end

-- 解析状态文件为 table；不存在或损坏都退回空表（状态是提示性的，
-- 绝不能让一个坏文件阻断注入）。
local function load(path)
  local ok, text = pcall(shadow.fs.read_file, path)
  if not ok or type(text) ~= "string" or text == "" then
    return {}
  end
  local decoded_ok, decoded = pcall(shadow.json.decode, text)
  if not decoded_ok or type(decoded) ~= "table" then
    return {}
  end
  return decoded
end

local function save(path, tbl)
  local ok, encoded = pcall(shadow.json.encode, tbl)
  if not ok then
    return false
  end
  local written = pcall(shadow.fs.write_file, path, encoded)
  return written
end

-- 记下某计划路径的视图指纹。返回 true 表示**相对上次是新的**（应当注入）。
--
-- 这是缓存安全的核心：指纹覆盖计划路径 + 视图模式 + 视图正文，所以
--   - 计划内容变了 → 指纹变 → 注入一次
--   - 只是同一内容被再次读到 → 指纹同 → 不注入
--   - 换了计划（或视图模式） → 指纹变 → 注入一次
function state.mark_view(path, key, fingerprint)
  local data = load(path)
  local views = data.views
  if type(views) ~= "table" then
    views = {}
    data.views = views
  end
  if views[key] == fingerprint then
    return false
  end
  views[key] = fingerprint
  save(path, data)
  return true
end

-- 并行写守卫：记录某计划路径上次看到的 (勾选数, 完成阶段数)。
-- 返回 prev_checked, prev_complete（无记录时返回 nil, nil），并写入本次值。
function state.rotate_progress(path, key, checked, complete)
  local data = load(path)
  local progress = data.progress
  if type(progress) ~= "table" then
    progress = {}
    data.progress = progress
  end
  local slot = progress[key]
  local prev_checked, prev_complete = nil, nil
  if type(slot) == "table" then
    if type(slot.checked) == "number" then
      prev_checked = slot.checked
    end
    if type(slot.complete) == "number" then
      prev_complete = slot.complete
    end
  end
  progress[key] = { checked = checked, complete = complete }
  save(path, data)
  return prev_checked, prev_complete
end

-- stop 门禁的连续阻断计数（shadow 的 core 帽是每回合 5 次，比 CC 的 20 更紧，
-- 所以本插件自带一个持久计数 + 停滞检测作为第二道闸）。
function state.take_stop_counter(path, key)
  local data = load(path)
  local stops = data.stops
  if type(stops) ~= "table" then
    stops = {}
    data.stops = stops
  end
  local blocks = 0
  local last_ledger = nil
  local slot = stops[key]
  if type(slot) == "table" then
    if type(slot.blocks) == "number" then
      blocks = slot.blocks
    end
    if type(slot.last_progress) == "number" then
      last_ledger = slot.last_progress
    end
  end
  return blocks, last_ledger
end

function state.set_stop_counter(path, key, blocks, progress)
  local data = load(path)
  local stops = data.stops
  if type(stops) ~= "table" then
    stops = {}
    data.stops = stops
  end
  stops[key] = { blocks = blocks, last_progress = progress }
  save(path, data)
end

state.STATE_DIR = STATE_DIR

return state
