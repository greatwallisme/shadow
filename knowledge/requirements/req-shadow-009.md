---
kind: requirement
id: REQ-SHADOW-009
title: "TUI"
liveness: auto
status: accepted
tags: [functional, tui]
---

## Problem

TUI 是 P0 个人开发者的主力工作台，必须提供 ratatui 块状流式交互界面，并在 shell 管道 / SSH / tmux 等
真实终端环境中可预期运行或降级。

## Requirements

[REQ-SHADOW-009] shadow MUST 提供 ratatui 块状流式 TUI，含流式文本、工具调用折叠卡片、diff 预览。

[REQ-SHADOW-009] TUI MUST 在管道/CI 下自动降级 headless；TERM=dumb / NO_COLOR 下可运行；tmux 分离重附重绘正常；SSH 断开后可 --resume。

[REQ-SHADOW-009] TUI MUST 正确渲染 CJK 宽字符。

[REQ-SHADOW-009] TUI MUST 支持增强键盘协议（kitty keyboard protocol / CSI u）协商：启动探测终端支持性，支持则启用精确键事件（修饰键区分、事件类型），退出/异常时恢复（Pop）；仅支持时启用，不支持/非 TTY 保持标准键事件（零行为差异承诺）。

## Scenarios

Scenario: 流式渲染
  Given 虚拟终端 TestBackend
  When 渲染一帧包含流式文本与工具卡片的状态
  Then 内存 buffer 输出与字符级 golden 快照一致

Scenario: CJK 宽字符
  Given 虚拟终端 TestBackend
  When 渲染含中文宽字符的内容
  Then 输出列宽计算不越界

Scenario: 管道降级
  Given stdout 为非终端（管道/CI）
  When 启动 shadow
  Then 不渲染 TUI，进入 headless 语义或输出明确提示

## Dependencies

None.

## Source Trace

- doc/prd.md#section-6.1: M1 TUI
- doc/prd.md#section-6.8: TUI 环境适配
- doc/prd.md#section-14.2: TUI 三层测试

## Open Questions

None.
