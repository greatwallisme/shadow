-- planning-with-files 的 shadow lua 移植：跨调用状态。
--
-- shadow 的 lua hook 从 2026-10-24 起能在 context 文档里拿到 `session_id`
-- （`shadow-hooks` 的 `context_document` 下发；此前只有命令 hook 的
-- `SHADOW_SESSION_ID` 环境变量，lua 侧无环境，故当时不可见）。键因此按
-- **会话 + 计划路径** 取（见 init.lua 的 `view_key`）：同项目里两个并行会话
-- 互不吞掉对方的状态。session_id 缺席时退化为纯计划路径键——那时并行会话
-- 本来就无法区分，退化是诚实的，不是静默降级。
--
-- 落点：模块目录（shadow.fs 的新文件只能落主根 = 模块目录），文件名以点
-- 开头，不进计划目录、不污染项目。一个状态文件保存全部键，读-改-写整文件
-- （stdlib 无 append）。

local state = {}

local STATE_FILE = ".pwf_state"

-- 解析状态文件为 table；不存在或损坏都退回空表（状态是提示性的，
-- 绝不能让一个坏文件阻断注入）。
local function load()
  local ok, text = pcall(shadow.fs.read_file, STATE_FILE)
  if not ok or type(text) ~= "string" or text == "" then
    return {}
  end
  local decoded_ok, decoded = pcall(shadow.json.decode, text)
  if not decoded_ok or type(decoded) ~= "table" then
    return {}
  end
  return decoded
end

local function save(tbl)
  local ok, encoded = pcall(shadow.json.encode, tbl)
  if not ok then
    return false
  end
  local written = pcall(shadow.fs.write_file, STATE_FILE, encoded)
  return written
end

-- 记下某计划路径的视图指纹。返回 true 表示**相对上次是新的**（应当注入）。
--
-- 这是缓存安全的核心：指纹覆盖计划路径 + 视图模式 + 视图正文，所以
--   - 计划内容变了 → 指纹变 → 注入一次
--   - 只是同一内容被再次读到 → 指纹同 → 不注入
--   - 换了计划（或视图模式） → 指纹变 → 注入一次
function state.mark_view(key, fingerprint)
  local data = load()
  local views = data.views
  if type(views) ~= "table" then
    views = {}
    data.views = views
  end
  if views[key] == fingerprint then
    return false
  end
  views[key] = fingerprint
  save(data)
  return true
end

-- 并行写守卫：记录某计划路径上次看到的 (勾选数, 完成阶段数)。
-- 返回 prev_checked, prev_complete（无记录时返回 nil, nil），并写入本次值。
function state.rotate_progress(key, checked, complete)
  local data = load()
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
  save(data)
  return prev_checked, prev_complete
end

-- stop 门禁的连续阻断计数（shadow 的 core 帽是每回合 5 次，比 CC 的 20 更紧，
-- 所以本插件自带一个持久计数 + 停滞检测作为第二道闸）。
function state.take_stop_counter(key)
  local data = load()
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

function state.set_stop_counter(key, blocks, progress)
  local data = load()
  local stops = data.stops
  if type(stops) ~= "table" then
    stops = {}
    data.stops = stops
  end
  stops[key] = { blocks = blocks, last_progress = progress }
  save(data)
end

-- 本模块自测用：清空状态。
function state.clear()
  save({})
end

state.STATE_FILE = STATE_FILE

return state
