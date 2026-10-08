---
kind: requirement
id: REQ-SHADOW-002-CLI
title: "CLI 三模式 模式外壳面"
liveness: auto
status: accepted
tags: [functional, cli]
---

## Problem

CLI 三模式（REQ-SHADOW-002）按 capability 归属拆分的模式外壳面：run --json / rpc / resume
三类模式行为落在 shadow-cli。父需求保留条款与溯源，本需求承载外壳面验收场景；
满足面恰好一份 capability，plan work unit 恰一合约。

## Requirements

[REQ-SHADOW-002-CLI] `shadow run "<prompt>" --json` MUST 输出结构化 JSON 且非 JSON 模式 stdout 无结构化污染。

## Scenarios

Scenario: run 输出结构化 JSON
  Given 一个真实或 mock 会话转录
  When 执行 `shadow run "读取 README" --json`
  Then 返回退出码 0
  Then stdout 输出可被 serde_json 解析的对象

Scenario: 非 JSON 模式 stdout 无结构化污染
  Given 终端环境
  When 执行 `shadow run "hi"`（不带 --json）
  Then stdout 不含 JSON 包装前缀

## Dependencies

- REQ-SHADOW-002

## Source Trace

- REQ-SHADOW-002 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-cli.spec.md

## Open Questions

None.
