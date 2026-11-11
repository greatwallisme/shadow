---
kind: requirement
id: REQ-SHADOW-049-PILL-SCAN
title: "pill 不进入任何扫描输入"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

pill 是显示装饰。一旦它进入提交路由判定、补全扫描或提及扫描的输入，`/co` 不再匹配 `/commit`、
`@src` 的 span 会整体偏移，一个纯装饰就能把补全面打坏。

## Requirements

[REQ-SHADOW-049-PILL-SCAN] 提交路由判定、补全扫描（`/` 命令名、`@` 提及、skill 名、文件路径）与
编辑器写入 MUST 只读 prompt 缓冲区。pill 内容 MUST NOT 进入上述任何一处；这些面读到的输入 MUST
与没有 pill 时逐字节相同。 `### 归属`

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
