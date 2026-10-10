---
kind: requirement
id: REQ-SHADOW-038-CORE
title: "subagent 委派卡身份面 task 工具参数面"
liveness: auto
status: accepted
tags: [functional, tools]
---

## Problem

subagent 委派卡身份面（REQ-SHADOW-038）按 capability 归属拆分的 core 参数面：task 工具 schema 必须给模型一个承载「这次委派是什么」的必填通道，运行时对缺失该通道的调用硬错（模型获错可重试），`agent` 顶层参数补 schema 声明（解析已存在，模型此前只能走 JSON-in-prompt 信封）。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-038-CORE] task 工具 schema MUST 声明必填 `description`（本次委派的短描述）与可选 `agent`（目标 agent 名）属性，`prompt` 保持必填；运行时对缺失 `description` 的调用 MUST 以工具错误拒绝；既有 JSON-in-prompt 信封与顶层 `agent` 解析路径 MUST 保持兼容。

## Scenarios

Scenario: schema 声明 description 必填
  测试:
    过滤: test_task_tool_schema_requires_description
    层级: 单元
  假设 task 工具的 ToolDefinition
  当 读取 input_schema
  Then properties 含 description 字符串属性且 required 含 description 与 prompt

Scenario: schema 声明 agent 可选
  测试:
    过滤: test_task_tool_schema_declares_agent
    层级: 单元
  假设 task 工具的 ToolDefinition
  当 读取 input_schema
  Then properties 含 agent 字符串属性且 agent 不在 required

Scenario: 缺失 description 运行时硬错
  测试:
    过滤: test_task_tool_missing_description_rejected
    层级: 单元
  假设 一次只携带 prompt 的 task 调用
  当 工具执行
  Then 返回工具错误且错误面指明 description 缺失

Scenario: JSON-in-prompt 信封保持兼容
  测试:
    过滤: test_task_tool_envelope_still_dispatches
    层级: 单元
  假设 一次 prompt 为 JSON 对象（agent+prompt 信封）且携带 description 的调用
  当 工具执行
  Then 按 agent 名派发且 description 不影响派发语义

## Dependencies

- REQ-SHADOW-038

## Source Trace

- 父需求 REQ-SHADOW-038 分层拆分（2026-10-10，036/033 先例）
- crates/shadow-core/src/tooling/mod.rs:3392-3438（TaskTool 定义；agent 顶层解析 contract 164 review F1）
- specs/capabilities/shadow-core.spec.md: task-description-param

## Open Questions

None.
