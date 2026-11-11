---
kind: requirement
id: REQ-SHADOW-049-PILL-DISMISS
title: "pill 的丢弃"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

选区常常是误操作。操作者需要一个在提交前把它丢掉的动作，且丢弃本身不能改动他正在写的东西。

## Requirements

[REQ-SHADOW-049-PILL-DISMISS] 操作者 MUST 能在提交前丢弃 pill：prompt 缓冲区为空时按 Backspace，
或任意时刻按 `Ctrl+X`。丢弃 MUST NOT 改动缓冲区的任何字节或光标位置。丢弃后同一连接口的选区
MUST NOT 被后续编辑器事件立即推回（按端口抑制，另一窗口的选区不受影响）。 `### 归属`

本需求由 `specs/generated/shadow-cli.spec.md` 的 Rule `ide-pill-scan-isolation` 见证。

## Scenarios

Scenario: 由合约场景见证
  Given a prerequisite holds
  When 运行该 Rule 的场景
  Then 本条款的每条 MUST 由 Rule `ide-pill-scan-isolation` 中至少一个具名测试判定

## Dependencies

- REQ-SHADOW-049-PILL

## Source Trace

- REQ-SHADOW-049-PILL 分层拆分（2026-11-11：父需求列了 child，graph gate 要求每个 child 有独立文档；
  「一个需求一个 spec」也要求按 crate 拆分，否则 requirement-multiple-specs 报错）
- specs/generated/shadow-cli.spec.md：Rule `ide-pill-scan-isolation`

## Open Questions

None.
