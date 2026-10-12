---
kind: requirement
id: REQ-SHADOW-040-HOOKS
title: "hooks env 与 HttpHook header 的 vault 引用面"
liveness: auto
status: accepted
tags: [functional, security, hooks]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的 hooks 面：hook 命令的注入环境变量值与
`HttpHook.headers` 值支持 `vault://` 显式引用，runner 派发前在单一解析点出值——密钥
不落 hooks 配置明文，也不经任何 hook 观测面（trail 行/deny 理由/失败事件）出现。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-HOOKS] hook 命令 env 值与 `HttpHook.headers` 值为显式 vault 引用时，
runner MUST 在派发前经注入解析器出值；未知名引用 MUST 使该次派发以含引用名的失败上浮
且遵循该 hook 的 failure_policy，值 MUST NOT 出现在 trail 行/deny 理由/失败事件任一
观测面。非引用值行为 MUST 保持逐字节不变。

## Scenarios

Scenario: 命令钩子 env 引用派发前解析
  测试:
    过滤: test_hook_env_vault_reference_resolved
    层级: 单元
  假设 命令钩子 env 值为 vault 引用且解析器含该条目
  当 派发钩子
  Then 子进程环境变量持解析值（输出：探针钩子回显注入变量名存在）

Scenario: HttpHook header 引用解析
  测试:
    过滤: test_http_hook_header_vault_reference_resolved
    层级: 单元
  假设 HttpHook 某 header 值为 vault 引用且解析器含该条目
  当 构造出站请求
  Then header 持解析值且请求观测面仅见头名（输出：头值不出现在任何日志面）

Scenario: 未知名引用按 failure_policy 上浮
  测试:
    过滤: test_hook_unknown_vault_reference_follows_failure_policy
    层级: 单元
  假设 钩子 env 引用未知名且 failure_policy 分别为 continue 与 block
  当 派发钩子
  Then continue 臂失败行进观测面、block 臂阻塞操作，两臂值零出现（输出：失败行含引用名）

Scenario: 非引用值逐字节不变
  测试:
    过滤: test_hook_non_reference_value_unchanged
    层级: 单元
  假设 钩子 env 值为普通字符串
  当 派发钩子
  Then 注入值与配置逐字节相等（输出：回归面零扰动）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- crates/shadow-hooks/src/event.rs:252（HttpHook 结构）、crates/shadow-core/src/agent/hooks.rs
  （派发与观测面单源）
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §7
- specs/capabilities/shadow-hooks.spec.md（vault-hook-reference Rule）

## Open Questions

None.
