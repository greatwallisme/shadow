---
kind: requirement
id: REQ-SHADOW-033
title: "排队输入与转向注入"
liveness: auto
status: accepted
tags: [functional, tui, interaction]
---

## Problem

回合进行中用户输入若被丢弃或强制打断，交互体验断裂；主流 agent harness（Claude Code）
的既定行为是排队与转向（steer）：当前回合结束后按序投递，或注入当前回合改变方向。

分层说明：steering 注入面落 shadow-core，TUI 排队区呈现面落 shadow-tui。

## Requirements

[REQ-SHADOW-033] 本需求为分组节点：注入面与呈现面的规范性条款 SHOULD 分别经 REQ-SHADOW-033-INJECT 与 REQ-SHADOW-033-TUI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-033-INJECT
- REQ-SHADOW-033-TUI

## Dependencies

- REQ-SHADOW-009 (TUI)
- REQ-SHADOW-008 (上下文与缓存纪律)

## Source Trace

- doc/prd.md#section-6.2: 交互面
- specs/capabilities/shadow-cli.spec.md#shadow-223-tui-queued-input
- specs/capabilities/shadow-core.spec.md#shadow-224-tui-queued-steering-injection
- git 223/224（2026-09-29/30 交付）

## Open Questions

None.
