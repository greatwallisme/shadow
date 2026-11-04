spec: capability
name: "shadow-webui"
tags: [capability]
satisfies: [REQ-SHADOW-016-WEBUI, REQ-SHADOW-036-WEBUI]
---
## 意图

Web UI 的内嵌资产层（合约 029/036）。零构建的 Vanilla JS：`assets/` 下的 HTML/JS/CSS 在编译期经
`include_str!` 嵌进 `shadow` 二进制，一个静态产物就能把 UI 供出来——没有 bundler、没有运行时文件
依赖。

这个 crate 保证三件事：

1. **请求路径与资产的对应关系是单源的、可预测的。** 路径归一化（`/` 等价于 `/index.html`），
   缺失资产回一个点名归一化后路径的错误，而不是崩服务。
2. **缓存姿态按资产分开。** 索引页是 `no-cache`——每次都要拿**当前**的 `?v=` URL，否则一个旧页面会
   把所有旧哈希钉死；两个内容寻址的子资源则是 `immutable` 长缓存。子资源的版本号经
   `shadow-protocol` 的哈希单源算出，不许本 crate 自建一份摘要实现。
3. **浏览器端行为是资产本身的一部分，因此由资产源面钉定。** `app.js` 是 `include_str!` 进来的
   同一份源，所以它的行为断言直接扫这段源：回合边界必须闭合 assistant 块（否则跨回合粘连）、
   外部字符串只能当文本渲染（否则文件名就是一个 XSS 面）、MIME 检查必须写成 `regex.test(...)`
   调用形式（正则字面量直接当函数调用是运行时 TypeError，会把整条上传路径打死，而且只在用户拖文件
   时才暴露）、上传门要与服务端上限对齐、提问对话框要对非数组输入设防、断线作答不得静默蒸发。

4. **页面在真实浏览器里可用，而不是只在源码里「看起来对」。** 资产源面的字符串断言挡不住
   「打开是白屏」「控制台报 404」「布局塌了」——这三类缺陷只有真浏览器能看见，因此本 crate
   的门禁分两层：`shadow-server/tests/webui_e2e.rs`（进程内路由，每次提交都跑）与
   `shadow-cli/tests/webui_smoke.rs`（真二进制，覆盖 CLI 装配）。

