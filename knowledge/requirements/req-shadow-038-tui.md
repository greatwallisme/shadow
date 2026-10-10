---
kind: requirement
id: REQ-SHADOW-038-TUI
title: "subagent 委派卡身份面 TUI 呈现面"
liveness: auto
status: accepted
tags: [functional, tui]
---

## Problem

subagent 委派卡身份面（REQ-SHADOW-038）按 capability 归属拆分的 TUI 呈现面：折叠头行渲染 description 单行摘要（什么任务），委派行 label 渲染 agent 名（谁在做）且不再嵌入 prompt 文本，Ctrl-O 展开任务卡渲染各委派的实时活动投影尾而非 prompt 参数面。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-038-TUI] task 卡折叠头行 MUST 渲染 `description` 的单行摘要；携带 `description` 的记录 MUST NOT 在头行渲染 prompt 文本。委派行 label MUST 为 agent 名且 MUST NOT 嵌入 prompt 摘要。Ctrl-O 展开任务卡 MUST 按委派渲染其活动流的投影尾（有界，超出以省略行计量），MUST NOT 渲染 prompt 参数面；展开尾随活动流增长刷新。无 `description` 的历史记录（改版前会话回放）头行 MUST 渲染 `prompt N 行` 形式的有界 fallback。非 task 工具卡展开面 MUST 保持既有参数+结果形态。

## Scenarios

Scenario: description 单行头
  测试:
    过滤: test_tool_card_task_description_head
    层级: 单元
  假设 一次携带 description 的 task 调用卡
  当 取折叠行集
  Then 头行为 description 单行摘要且不含 prompt 文本

Scenario: 旧回放行数 fallback
  测试:
    过滤: test_tool_card_task_head_legacy_line_count
    层级: 单元
  假设 一次无 description 的历史 task 调用卡（prompt 多行）
  当 取折叠行集
  Then 头行为 prompt 行数计数的单行 fallback 且不含 prompt 文本

Scenario: 委派行仅 agent 名
  测试:
    过滤: test_subagent_row_label_agent_only
    层级: 单元
  假设 一张 task 卡收到 start 记录
  当 取委派行 label
  Then label 为 agent 名且不含 prompt 摘要文本

Scenario: 并行扇出无 prompt 墙
  测试:
    过滤: test_task_card_fanout_no_prompt_wall
    层级: 单元
  假设 一张 task 卡收到三个委派的 start/usage/stop 记录
  当 取折叠全行集
  Then 行集中 prompt 原文出现零次且行数有界

Scenario: 展开实时活动尾
  测试:
    过滤: test_task_card_expand_live_tail
    层级: 单元
  假设 一张 task 卡其委派活动流已有内容
  当 展开取行集
  Then 各委派渲染活动投影尾且行集不含 prompt 参数面

Scenario: 展开尾有界省略
  测试:
    过滤: test_task_card_expand_tail_cap
    层级: 单元
  假设 某委派活动流超过投影尾上限
  当 展开取行集
  Then 该委派至多渲染上限行并以省略行计量被隐藏行数

Scenario: 非 task 卡展开不变
  测试:
    过滤: test_tool_card_expand_non_task_unchanged
    层级: 单元
  假设 一张 bash 卡
  当 展开取行集
  Then 行集含 bash 命令源行族与结果行族，且超过 20 行的命令族以省略行计量

Scenario: 携带 description 不触发 fallback
  测试:
    过滤: test_tool_card_task_description_head
    层级: 单元
  假设 一次携带 description 的 task 调用卡
  当 取折叠行集
  Then 头行不含行数计数的 fallback 形态

## Dependencies

- REQ-SHADOW-038

## Source Trace

- 父需求 REQ-SHADOW-038 分层拆分（2026-10-10，036/033 先例）
- crates/shadow-tui/src/render/mod.rs:2221（task 摘要）、:2530-2534（头行装配）、:3448-3453（委派行 label）、:2510-2586（行族单源）
- specs/capabilities/shadow-tui.spec.md: task-card-description-head / task-card-row-agent-label / task-card-expand-live-tail

## Open Questions

None.
