---
kind: requirement
id: REQ-SHADOW-040-TUI
title: "vault TUI 只读面与遮蔽解锁输入"
liveness: auto
status: accepted
tags: [functional, tui, security]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的 TUI 面：`/vault` 斜杠命令提供只读管理——条目
清单（scope/名称/锁定态）、lock 清除进程内 KEK；新增与修改提示回落 CLI。口令经输入行
遮蔽组件收集（2026-10-11 用户修订：启动装配期有库即提示、可跳过，装配接线归 CLI 子单；
跳过或锁定时会话内首次需要解析时回落本组件）：逐字打 `*`、不进入输入历史、不进入
回滚缓冲、不进入会话 JSONL。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-TUI] `/vault` MUST 以只读卡呈现条目清单与锁定态且 MUST NOT 提供写入面；
lock MUST 使后续解析回到锁定态。遮蔽输入 MUST 逐字以 `*` 回显且口令字节 MUST NOT 进入
输入历史、回滚缓冲与会话 JSONL；解锁成功前 MUST NOT 出任何条目数据。卡片面 MUST NOT
遮挡输入栏与状态栏。

## Scenarios

Scenario: /vault 只读卡两态
  测试:
    过滤: test_vault_command_readonly_card_states
    层级: 单元
  假设 已解锁库含 2 条目与锁定态两种前提
  当 提交 /vault
  Then 解锁态列条目（scope/名称），锁定态仅出锁定提示，两态均无值（输出：卡面行可断言）

Scenario: 遮蔽回显与历史零入
  测试:
    过滤: test_masked_passphrase_input_echo_and_history
    层级: 单元
  假设 会话弹出解锁提示并逐键输入口令
  当 检查渲染帧与输入历史
  Then 每字符仅以 `*` 出现且历史与回滚缓冲零口令字节（输出：帧断言仅见星号）

Scenario: 解锁失败不出数据且可重试
  测试:
    过滤: test_vault_unlock_failure_retryable
    层级: 单元
  假设 以错误口令提交解锁
  当 解锁判定返回
  Then 出失败提示、零条目数据出现、提示可再次输入（输出：失败行与重提态）

Scenario: lock 后回到锁定态
  测试:
    过滤: test_vault_tui_lock_clears_session_key
    层级: 单元
  假设 已解锁会话执行 /vault lock
  当 再次查看与触发解析
  Then 锁定态呈现且解析走解锁提示（输出：锁定态两处可观测）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §6
- specs/capabilities/shadow-tui.spec.md（vault-tui-face Rule）

## Open Questions

None.