一条边界必须写清：**远程驱动与资产加载失败这两条端到端场景不在这里**——它们的绑定测试在
`shadow-server/tests/serve.rs`（本 crate 只有资产层）。本合约只钉本 crate 真正拥有的东西。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-webui/**：src/lib.rs 与 assets/{index.html,app.js,model.js,render.js,style.css,favicon.svg}

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁自建内容摘要实现——子资源版本号经 `shadow-protocol` 的哈希单源算出
- 禁让索引页带长缓存——每次页面加载都必须拿到当前的 `?v=` URL（旧页面会钉死旧哈希）
- 禁让两个内容寻址子资源的缓存姿态分叉——`IMMUTABLE_CACHE_CONTROL` 是唯一常量
- 禁让缺失资产崩服务——必须回点名归一化后路径的错误
- 禁把 `app.js` 的 MIME 检查写成正则字面量直接调用——必须是 `regex.test(...)` 调用形式 （前者的 TypeError 只在用户拖文件时才暴露）
- 禁把外部字符串（文件名、消息文本）当 HTML 渲染——只能走文本节点
- 禁让回合边界不闭合 assistant 块（下回合的 text_delta 会粘到上一回合）
- 禁在客户端放宽上传门而不对齐服务端上限（两边不一致时用户会看到「客户端放行、服务端拒绝」）
- 禁让提问对话框对非数组 `questions` 抛 TypeError；禁在断线时静默丢作答
- 禁让 `FileReader` 的 `onerror` 静默丢弃（读失败必须可观测）
- 禁在本 crate 承载 serve 面与远程驱动——那是 shadow-server 的职责
- 禁让浏览器默认探测的图标路径返回 404——`/favicon.ico` 与 `/favicon.svg` 都要有应答（否则每次加载都在控制台留一条 404）
- 禁把截图门禁放宽成百分比容差——实测 2.5 倍字号变化只改 0.39% 像素，容差会让明显不同的页面通过
- 禁让控制面状态持有 DOM 节点句柄——挂起审批/提问/工具卡的存活不能由「节点还在不在」判定（裁剪会把它变成永久挂起）
- 禁按 DOM 节点数裁剪时间线——裁剪以回合为单位，且必须在顶部留下显式的「更早 N 个回合已折叠」行

## 完成条件

### Rule: tool-result-notice-row — 时间线 tool_result 与 cwd 重置提示行

场景: notice 渲染 等 2 项见证
  测试:
    过滤: test_app_js_tool_result_notice_row
    过滤: test_app_js_tool_result_without_notice_stays_silent
    层级: 单元
  假设 notice 渲染：时间线收到携带 cwd_reset notice 的 tool_result 事件（app.js 源面）；无 notice 不渲染：tool_result 事件不含 notice
  当 notice 渲染：事件臂处理该事件；无 notice 不渲染：事件臂处理该事件
  那么 以下各条同时成立：
    - notice 渲染：工具结果行可见且 cwd 重置提示行恰一次（notice 守卫内构造）
    - 无 notice 不渲染：不存在无守卫的提示行构造（渲染仅发生在 notice 守卫内）

### Rule: tool-card-and-dialog — 工具卡片与对话框键面（批 6 WU-1/NU-2/NU-7/WU-7）

场景: 工具卡片按 call_id 原位结算 等 6 项见证
  测试:
    过滤: test_app_js_tool_card_opens_and_settles_by_call_id
    过滤: test_app_js_tool_card_renders_all_three_reference_forms
    过滤: test_app_js_tool_call_started_consumed_by_live_card
    过滤: test_app_js_question_dialog_escape_focus_and_disconnect
    过滤: test_index_html_labels_and_live_region
    过滤: test_style_css_surface_variable_and_tool_card_face
    层级: 单元
  假设 工具卡片按 call_id 原位结算：时间线收到普通工具的 tool_call 帧（app.js 源面）；结果体三形渲染：工具卡片结算（app.js 源面）；执行开始帧被活卡消费：同 call_id 的工具卡片存活（app.js 源面）；提问对话框 Escape 等价 Decline 且断线关闭：提问对话框打开（app.js 源面）；语义标签与连接状态 live region：加载 index.html 资产；表面变量亮暗自适应与附件行独立：加载 style.css 资产
  当 工具卡片按 call_id 原位结算：同 call_id 的 tool_result 帧到达或回合终态到达；结果体三形渲染：reference 为内联文本、落盘路径、图像三形之一；执行开始帧被活卡消费：tool_call_started 帧到达；提问对话框 Escape 等价 Decline 且断线关闭：按 Escape、Tab 循环或连接断开；语义标签与连接状态 live region：检查语义标签；表面变量亮暗自适应与附件行独立：检查表面变量与附件行
  那么 以下各条同时成立：
    - 工具卡片按 call_id 原位结算：卡片原位翻转为 ok/failed 并渲染结果体、无活卡可归的结果帧保持既有单行转录行、回合边界仍未结算的卡片收敛为 interrupted 且映射无原型链暴露
    - 结果体三形渲染：分别渲染前 10 行预览加 details 折叠、file 路径行、媒体类型行
    - 执行开始帧被活卡消费：卡片已呈 running 即无新转录行；无活卡时保持未列类型兜底行
    - 提问对话框 Escape 等价 Decline 且断线关闭：Escape 走 Decline 按钮同一路径、焦点圈定对话框内、断线关闭对话框并留通知行
    - 语义标签与连接状态 live region：消息输入框带可访问名且连接状态为 role=status live region
    - 表面变量亮暗自适应与附件行独立：--bg 以 light-dark 双值定义且对话框消费变量、非空附件行独立占整行、工具卡携 pending 高亮

### Rule: versioned-assets — 子资源内容寻址缓存（批 6 NU-8）

场景: index 引用内容寻址版本化 等 3 项见证
  测试:
    过滤: test_embedded_index_references_versioned_subresources
    过滤: test_cache_control_policy_is_single_sourced_per_asset
    过滤: test_content_version_hashes_through_the_protocol_single_source
    层级: 单元
  假设 index 引用内容寻址版本化：装配内嵌资产集；资产缓存策略单源随资产走：装配内嵌资产集；指纹走协议层单源且发布向量钉值：内容指纹取协议层 FNV-1a 单源
  当 index 引用内容寻址版本化：加载 index 文档；资产缓存策略单源随资产走：读取各资产缓存策略；指纹走协议层单源且发布向量钉值：对空串与单字符已知向量计算十六进制内容版本
  那么 以下各条同时成立：
    - index 引用内容寻址版本化：全部子资源引用携带各自内容指纹的 v 查询参数且资产查找键保持裸路径
    - 资产缓存策略单源随资产走：index 为 no-cache 且两个版本化子资源为 immutable 长 缓存、策略值只在 shadow-webui 定义
    - 指纹走协议层单源且发布向量钉值：输出与发布常量逐字节一致且固定 16 位小写

### Rule: webui-assets — 资产寻址与缓存姿态

场景: 根路径与索引同一份文档 等 6 项见证
  标签: critical
  测试:
    过滤: test_get_root_and_index_html_are_same_document
    过滤: test_get_serves_each_embedded_asset_by_exact_path
    过滤: test_get_missing_asset_errors_with_normalized_path
    层级: 单元
  假设 根路径与索引同一份文档：内嵌资产表；每个内嵌资产按精确路径可取：内嵌资产表里的每一个路径；缺失资产点名归一化路径：一个不存在的路径；索引引用带版本的子资源：加载时的索引文档；缓存姿态按资产分开：索引与两个内容寻址子资源；内容摘要走协议单源：子资源版本号
  当 根路径与索引同一份文档：分别请求 `/` 与 `/index.html`；每个内嵌资产按精确路径可取：逐个请求；缺失资产点名归一化路径：请求；索引引用带版本的子资源：检查两个子资源引用；缓存姿态按资产分开：读各自的 Cache-Control；内容摘要走协议单源：计算
  那么 以下各条同时成立：
    - 根路径与索引同一份文档：两者返回同一份文档体（路径归一化，不是两份内容碰巧相同）
    - 每个内嵌资产按精确路径可取：每个都返回对应资产与其 MIME（表里有的路径必须都能取到）
    - 缺失资产点名归一化路径：返回点名**归一化后**路径的错误（原始拼写与归一化形式不一致时，报原始拼写会让排查方向错）
    - 索引引用带版本的子资源：两者都带 `?v=<摘要>` 查询（否则内容寻址缓存无法生效）
    - 缓存姿态按资产分开：索引为 `no-cache`，两个子资源为同一份 immutable 常量（不得分叉成两种姿态）
    - 内容摘要走协议单源：经 `shadow-protocol` 的哈希单源得出（本 crate 不自建摘要）

### Rule: empty-state-dismissal — 首条内容到达即撤下空态

空态是首屏占位，不是时间线的一部分。它必须在内第一份真实内容落地时离开 DOM：留在上面会挤在
对话之前，而且会被时间线当成一个内容块。

场景: 首条内容到达即撤下空态 等 1 项见证
  测试:
    过滤: test_app_js_empty_state_cleared_on_first_content
    层级: 单元
  假设 首条内容到达即撤下空态：页面已加载且空态在 DOM 中（render.js 源面）
  当 首条内容到达即撤下空态：时间线第一次对账出非空的回合窗口
  那么 以下各条同时成立：
    - 首条内容到达即撤下空态：对账路径唯一的 clearEmpty 调用先摘下空态，且只摘 parentNode 属于 transcript 的那一份（新增块种类无法遗忘）

### Rule: timeline-model — 时间线是数据，DOM 按键对账（Phase 2）

时间线曾经是一棵直接 append 的 DOM 树，控制面状态里还存着节点句柄，于是「节点被裁掉」
与「状态不存在」无法区分：长回合会静默吞掉下一次审批。Phase 2 把时间线改成
`turns → blocks` 的纯数据模型，DOM 由渲染层按键对账。

场景: 控制面状态不持节点 等 4 项见证
  标签: critical
  测试:
    过滤: test_model_holds_turns_and_blocks_not_dom_nodes
    过滤: test_control_plane_state_carries_no_node_handles
    过滤: test_reasoning_is_a_first_class_block
    过滤: test_trim_is_a_turn_window_and_is_visible
    过滤: test_scroll_follows_only_while_at_bottom
    过滤: test_streaming_is_batched_per_frame
    过滤: test_reconciliation_keys_patch_instead_of_rebuild
    过滤: test_tool_row_keeps_raw_json_out_of_the_collapsed_state
    层级: 单元
  假设 控制面状态不持节点：审批/提问/工具卡三处控制面状态；推理是一等块：一串 reasoning_delta 帧；裁剪以回合为单位：超过窗口的长会话；滚动只在底部跟随：读者上滚后内容继续增长；渲染按帧合并：一个回合内的连续增量
  当 控制面状态不持节点：检查状态结构与挂载位置；推理是一等块：增量连续到达；裁剪以回合为单位：回合数超过窗口；滚动只在底部跟随：读者上滚；渲染按帧合并：同一帧内多次增量
  那么 以下各条同时成立：
    - 控制面状态不持节点：审批条目只含 tool/sent/settled 等数据字段，卡片渲染进 transcript 之外的 slot
    - 推理是一等块：所有 reasoning 增量长成**一个**折叠行，摘要取最后一个已完成段落的第一个非空行
    - 裁剪以回合为单位：窗口按回合计数，且顶部有一行点名「更早的 N 个回合已折叠」
    - 滚动只在底部跟随：只有 scrollHeight 的底部判定与跟随滚动两处测量，补丁路径不测布局
    - 渲染按帧合并：一次 requestAnimationFrame 完成一轮对账，同帧后续变更合并不重绘

### Rule: webui-debug-panel — 调试面板

config 文件 + TUI `/debug` + webui 是调试仅有的三个开关载体。webui 那一份必须按需打开、
自带行数上界。

场景: 面板按需开、行数有界 等 1 项见证
  标签: critical
  测试:
    过滤: test_app_js_debug_panel_streams_and_bounds_rows
    层级: 单元
  假设 三个资产源面（index.html / app.js / style.css）
  当 检查源
  那么 以下各条同时成立：
    - 面板是带 `aria-controls` 的按钮 + `hidden` 区段，CSS 真的隐藏固定面板
    - 读 `/ws/debug`，行上限常量与裁剪语句同时存在
    - `debug_gap` 与 `debug_unavailable` 两种控制帧都被渲染（不静默丢弃）
    - 行渲染 channel 与结构化字段

### Rule: webui-client-behavior — 浏览器端行为（资产源面钉定）

场景: 回合边界闭合 assistant 块 等 6 项见证
  标签: critical
  测试:
    过滤: test_app_js_turn_boundary_closes_assistant_block
    过滤: test_app_js_renders_external_strings_text_only
    过滤: test_app_js_mime_check_is_regex_test_call_form
    过滤: test_app_js_upload_gates_mirror_server_caps
    过滤: test_app_js_wording_tracks_protocol_display_text
    过滤: test_app_js_stop_state_sends_cancel_frame
    层级: 单元
  假设 回合边界闭合 assistant 块：一个回合结束、下一个回合开始；外部字符串只当文本渲染：外部来源的字符串（如文件名）；MIME 检查必须是 test 调用形式：`app.js` 的 MIME 白名单实现；上传门与服务端上限对齐：客户端的上传门与服务端的媒体类型/数量上限；文案跟随协议显示文本：协议侧的显示文本投影；停止态发取消帧：发送按钮进入停止态
  当 回合边界闭合 assistant 块：新的 text_delta 到达；外部字符串只当文本渲染：渲染；MIME 检查必须是 test 调用形式：检查调用形态；上传门与服务端上限对齐：比对；文案跟随协议显示文本：检查 `app.js` 的文案来源；停止态发取消帧：用户点击
  那么 以下各条同时成立：
    - 回合边界闭合 assistant 块：上一回合的 assistant 块已被闭合，新文本开新块（不跨回合粘连）
    - 外部字符串只当文本渲染：只走文本节点路径，不做 HTML 解释——否则文件名就是一个 XSS 面
    - MIME 检查必须是 test 调用形式：写成 `regex.test(...)`；正则字面量被直接当函数调用是运行时 TypeError，只在用户拖文件时暴露
    - 上传门与服务端上限对齐：客户端的门镜像服务端常量（不一致会让用户看到「客户端放行、服务端拒绝」）
    - 文案跟随协议显示文本：跟随同一份显示文本，不自建一套措辞
    - 停止态发取消帧：发出 cancel 帧（而不是再发一次提交）

场景: 审批卡发审批帧且结算摘掉 pending 等 5 项见证
  测试:
    过滤: test_app_js_permission_dialog_sends_approval_frame
    过滤: test_app_js_approval_card_settle_flips_pending_class
    过滤: test_app_js_question_dialog_guards_and_ready_state
    过滤: test_app_js_question_options_guard_and_backlog_badge
    过滤: test_app_js_session_state_restores_controls
    过滤: test_app_js_session_state_surfaces_queue_backlog
    层级: 单元
  假设 审批卡发审批帧且结算摘掉 pending：一个待审批的权限请求卡；提问对话框的守卫与就绪态：非数组 `questions`、缺失选项、以及有待答积压；会话状态恢复控件与积压：一次重连后的会话状态帧；索引的可访问性标签与实时区：内嵌索引文档；样式表层：内嵌样式表
  当 审批卡发审批帧且结算摘掉 pending：用户作出决定并结算；提问对话框的守卫与就绪态：渲染对话框；会话状态恢复控件与积压：应用；索引的可访问性标签与实时区：检查可访问性标记；样式表层：检查变量与工具卡片面
  那么 以下各条同时成立：
    - 审批卡发审批帧且结算摘掉 pending：发出审批帧，且结算后摘除 pending class（否则一张已决的卡看起来仍在等待）
    - 提问对话框的守卫与就绪态：不抛 TypeError，选项渲染有守卫，积压显示徽标
    - 会话状态恢复控件与积压：控件按状态恢复（该停的停、该发的发），队列积压被呈现出来
    - 索引的可访问性标签与实时区：交互控件带标签，时间线区域标注为实时区
    - 样式表层：主题变量与工具卡片的样式面在场（UI 契约的一部分）

### Rule: session-sidebar — 会话侧栏（Phase 3）

侧栏是「这个项目有哪些会话」的唯一入口。它读的是服务端两个只读面（`/api/sessions` 与
`/api/sessions/{id}/events`），**不自己推导会话集合**。

会话内容本身就是敏感面（提示原文、工具参数里的文件体），所以侧栏与回放走的每个请求都
必须带同一个 token；会话行只以文本节点渲染文件名/标题，不用 `innerHTML`。

场景: 侧栏骨架与单一代请求入口 等 2 项见证
  标签: critical
  测试:
    过滤: test_index_html_declares_the_session_sidebar
    过滤: test_sessions_js_has_no_inner_html_and_one_http_helper
    层级: 单元
  假设 内嵌索引文档，以及侧栏脚本的面
  当 检查骨架与脚本的调用形态
  那么 以下各条同时成立：
    - 侧栏骨架在场：索引里有 `#sidebar` 与 `#session-list`，且列表容器带可访问名（它是一个区域，不是一坨 div）
    - 单一取数入口且无 innerHTML：侧栏脚本只有一个 HTTP 取值函数（token 只在一个地方拼），
      且不出现 `innerHTML`——会话标题来自磁盘，任何 HTML 解释都是一个注入面

场景: 会话行与当前驱动会话
  测试:
    过滤: test_sessions_js_marks_the_current_session_row
    层级: 单元
  假设 一份列表响应，其中 `current_session_id` 指向某一行
  当 渲染侧栏
  那么 那一行带选中态标记，且行文本回落顺序为 标题 → 首条提示 → id（与 CLI picker 同序）；
    降级的行（oversized/corrupt/too-new）显示其降级原因而不是静默消失

### Rule: history-replay — 刷新与重连按文件窗口重建时间线（Phase 3）

刷新页面会丢掉连接，而时间线此前只存在于内存里，所以「刷新 = 白纸」是本 UI 最严重的一条。
回放走的是**会话文件里的 `seq`**（稠密行号），不是传输层经 `renumber` 重编的 wire seq——
两者是不同的序列，混用会请求一个不存在的窗口。

回放不是「把所有事件当噪音行画出来」：未知事件在回放里**跳过**，只在实时流里作为可诊断行
出现（旧形态把 38 种未消费事件画成 `[seq] type`，一次回放就是满屏噪音）。

场景: 首屏按窗口重建且未知事件不产噪音 等 3 项见证
  标签: critical
  测试:
    过滤: test_app_js_replays_history_before_live_frames
    过滤: test_model_supports_reset_and_turn_replacement
    过滤: test_app_js_replay_skips_unknown_events
    层级: 单元
  假设 一个已存在的会话文件窗口；以及一次回放里出现的时间线未消费的事件类型
  当 打开页面 / 重连成功；回放该窗口
  那么 以下各条同时成立：
    - 回放先于实时帧：连接建立时先按窗口重建时间线，再让实时帧追加（顺序反了会把同一段内容画两次）
    - 模型可重置且可按回合替换：模型提供 `reset()` 与按 `turnId` 替换，回放与补齐不需要重建整个渲染器
    - 回放跳过未知事件：未消费的事件类型在回放路径上不产生任何行

场景: 回合结束后按锚点补齐
  测试:
    过滤: test_app_js_tops_up_from_the_replay_anchor
    层级: 单元
  假设 一次重连发生在回合中途（该回合前半段尚未落盘），以及回放窗口的 `last_seq`
  当 那个回合的 `turn_completed` 到达
  那么 用 `after=<锚点>` 拉回该回合的文件版本，按 `turn_id` 替换此前由实时帧渲染的块，
    并把锚点推进到响应的 `last_seq`——否则重连期间的半段会永久缺失或重复

### Rule: design-tokens — 设计令牌单源（Phase 4）

界面此前没有字号阶梯、没有间距体系、没有语义色：`h1` 与正文同为 16px，两态卡片底色
对比度实测 1.00:1。令牌表是这些缺陷的共同解。

令牌只定义一次，明暗两套成对出现；语义色必须与 TUI `Palette`（`shadow-tui/src/render/mod.rs`
的 `accent`/`warn`/`error`/`add`/`remove`/`ok`/`user_bg`/`tool_*`）同源，否则两端会各说各话。

场景: 令牌表成对且语义色同源 等 2 项见证
  标签: critical
  测试:
    过滤: test_style_css_surface_variable_and_tool_card_face
    过滤: test_cache_control_policy_is_single_sourced_per_asset
    层级: 单元
  假设 内嵌样式表
  当 检查令牌声明
  那么 以下各条同时成立：
    - 明暗成对：每个语义/文字/描边令牌在浅色 `:root` 与深色块各出现一次，且两值不同
      （一侧缺失会让该主题回落到继承色，实测过的 1.18:1 对比度就是这样来的）
    - 语义色同源：`--accent` / `--warn` / `--error` / `--ok` / `--tool-*` 的浅色值与 TUI
      `Palette` 的浅底可读化值一致（本仓两端只有一份真相）
    - 字号阶梯与间距单源：`--fs-11/12/13/14/15/16/20` 与 `--sp-1..11` 各只声明一次；
      正文 14px 与 TUI 及参考实现的默认一致
    - 卡片同一套令牌：审批卡与工具卡的等待面都消费 `--warn`，不允许两张卡各有一份色

### Rule: markdown-render — 助手正文按 GFM 子集渲染（Phase 4）

助手文本是 markdown。此前它按纯文本显示：表格是竖线、代码块是裸三反引号、行内 code 是
反引号本身。渲染器必须是零依赖手写（本 crate 禁构建工具），且必须是**安全的**——它输出的
每个来自模型的字符串都走文本节点，绝不拼 HTML。

场景: 块级与行内语法 等 4 项见证
  标签: critical
  测试:
    过滤: test_markdown_renders_headings_lists_and_code_fences
    过滤: test_markdown_renders_tables
    过滤: test_markdown_renders_inline_code_and_emphasis
    过滤: test_markdown_leaves_unterminated_fence_literal
    层级: 集成
  假设 一份含标题/有序与无序列表/围栏代码块的文档；一份 GFM 表格；一份含行内 code、粗体、链接的行；一份流式中尚未闭合的围栏
  当 渲染
  那么 以下各条同时成立：
    - 块级语法：标题产出对应级别元素，列表产出列表元素，围栏代码块产出 `pre > code` 且带语言标记
    - 表格：产出 `table`，首行是 `th`，其余是 `td`（GFM 的 `|---|` 分隔行不产出单元格）
    - 行内语法：行内 code 产出 `code`（内容原样，不再解析其中的 markdown）；粗体产出 `strong`；链接产出 `a` 且 `href` 只接受安全协议
    - 未闭合围栏：流式中的半截代码块按纯文本段渲染，不产出半个 `pre`（否则每个 delta 都在重建节点树）

场景: 渲染器绝不解释 HTML 等 2 项见证
  标签: critical
  测试:
    过滤: test_markdown_never_interprets_html
    过滤: test_markdown_rejects_unsafe_link_protocols
    层级: 集成
  假设 模型输出里含 `<script>`、`<img onerror=...>` 与 `javascript:` 链接
  当 渲染
  那么 以下各条同时成立：
    - 标签按字面文本显示：不产出 script/img 元素，尖括号内容作为文本出现在输出里
    - 危险协议链接不可点击：`javascript:` / `data:` 的 `href` 被拒绝（降级为纯文本或空 href），
      只允许 `http(s)` / `mailto` / 站内相对路径

### Rule: tool-projection — 工具结果按类型投影（Phase 4）

原始 JSON 参数与结果此前一律铺开：`write` 的 arguments 是一整份文件体，与结果视觉同级。
投影把每种工具压成「一行的摘要 + 按需展开的体」。

场景: 五类工具的投影 等 3 项见证
  标签: critical
  测试:
    过滤: test_render_projects_each_tool_family
    过滤: test_render_collapses_long_tool_output
    过滤: test_render_strips_ansi_from_tool_output
    过滤: test_embedded_cjk_font_actually_renders
    层级: 集成
  假设 bash / read / edit / grep / 未知工具各一条调用与结果；一条超过折叠阈值的输出；一条含 ANSI 转义序列的输出
  当 渲染工具行
  那么 以下各条同时成立：
    - 每类有专属摘要：bash 显示命令、read/edit 显示路径、grep 显示模式、未知工具回落到自己的名字
      （回落意味着新工具无需改渲染器就可显示）
    - 超长输出折叠：默认显示末 15 行，其余给「展开全部（N 行）」；行数写在按钮上
    - ANSI 剥除：输出里不残留 `\\u001b[` 序列（终端颜色码在浏览器里是乱码）

### Rule: embedded-font — 内嵌 CJK 子集（Phase 4，裁决 3）

不依赖系统字体：两份 woff2 随二进制内嵌，靠 `unicode-range` 分流，纯英文界面永不下载 CJK 段。
代价是二进制 +1.8 MB（实测 29.7 MB → 结构上多 1.83 MB 的 `.rodata`）。

子集必须覆盖 **GB2312 全集**而不是只取一级：「渲」「阈」在二级区，而「渲染」「阈值」是本仓的
核心词。源字体本身缺 `▸ ✕ ✓` 等字形（实测），所以这些符号一律用 CSS 画或用 SVG，不依赖字符。

场景: 字体真的被浏览器加载 等 2 项见证
  标签: critical
  测试:
    过滤: test_embedded_cjk_font_actually_renders
    过滤: test_content_version_hashes_through_the_protocol_single_source
    层级: 集成
  假设 一个已打开的页面，以及一次对 `14px "Shadow UI Sans"` 的显式加载（字串含「渲」「阈」这两个二级区汉字）
  当 等 `document.fonts.ready`，再枚举 `document.fonts`
  那么 以下各条同时成立：
    - 内嵌面全部 `loaded`：任一子集 404 或解析失败都会让该面停在 `unloaded`——那时页面会静默回落到
      系统字体，在恰好有中文字体的机器上看不出问题，这条断言把那种退化变成红
    - 家族名是 `Shadow UI Sans`：OFL 保留字体名，修改版不得沿用 Noto/Source
    - 字形可度量：`渲` 的宽度非零（缺字形会画成豆腐块，仍有宽度——那一层由截图基线兜）
