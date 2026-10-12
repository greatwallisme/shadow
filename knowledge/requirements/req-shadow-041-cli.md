---
kind: requirement
id: REQ-SHADOW-041-CLI
title: "asyncrewake 装配映射、退出收割与唤起投递面（idle/busy/连续帽/resume）"
liveness: auto
status: accepted
tags: [functional, cli, hooks]
---

## Problem

REQ-SHADOW-041 按 capability 归属拆分的宿主面：装配层无第三态映射（NF-4 根因之二），
interactive 无消费臂，run 模式退出收割不落事件，resume 重建不识别新事件。父需求保留
条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-041-CLI] 装配层 MUST 将配置第三态映射为运行时 `HookMode::AsyncRewake`；
run（一次性）模式 MUST 在退出收割批排走全部通告并落 `HookRewake` 事件持久化且一律不
唤起；interactive 空闲态收到 blocking 通告 MUST 以 system-reminder 包络体为输入走用
户提交同一条路径自动开新回合（来源标注 harness，不新增 prompt 事件变体）；忙碌态收到
blocking 通告 MUST 在回合边界经既有排队注入面（223/224，queued_prompt_source）以
system-reminder 包络进入当前回合；连续 3 次纯由 rewake 链式唤起的回合后第 4 跳 MUST
降级为仅事件记录+诊断行点名，任何用户输入 MUST 重置计数；resume 重建 MUST 将
`HookRewake` 事件重放为尾 user message 且不劈开 tool 调用相邻对。

## Scenarios

Scenario: 装配映射第三态
  测试:
    过滤: test_asyncrewake_mode_assembly_mapping
    层级: 单元
  假设 配置 hook 条目 mode 为 asyncrewake
  当 装配 hook 规格
  Then 运行时执行态为 AsyncRewake（输出：装配后的 mode）

Scenario: run 退出收割落事件不唤起
  测试:
    过滤: test_run_exit_harvest_persists_rewake_events
    层级: 集成
  假设 run 会话派发 asyncrewake 钩子且后台完成于退出前
  当 退出收割批执行
  Then 全部通告落 HookRewake 事件且无任何唤起行为（输出：持久化事件数）

Scenario: 空闲 blocking 通告自动开新回合
  测试:
    过滤: test_idle_rewake_blocking_opens_new_turn
    层级: 集成
  假设 interactive 会话空闲且收到 blocking 通告
  当 排水臂处理
  Then 以 system-reminder 包络体为输入走用户提交同路径开新回合（输出：新回合的输入来源标注）

Scenario: 忙碌 blocking 通告回合边界注入
  测试:
    过滤: test_busy_rewake_injects_reminder_at_tool_boundary
    层级: 集成
  假设 interactive 会话回合进行中收到 blocking 通告
  当 回合到达下一工具边界
  Then system-reminder 包络体经排队注入面进入当前回合（输出：注入消息角色与包络）

Scenario: 连续帽第 4 跳降级
  测试:
    过滤: test_rewake_chain_cap_degrades_fourth_hop
    层级: 集成
  假设 连续 3 次纯由 rewake 链式唤起的回合后第 4 条 blocking 通告到达
  当 排水臂处理
  Then 仅落事件与诊断行点名、不开新回合（输出：诊断行文本）

Scenario: 用户输入重置连续帽
  测试:
    过滤: test_user_input_resets_rewake_chain_cap
    层级: 集成
  假设 连续计数非零
  当 用户提交输入
  Then 计数归零且后续 blocking 通告恢复正常唤起（输出：重置后的计数）

Scenario: resume 重放为尾 user message
  测试:
    过滤: test_hook_rewake_resume_replays_tail_user_message
    层级: 单元
  假设 会话事件含 HookRewake 事件
  当 reconstruct_messages 重建
  Then 事件重放为尾 user message 且不劈开 tool 调用相邻对（输出：重建消息角色序列）

## Dependencies

- REQ-SHADOW-041

## Source Trace

- 父需求 REQ-SHADOW-041 分层拆分（2026-10-12，REQ-040 先例）
- crates/shadow-cli/src/run.rs:5615（FileChangeNotice 重建臂先例：尾 user message
  不劈 tool 相邻对）；crates/shadow-cli/src/interactive.rs（idle select 臂 / 223/224
  排队注入面）
- 设计提案 .planning/2026-10-04-third-party-review-fixes/design-async-rewake-v2.md
  §4.2、§4.6、§4.7

## Open Questions

None.
