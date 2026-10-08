---
kind: requirement
id: REQ-SHADOW-028
title: "serve WS 控制面"
liveness: auto
status: accepted
tags: [functional, server, remote]
---

## Problem

`shadow serve` 的 WebSocket 面此前只有会话转发；远端操作者需要与本地 TUI 对齐的控制能力
（打断回合、排队文本、取消工具调用），否则远端只能是旁观者。

## Requirements

[REQ-SHADOW-028] `shadow serve` 的 WS 面 MUST 提供控制面：打断进行中的回合、取消工具调用。

[REQ-SHADOW-028] WS 队列文本 MUST 在回合完成后投递，不丢失（survive turn completion）。

[REQ-SHADOW-028] WS 帧限制 MUST 与 CLI 校验限制同源且不小于后者。

[REQ-SHADOW-028] 控制面状态 MUST 与本地模式一致：cancel 后回合可继续，粘滞取消不残留。

## Scenarios

Scenario: WS 消息驱动真实回合
  Given 一个 serve 会话
  When 客户端经 WS 发送提示
  Then 服务端驱动真实 agent 回合并回传事件流（输出会话事件）

Scenario: 队列文本跨回合存活
  Given 回合进行中到达的 WS 文本
  When 回合完成
  Then 队列文本作为下一轮输入出现在新回合的提示里（输出新回合提示内容）

Scenario: 帧限制同源
  Given 超过校验限制的 WS 帧
  When 服务端接收
  Then 拒绝且拒绝阈值与 CLI 校验限制一致（输出拒绝原因）

Scenario: 打断后可继续
  Given 回合进行中
  When 客户端发送打断控制
  Then 会话产生 interrupt 事件且下一提示驱动新回合（输出 interrupt 与新回合事件）

## Dependencies

- REQ-SHADOW-016 (远程控制)
- REQ-SHADOW-017 (SDK)

## Source Trace

- doc/prd.md#section-10.2: serve 面
- specs/capabilities/shadow-server.spec.md#shadow-231-serve-ws-control-face
- git 231（2026-10-02 交付）

## Open Questions

None.
