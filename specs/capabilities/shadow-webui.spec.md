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
