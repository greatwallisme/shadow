---
kind: requirement
id: REQ-SHADOW-036-CORE
title: "shell cwd 重置告知面 core 模型面与事件面"
liveness: auto
status: accepted
tags: [functional, tools, prompt, protocol]
---

## Problem

shell cwd 重置告知面（REQ-SHADOW-036）按 capability 归属拆分的 shadow-core 面：模型可见的结果尾消息、系统提示词预防句，以及供 TUI/WebUI 消费的结构化 `tool_result.notice` 事件字段（wire v29 纯增量）。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-036-CORE] bash 工具执行后，若 shell 最终目录不等于起跑目录，MUST 在工具结果尾部（数据边界信封之外）追加 `Shell cwd was reset to <会话目录>` 消息；最终目录等于起跑目录时 MUST NOT 追加。

[REQ-SHADOW-036-CORE] cwd 移动检测 MUST 以运行时实测为准（shell 内建捕获最终 `$PWD`），不得依赖命令文本解析；捕获不可得（命令中途 exit/exec、输出截断吃掉 sentinel）时 MUST 静默降级为无消息。

[REQ-SHADOW-036-CORE] 系统提示词 MUST 声明 bash 调用之间 cwd 不持久、模型应使用绝对路径。

[REQ-SHADOW-036-CORE] 同一次触发重置的调用 MUST 在对应 `tool_result` 事件携带结构化 `notice`（`kind: "cwd_reset"` + 重置目标目录）；无重置的调用与 hook 拒绝的结果 MUST NOT 携带该字段。wire v29 纯增量：serde default 缺省，旧版本会话文件反序列化不受影响。

## Scenarios

Scenario: cd 未驻留出消息
  Given 会话 cwd 为工作根
  When bash 执行 `cd <子目录> && pwd`
  Then 结果尾部出现 "Shell cwd was reset to <工作根>"

Scenario: 驻留原地零消息
  Given 会话 cwd 为工作根
  When bash 执行 `pwd`
  Then 结果不含重置消息

Scenario: 消息在信封外
  Given bash 执行了一条 cd 未驻留命令
  When 输出进入模型上下文
  Then 重置消息位于外部数据边界信封之后

Scenario: sentinel 缺失静默降级
  When bash 命令在 sentinel 之前终止（exit）
  Then 无消息且无残留 sentinel 字节

Scenario: 系统提示词预防句
  When compose_system_prompt 装配
  Then 提示词含 cwd 不持久与绝对路径指引句

Scenario: 事件携带结构化 notice
  Given bash 执行 cd 未驻留命令
  When 回合发射 tool_result 事件
  Then 事件含 notice 字段 kind=cwd_reset 且 dir 为会话目录

Scenario: 无重置事件无 notice
  Given bash 执行驻留原地命令
  When 回合发射 tool_result 事件
  Then 事件不含 notice 字段

Scenario: hook 拒绝结果无 notice
  Given 一条被 hook 拒绝的工具调用
  When 拒绝的 tool_result 事件发射
  Then 事件不含 notice 字段

## Dependencies

- REQ-SHADOW-036

## Source Trace

- 父需求 REQ-SHADOW-036 分层拆分（2026-10-10，plan gate multiple-specs 治理，033 先例）
- specs/capabilities/shadow-core.spec.md: bash-cwd-reset-notice / bash-cwd-reset-notice-event / prompt-cwd-reset-note

## Open Questions

None.
