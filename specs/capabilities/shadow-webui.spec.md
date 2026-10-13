spec: capability
name: "shadow-webui"
tags: [capability]
satisfies: [REQ-SHADOW-016-WEBUI, REQ-SHADOW-036-WEBUI]
---

## 意图

零构建 Vanilla JS Web UI 的长寿命行为真相库（M2 建约；规则自 029 promote 累积）。

## 完成条件

<!-- 来源: shadow-029-remote-server -->
### Rule: webui — Web UI

场景: 浏览器远程驱动
  测试:
    过滤: test_webui_remote_drive
    层级: 集成
  假设 serve 已启动且已认证
  当 浏览器连接 Web UI 并发起一条消息
  那么 远端会话产生事件且 UI 收到回显

场景: Web UI 资源加载失败
  测试:
    过滤: test_webui_asset_load_failure
    层级: 集成
  假设 Web UI 静态资源缺失
  当 浏览器请求
  那么 返回错误响应且服务不崩溃

<!-- [029 修订 2026-10-07 批4d] 第三方复审 webui 面（NU-1/WU-2/NU-3/WU-5/WU-6/NU-4/NU-5/NU-6/WU-8）：内嵌资产行为面钉定——(1) turn_completed 帧闭合当前 assistant 块，下回合 text_delta 开新块不跨回合粘连；(2) 图片附件入队点判别上限（MAX_IMAGES 同步门仅提前反馈，批量拖放超额不入队）；(3) 客户端 MIME 白名单与字节预检对齐服务端 UPLOAD_MEDIA_TYPES 四种（png/jpeg/gif/webp）；(4) 提问对话框对非数组 questions 守卫不抛 TypeError；(5) question_answer 提交前校验 ws.readyState，断线作答不得静默蒸发；(6) 作答错误帧（error 事件 kind=question 且消息反引号提及活动对话框 call_id——按文本提指匹配非结构化关联；mismatch 臂消息含双 id、stale-replace 臂以 Declined 静默收场走 tool_result 臂面）关闭提问对话框（合约 189 决策行同面）；(7) FileReader onerror 可观测不静默丢弃；(8) 审批卡 settle 摘除 pending class、pending 卡在位时重复 permission_request 帧不追加信息行；(9) WebAssets::get 归一化（/ ↔ /index.html）与 MissingAsset 分支以 shadow-webui 内联单元测试覆盖，本场景层级改标集成（实绑测试在 shadow-server/tests/serve.rs，原标「单元」名不副实）——判别面 = shadow-server/tests/serve.rs 资产契约断言 + shadow-webui 内联测试 -->

<!-- 来源: REQ-SHADOW-036-WEBUI -->
### Rule: tool-result-notice-row — 时间线 tool_result 与 cwd 重置提示行

场景: notice 渲染
  测试:
    过滤: test_app_js_tool_result_notice_row
    层级: 单元
  假设 时间线收到携带 cwd_reset notice 的 tool_result 事件（app.js 源面）
  当 事件臂处理该事件
  Then 工具结果行可见且 cwd 重置提示行恰一次（notice 守卫内构造）

场景: 无 notice 不渲染
  测试:
    过滤: test_app_js_tool_result_without_notice_stays_silent
    层级: 单元
  假设 tool_result 事件不含 notice
  当 事件臂处理该事件
  Then 不存在无守卫的提示行构造（渲染仅发生在 notice 守卫内）

<!-- [修订 2026-10-14 批6-WU-1] 第三方复审 WU-1（HLD §5 工具卡片）+ 定夺 #23 顺延四项
     （WU-7/NU-2/NU-7）入约：用户定夺四问收齐——工具卡片=完整卡（tool_call 开卡、tool_result
     按 call_id 原位结算、结果三形渲染、结果超 10 行 details 折叠、参数超 2000 字符数据级截断、
     重复 call_id 帧不开第二卡、回合终态未结算卡收敛 interrupted、AskUserQuestion 保持提问对话
     框专用臂、call_id 映射无原型）；Escape=Decline（与 Decline 按钮同一发送路径）+焦点圈+断线
     关闭（服务端停泊提问的回合死亡臂已按 Declined 收敛）；#message 可访问名 + #conn-state
     live region；表面变量 legacy 深色默认+@supports 升级 light-dark 双值 + 附件行独立占行 +
     双卡系统共用调色板变量。评审清偿（findings-batch6-wu1-review.md）：F1 渐进增强、F3 原型污染、
     F4 终态扫尾、F5 重复卡、F6 参数截断、F7 尾空行幻影折叠。 -->
