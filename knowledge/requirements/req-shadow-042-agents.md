---
kind: requirement
id: REQ-SHADOW-042-AGENTS
title: "agent 正文模板变量渲染面"
liveness: auto
status: accepted
tags: [functional, agents]
---

## Problem

REQ-SHADOW-042 拆分的 agents 面：`.shadow/agents/*.md` 正文（system prompt）无变量
锚点。2026-10-13 用户定夺渲染面含 agent 正文（比 CC 2.1.212 实证面多一面）。父需求
保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-AGENTS] agent 正文 MUST 经统一渲染管道替换 `${SHADOW_PROJECT_DIR}`、
`${SHADOW_SESSION_ID}`、`${SHADOW_EFFORT}`（有值时）；agent 定义无 skill 目录来源，
`${SHADOW_SKILL_DIR}` MUST 保留原文；未定义 `${...}` 形参 MUST 保留原文。

## Scenarios

Scenario: 正文三变量替换
  测试:
    过滤: test_agent_body_renders_identity_variables
    层级: 单元
  假设 一份 agent 正文含 `${SHADOW_PROJECT_DIR}`、`${SHADOW_SESSION_ID}`、`${SHADOW_EFFORT}` 且会话两值齐备
  当 agent 加载渲染
  Then 正文含项目 cwd、会话 id、effort 值

Scenario: skill_dir 无来源保留原文
  测试:
    过滤: test_agent_body_skill_dir_placeholder_kept_verbatim
    层级: 单元
  假设 agent 正文含 `${SHADOW_SKILL_DIR}`
  当 agent 加载渲染（无 skill 目录来源）
  Then 该形参逐字保留

Scenario: 未定义形参保留原文
  测试:
    过滤: test_agent_body_undefined_form_kept_verbatim
    层级: 单元
  假设 agent 正文含 `${OTHER_VAR}`
  当 agent 加载渲染
  Then 该形参逐字保留

## Dependencies

- REQ-SHADOW-042

## Source Trace

- 2026-10-13 用户定夺：渲染面含 agent 正文（CC 文档口径有、其 2.1.212 实现未见）
- CC 锚点：skill/command 同管道（plugins/3751.js）

## Open Questions

None.
