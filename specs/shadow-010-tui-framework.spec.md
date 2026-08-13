spec: task
name: "shadow-010-tui-framework"
inherits: project
tags: [m1, tui, ratatui]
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
- 退出时恢复终端原始模式（`raw_mode`）与备用屏幕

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

场景: 冷启动首帧
  测试:
    过滤: test_cold_start_to_first_frame
    层级: 集成
  假设 release 二进制与基准环境
  当 从进程启动到 TUI 首帧可交互
  那么 耗时小于 300ms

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

场景: 退出恢复终端
  测试:
    过滤: test_exit_restores_terminal
    层级: 集成
  假设 一次强制退出
  当 清理
  那么 终端恢复 `raw_mode` 且备用屏幕退出

场景: 渲染异常不崩溃
  测试:
    过滤: test_render_error_no_crash
    层级: 单元
  假设 事件载荷异常
  当 渲染
  那么 渲染层降级且进程不崩溃

## 排除范围

- 终端环境适配（TTY 检测 / TERM / SSH / tmux，合约 011）
- 三层测试中 PTY 端到端（合约 011 相关验收）