### Rule: tool-card-and-dialog — 工具卡片与对话框键面（批 6 WU-1/NU-2/NU-7/WU-7）

场景: 工具卡片按 call_id 原位结算
  测试:
    过滤: test_app_js_tool_card_opens_and_settles_by_call_id
    层级: 单元
  假设 时间线收到普通工具的 tool_call 帧（app.js 源面）
  当 同 call_id 的 tool_result 帧到达或回合终态到达
  那么 卡片原位翻转为 ok/failed 并渲染结果体、无活卡可归的结果帧保持既有单行转录行、回合边界仍未结算的卡片收敛为 interrupted 且映射无原型链暴露

场景: 结果体三形渲染
  测试:
    过滤: test_app_js_tool_card_renders_all_three_reference_forms
    层级: 单元
  假设 工具卡片结算（app.js 源面）
  当 reference 为内联文本、落盘路径、图像三形之一
  那么 分别渲染前 10 行预览加 details 折叠、file 路径行、媒体类型行

场景: 执行开始帧被活卡消费
  测试:
    过滤: test_app_js_tool_call_started_consumed_by_live_card
    层级: 单元
  假设 同 call_id 的工具卡片存活（app.js 源面）
  当 tool_call_started 帧到达
  那么 卡片已呈 running 即无新转录行；无活卡时保持未列类型兜底行

场景: 提问对话框 Escape 等价 Decline 且断线关闭
  测试:
    过滤: test_app_js_question_dialog_escape_focus_and_disconnect
    层级: 单元
  假设 提问对话框打开（app.js 源面）
  当 按 Escape、Tab 循环或连接断开
  那么 Escape 走 Decline 按钮同一路径、焦点圈定对话框内、断线关闭对话框并留通知行

<!-- lint-ack: bdd-implementation-detail-step — 语义标签场景断言对象就是资产内的 a11y 机制本身（shadow-webui 既有测试形态，同 shadow-server 资产守卫先例） -->
场景: 语义标签与连接状态 live region
  测试:
    过滤: test_index_html_labels_and_live_region
    层级: 单元
  假设 加载 index.html 资产
  当 检查语义标签
  那么 消息输入框带可访问名且连接状态为 role=status live region

场景: 表面变量亮暗自适应与附件行独立
  测试:
    过滤: test_style_css_surface_variable_and_tool_card_face
    层级: 单元
  假设 加载 style.css 资产
  当 检查表面变量与附件行
  那么 --bg 以 light-dark 双值定义且对话框消费变量、非空附件行独立占整行、工具卡携 pending 高亮

<!-- [修订 2026-10-14 批6-NU-8] 用户定夺=哈希版本参数+长缓存：index.html 子资源引用改写为
     /app.js?v=<内容指纹>（指纹取协议层 FNV-1a 单源，041 守卫封死自建副本）；版本化子资源缓存
     immutable 长 Cache-Control，index 本体 no-cache 强制再验证；资产查找键保持裸路径
     （服务端 uri.path() 剥离 query，集成测试正向钉住）。 -->
### Rule: versioned-assets — 子资源内容寻址缓存（批 6 NU-8）

场景: index 引用内容寻址版本化
  测试:
    过滤: test_embedded_index_references_versioned_subresources
    层级: 单元
  假设 装配内嵌资产集
  当 加载 index 文档
  那么 全部子资源引用携带各自内容指纹的 v 查询参数且资产查找键保持裸路径

场景: 资产缓存策略单源随资产走
  测试:
    过滤: test_cache_control_policy_is_single_sourced_per_asset
    层级: 单元
  假设 装配内嵌资产集
  当 读取各资产缓存策略
  那么 index 为 no-cache 且两个版本化子资源为 immutable 长 缓存、策略值只在 shadow-webui 定义

场景: 指纹走协议层单源且发布向量钉值
  测试:
    过滤: test_content_version_hashes_through_the_protocol_single_source
    层级: 单元
  假设 内容指纹取协议层 FNV-1a 单源
  当 对空串与单字符已知向量计算十六进制内容版本
  那么 输出与发布常量逐字节一致且固定 16 位小写
