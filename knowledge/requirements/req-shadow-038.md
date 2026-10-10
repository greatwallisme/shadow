---
kind: requirement
id: REQ-SHADOW-038
title: "subagent 委派卡身份面（description 通道 + 实时展开）"
liveness: auto
status: accepted
tags: [functional, tools, tui]
---

## Problem

task 工具（委派 subagent）的模型面 schema 只有 `prompt` 一个参数，没有任何承载「这次委派是什么」的身份通道。渲染层只能从 prompt 挤摘要，挤出来是整段 prompt 的 wrap 文本墙：头行渲染一遍（`tool_arg_summary("task")` 无截断取 `prompt` 全文），每条委派行再嵌一遍（`apply_subagent_start` 复用同一摘要）——并行扇出 N 个子代理时同一段 prompt 墙渲染 N+1 遍，占据内容输出区。展开态（Ctrl-O）显示 prompt 的 JSON 转义墙对操作者毫无信息量。

参考实现（claude-code AgentTool）以 schema 必填 `description`（模型调用时现写 3-5 词短描述）实现单行互异卡：头行 = description（什么任务），委派行 = agent 名（谁在做）；展开态呈现子代理实时活动而非 prompt。

分层说明：task 工具 schema 与运行时必填校验落 shadow-core；卡片头行/委派行/展开实时尾落 shadow-tui。

## Requirements

[REQ-SHADOW-038] 本需求为分组节点：task 工具参数面与运行时校验、TUI 委派卡呈现面的规范性条款 MUST 分别经 REQ-SHADOW-038-CORE 与 REQ-SHADOW-038-TUI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-038-CORE
- REQ-SHADOW-038-TUI

## Dependencies

- REQ-SHADOW-006 (工具系统)
- REQ-SHADOW-026 (子代理)

## Source Trace

- /root/project/reference/claude-code/packages/tool-registry/src/tools/AgentTool/AgentTool.tsx:168-172（description required + prompt + subagent_type schema）
- /root/project/reference/claude-code/packages/tool-registry/src/tools/AgentTool/UI.tsx:475-485（头行渲染 = description）
- crates/shadow-core/src/tooling/mod.rs:3392-3438（TaskTool 定义与 agent 顶层参数既有解析）
- crates/shadow-tui/src/render/mod.rs:2221（task 摘要无截断取 prompt 全文）、:3448-3453（委派行 label 嵌同一摘要）
- specs/capabilities/shadow-core.spec.md: task-description-param
- specs/capabilities/shadow-tui.spec.md: task-card-description-head / task-card-row-agent-label / task-card-expand-live-tail
- 2026-10-10 立项（用户批评 subagent 显示未折叠、prompt 文本墙占据内容输出区；首轮首行 digest 方案被否决——固定前缀 prompt 下所有卡同形；用户定夺 description 必填 + 展开态显实时活动）

## Open Questions

None.
