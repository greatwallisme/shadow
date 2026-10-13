---
kind: requirement
id: REQ-SHADOW-042-COMMANDS
title: "command 正文模板变量渲染面"
liveness: auto
status: accepted
tags: [functional, commands]
---

## Problem

REQ-SHADOW-042 拆分的 commands 面：斜杠命令正文无变量锚点。父需求保留
条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-COMMANDS] command 正文（Markdown 体）MUST 经统一渲染管道替换
`${SHADOW_PROJECT_DIR}`、`${SHADOW_SESSION_ID}`（有值时）、`${SHADOW_EFFORT}`（有值时）；
`${SHADOW_SKILL_DIR}` 在 command 面无 skill 目录来源 MUST 保留原文（义务句形状与 CC
「有来源时」对齐，shadow 无插件目录来源，该形式恒原文）；正文中的未定义 `${...}` 形参
MUST 保留原文。2026-10-13 实现期修订：CC 的 args 数组逐元素条款退役——shadow command
无 args 声明数组形状（用户提交参数经 zip_prompt_arguments 按位注入，CC 该面无对应物），
args 渲染面如实删除。

## Scenarios

Scenario: 正文四变量替换
  测试:
    过滤: test_command_body_renders_identity_variables
    层级: 单元
  假设 一份 command 正文含全部四个 SHADOW_ 变量且会话有 id 与 effort
  当 command 加载渲染
  Then 正文含项目 cwd、会话 id、effort 档值（skill 目录形式保留原文）

Scenario: effort 无值留原文
  测试:
    过滤: test_command_body_missing_effort_keeps_form
    层级: 单元
  假设 会话 effort 未设置
  当 command 正文含 `${SHADOW_EFFORT}`

Scenario: effort 无值留原文
  测试:
    过滤: test_command_body_missing_effort_keeps_form
    层级: 单元
  假设 会话 effort 未设置
  当 command 正文含 `${SHADOW_EFFORT}`
  Then 该形参保留原文

Scenario: 正文未定义形参保留原文
  测试:
    过滤: test_command_body_undefined_form_kept_verbatim
    层级: 单元
  假设 command 正文含 `${NOT_A_SHADOW_VAR}`
  当 command 加载渲染
  Then 该形参逐字保留

## Dependencies

- REQ-SHADOW-042

## Source Trace

- CC 锚点：plugins/3750.js:139-145（args 逐元素）+ 3750.js:190-198（正文四变量）

## Open Questions

None.
