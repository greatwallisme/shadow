spec: task
name: "shadow-010-tui-framework"
inherits: project
tags: [m1, tui, ratatui, done]
depends: [shadow-002-core-loop, shadow-006-tool-system]
estimate: 5d
satisfies: [REQ-SHADOW-009, REQ-SHADOW-004]
---
## 意图

实现 ratatui 块状流式 TUI 框架：流式文本 + 工具调用折叠卡片 + diff 预览。
TUI 只是 core 状态的一个投影，渲染层与业务逻辑严格分离，可用无终端 golden 测试验证。

## 已定决策

- 框架：`ratatui` + `crossterm` 后端
- 块状流式渲染：流式文本 + 工具调用折叠卡片 + diff 预览
- 英文 UI（L10n 进 roadmap）
- core/view 分离：TUI 仅订阅 core 类型化事件流并渲染，渲染用 `TestBackend` 无终端 golden 快照
- CJK 宽字符列宽正确计算
- 退出时恢复终端原始模式（`raw_mode`）与备用屏幕（011 env 生命周期承载，
  `test_exit_restores_raw_mode`；渲染层的对应义务=纯投影，见「渲染纯投影」场景）
- 卡片锚定纪律（2026-09-29 修订）：一切浮层卡片（审批框 / `/mcp` / `/status` / 任务面板及
  未来任何新卡片）以四边圆角闭合盒浮于运行状态行上方、底边贴运行状态行上沿——输入编辑器、
  其上下分隔线、运行状态行与 footer 状态栏全程可见，任何卡片不得遮盖其中任何一行；极矮终端
  （131 输入带整体退役）卡片回落屏幕底缘。补全菜单（142，本就锚在输入栏上方）同域不冲突

## 边界

### 允许修改
- crates/shadow-tui/**

### 禁止做
- 不在 TUI 层实现业务决策逻辑
- 不把渲染逻辑依赖注入 core
- 不引入非 ratatui 的渲染后端

## 完成条件

### Rule: tui-render — 渲染

场景: golden 帧渲染（critical）
  标签: critical
  测试:
    过滤: test_golden_frame_render
    层级: 单元
  假设 `ratatui` + `crossterm` 的 `TestBackend` 与固定事件序列
  当 渲染一帧
  那么 内存 buffer 与字符级 golden 快照一致

场景: 冷模型首帧渲染
  测试:
    过滤: test_first_frame_renders_cold_model
    层级: 单元
  假设 冷 `Model` 与固定事件序列
  当 渲染首帧
  那么 首帧含头部带与文本内容
    （[010 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「release 二进制启动→首帧 <300ms、
    层级: 集成」以 TestBackend 单帧计时冒充——进程启动计时面归 233 资源门禁/soak 剖面，
    本场景归真为渲染层单元钉）

场景: 工具卡片折叠
  测试:
    过滤: test_tool_card_collapse
    层级: 单元
  假设 一个进行中的 `tool_call`
  当 渲染工具调用区域
  那么 显示折叠卡片且可展开

场景: diff 预览
  测试:
    过滤: test_diff_preview
    层级: 单元
  假设 一个 `edit` 工具结果含 diff
  当 渲染 diff 预览区
  那么 正确显示增删行

### Rule: tui-robustness — 鲁棒性

场景: CJK 宽字符
  测试:
    过滤: test_cjk_wide_char_render
    层级: 单元
  假设 渲染内容含中文宽字符
  当 计算列宽并绘制
  那么 列宽不越界且换行正确

场景: 渲染纯投影
  测试:
    过滤: test_render_is_pure_projection
    层级: 单元
  假设 固定事件序列
  当 渲染一帧
  那么 渲染不 panic 且不改 `Model`（纯投影，客户端可随时清理）
  并且 渲染层不触碰终端生命周期（`raw_mode` / 备用屏幕恢复由 011 env 承载）
    （[010 修订 2026-10-06 批4c1，第三方复审 tui TU-3] 原「退出恢复终端、层级: 集成」
    以仅断言渲染纯度的单元测试冒充——真 raw_mode/备用屏恢复面在 011 env 生命周期
    （`test_exit_restores_raw_mode`），本场景归真为渲染层纯度钉）

场景: 渲染异常不崩溃
  测试:
    过滤: test_render_error_no_crash
    层级: 单元
  假设 事件载荷异常
  当 渲染
  那么 渲染层降级且进程不崩溃

### Rule: tui-card-zone — 卡片锚定

场景: 卡片打开时输入栏与状态栏全程可见（critical）
  标签: critical
  测试:
    过滤: test_card_overlay_leaves_input_footer_and_activity_visible
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 审批框、/mcp 面板、/status 面板、任务面板逐一打开
  当 逐一渲染一帧
  那么 每帧输入编辑器行、上下分隔线、运行状态行与 footer 状态栏行完整可见，
    卡片不遮盖其中任何一行

场景: 卡片闭合盒底边贴运行状态行上沿
  测试:
    过滤: test_card_pane_bottom_border_above_activity_row
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 /status 面板打开
  当 TestBackend 渲染
  那么 /status 卡片为四边闭合圆角盒、底边框行恰为运行状态行的上一行
    （2026-09-29b 修订：本场景只钉 /status 一张——审批框//mcp/任务三张卡的
    同一几何由 169/183/174 各自的闭合盒场景承载，不再超claim 四卡逐一）

场景: 极矮终端卡片让开 footer 锚在内容带底缘
  测试:
    过滤: test_card_overlay_short_terminal_falls_back_to_screen_bottom
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 终端高度低于 131 输入带存活下限（<8 行）
  当 /status 面板打开并渲染
  那么 卡片底边贴 footer 状态栏上沿、footer 状态栏行完整可见，不发明新的挤压形态

场景: 卡片下限之下整卡自隐（2026-09-29b 评审修订）
  测试:
    过滤: test_card_zone_degenerate_height_renders_no_garbage
    层级: 单元
  替身: TestBackend 渲染缓冲
  假设 布局挤压使卡片带区不足两行（闭合盒边框的最小行数）
  当 /status 面板打开并渲染
  那么 卡片整体不渲染（零行带区为干净 no-op、不渲染塌缩的单行边框残迹）、
    帧不 panic 且行数不变形

## 排除范围

- 终端环境适配（TTY 检测 / TERM / SSH / tmux，合约 011）
- 三层测试中 PTY 端到端（合约 011 相关验收）
