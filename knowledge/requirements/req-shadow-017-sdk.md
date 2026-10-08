---
kind: requirement
id: REQ-SHADOW-017-SDK
title: "SDK SDK 双轨面"
liveness: auto
status: accepted
tags: [functional]
---

## Problem

SDK（REQ-SHADOW-017）按 capability 归属拆分的 SDK 面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-017-SDK] shadow MUST 提供双轨 SDK：进程内 Rust 库 + 进程外协议客户端，并交付 conformance 测试套件。

## Scenarios

Scenario: 双轨一致性
  Given 同一会话操作序列
  When 分别经进程内与进程外 SDK 执行
  Then 两者事件流语义一致（输出对拍结果）

## Dependencies

- REQ-SHADOW-017

## Source Trace

- REQ-SHADOW-017 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-sdk.spec.md

## Open Questions

None.
