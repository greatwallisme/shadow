---
kind: requirement
id: REQ-SHADOW-041-CONFIG
title: "hook 条目 asyncrewake 第三执行态的配置表达面"
liveness: auto
status: accepted
tags: [functional, config, hooks]
---

## Problem

REQ-SHADOW-041 按 capability 归属拆分的配置面：`HookEntryMode` 刻意只表达 sync/async
两态（NF-4 根因之一），用户无法在 shadow.toml 声明第三执行态。父需求保留条款与溯源；
满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-041-CONFIG] hook 条目 `mode` MUST 接受小写字符串 `asyncrewake` 为第三执行
态；`mode` 值为其他任何拼写（含 camelCase `asyncRewake`）MUST 在载入期报错，报错文本
MUST 列出全部合法词汇；既有 `sync` / `async` 的解析与语义 MUST 保持逐字节不变。

## Scenarios

Scenario: asyncrewake 模式表达
  测试:
    过滤: test_hook_mode_asyncrewake_expressible
    层级: 单元
  假设 某 hook 条目 `mode = "asyncrewake"`
  当 载入配置
  Then 该条目 mode 解析为第三执行态（输出：装配层收到的执行态枚举）

Scenario: camelCase 拼写拒绝
  测试:
    过滤: test_hook_mode_rejects_camelcase_spelling
    层级: 单元
  假设 某 hook 条目 `mode = "asyncRewake"`
  当 载入配置
  Then 载入报错且报错文本列出 `sync` / `async` / `asyncrewake` 全部合法词汇

## Dependencies

- REQ-SHADOW-041

## Source Trace

- 父需求 REQ-SHADOW-041 分层拆分（2026-10-12，REQ-040 先例）
- crates/shadow-config/src/lib.rs（resolve_hook_mode：现仅接受 "sync"/"async"）
- 设计提案 .planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md §4.1

## Open Questions

None.
