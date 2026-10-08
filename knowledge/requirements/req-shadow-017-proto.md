---
kind: requirement
id: REQ-SHADOW-017-PROTO
title: "SDK wire 单源面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

SDK（REQ-SHADOW-017）按 capability 归属拆分的协议单源面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-017-PROTO] 会话 JSONL wire schema MUST 以 shadow-protocol 为唯一真源，各面不得自建。

## Scenarios

Scenario: wire 单源
  Given 任一传输面的会话写入
  When 校验 schema 来源
  Then wire 词汇与版本均出自 shadow-protocol（输出单源证据）

## Dependencies

- REQ-SHADOW-017

## Source Trace

- REQ-SHADOW-017 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-protocol.spec.md

## Open Questions

None.
