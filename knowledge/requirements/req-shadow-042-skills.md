---
kind: requirement
id: REQ-SHADOW-042-SKILLS
title: "skill 正文与 allowed-tools 模板变量渲染面"
liveness: auto
status: accepted
tags: [functional, skills]
---

## Problem

REQ-SHADOW-042 按 capability 归属拆分的 skills 面：SKILL.md 正文与 allowed-tools 字段
引用捆绑脚本无目录锚点。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-SKILLS] skill 加载时正文与 allowed-tools 字段 MUST 经统一渲染管道替换
`${SHADOW_SKILL_DIR}`（SKILL.md 所在目录绝对路径）与 `${SHADOW_PROJECT_DIR}`（项目 cwd）；
正文中的未定义 `${...}` 形参 MUST 保留原文（不报错、不置空）；渲染 MUST 经全仓单管道
（REQ-SHADOW-042 分组条款）。

## Scenarios

Scenario: 正文两变量替换
  测试:
    过滤: test_skill_body_renders_shadow_variables
    层级: 单元
  假设 一份 SKILL.md 正文含 `${SHADOW_SKILL_DIR}` 与 `${SHADOW_PROJECT_DIR}`
  当 skill 加载渲染
  Then 正文含 SKILL.md 所在目录与项目 cwd 的绝对路径

Scenario: allowed-tools 字段渲染
  测试:
    过滤: test_skill_allowed_tools_renders_variables
    层级: 单元
  假设 一份 SKILL.md 的 allowed-tools 值含 `${SHADOW_PROJECT_DIR}`
  当 skill 加载渲染
  Then allowed-tools 解析值含项目 cwd

Scenario: 未定义形参保留原文
  测试:
    过滤: test_skill_body_undefined_variable_kept_verbatim
    层级: 单元
  假设 一份 SKILL.md 正文含 `${UNDEFINED_VAR_X}`
  当 skill 加载渲染
  Then 正文中 `${UNDEFINED_VAR_X}` 逐字保留

Scenario: 变量缺失于无参通道不替换
  测试:
    过滤: test_skill_render_session_forms_ride_verbatim
    层级: 单元
  假设 渲染上下文未提供 skill 目录来源（非 SKILL.md 加载路径）
  当 正文含 `${SHADOW_SKILL_DIR}`
  Then 该形参保留原文

## Dependencies

- REQ-SHADOW-042

## Source Trace

- CC 锚点：plugins/3750.js:140,190 + 3751.js:232,317（skill 正文/allowed-tools 管道）
- 2026-10-13 用户定夺：SHADOW_ 前缀；正文含 agent 面

## Open Questions

None.
