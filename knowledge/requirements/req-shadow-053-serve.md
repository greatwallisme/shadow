---
kind: requirement
id: REQ-SHADOW-053-SERVE
title: "远程面插件命令通道：可 await 的斜杠判定"
liveness: auto
status: accepted
tags: [serve, commands]
---

## Problem

REQ-SHADOW-053 的服务端面：判定函数必须能执行命令体，才能回答「这一行展开成什么」。父需求保留
条款与溯源，本需求承载传输层验收场景。

## Requirements

[REQ-SHADOW-053-SERVE] `SlashDispatch::classify` MUST 返回可 await 的 future（对象安全用 boxed
future）；`submit` MUST await 它再决定提交文本。判定 MAY 执行命令体（插件命令在阻塞池里跑），
但 MUST NOT 自己提交回合。

[REQ-SHADOW-053-SERVE] 判定结果语义不变：展开后的文本进入模型上下文、`Compact` 走压缩轮、
`Refused` 回 `invalid_prompt` 且不开新回合。

## Scenarios

Scenario: 判定被 await 且展开文本进入模型
  Given 一个先让出执行权再返回展开文本的判定函数
  When 提交该命令行
  Then 模型与会话文件都收到展开后的文本，而不是命令原文

## Dependencies

- REQ-SHADOW-053

## Source Trace

- specs/generated/shadow-server.spec.md：Rule `serve-slash-channel`
- crates/shadow-server/src/driver.rs（`SlashDispatch` / `submit`）

## Open Questions

None.
