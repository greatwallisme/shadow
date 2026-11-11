---
kind: requirement
id: REQ-SHADOW-049-PILL-CONSUME
title: "pill 随提交消耗"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

一次提交只应当附带一份选区。若 pill 在提交后继续显示，操作者会以为下一条消息也带上了同一份上下文。

## Requirements

[REQ-SHADOW-049-PILL-CONSUME] 提交 MUST 消耗 pill：该条消息附带一次性的选区上下文，pill 随即消失。
选区此后若变化，编辑器事件会推出新的 pill。 `### 归属`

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
