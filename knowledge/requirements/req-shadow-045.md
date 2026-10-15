---
kind: requirement
id: REQ-SHADOW-045
title: "OpenAI 兼容端点参数自适应容错（零配置）"
liveness: auto
status: proposed
tags: [functional, provider, protocol, tui]
---

## Problem

用户 2026-10-15 报告（生产实锤，会话 01a139eb 第 777 行）：openai 适配器对每个
`/chat/completions` 请求无条件注入 `prompt_cache_key` 与 `prompt_cache_retention: "24h"`
（09-25 评审 PR-7 定案「无能力门控」）。DeepSeek 官方端点容忍未知参数故一直无恙；
glm-5.3-flash 指向的 BytePlus（火山国际）端点严格校验，仅 retention 即遭 400，
且参数每请求必带 → 换该类模型后 shadow 表现为完全不可用。修复方向经用户定夺：
不做任何配置开关（不允许给用户增加配置负担），实现运行时容错——端点拒绝哪个参数
就剥离哪个、按（端点，模型）粘住、变形重试，宽容端点零影响。

## Requirements

[REQ-SHADOW-045] openai 适配器 MUST 在 400 错误体点名 shadow 注入的可选参数时
记录（端点，模型）能力并上抛类型化信号；core 派发层 MUST 立即以同请求重发一次
（不耗重试预算、不退避、不触发熔断）；后续请求 MUST 不再携带被拒参数（请求字节
稳定，缓存前缀纪律不破）；能力键 MUST 为（端点，模型）二元组（不跨模型连坐）；
发现事件 MUST 以 `provider_adapted` wire 词汇（v31）浮出一次且 TUI 呈现一行提示。
本需求为分组节点：适配器识别/粘住/收敛面 MUST 经 REQ-SHADOW-045-PROVIDER 的验收
场景裁定；wire 面（`provider_adapted` 词汇、v31 迁移步、TUI 渲染臂、audit 投影
臂）由本批落地，验收锚定在 protocol 词表钉、contract 迁移链连续性守卫、audit/rollout
族覆盖行为见证守卫与 TUI 渲染测试 `test_provider_adapted_notice_names_param_and_model`。

## Child Requirements

- REQ-SHADOW-045-PROVIDER

## Dependencies

None.

## Source Trace

- 用户报告 2026-10-15：会话 01a139eb 第 777 行
  `prompt_cache_retention is unsupported on BytePlus Responses`；用户定夺「实现
  容错机制、不允许增加配置负担、知情面走正式事件（wire v31）」
- 根因分析档 .planning/2026-10-15-resume-model-switch-compaction-errors/findings.md
  （Bug A/B 章节：适配器 openai/mod.rs:320 无条件注入为病灶）

## Open Questions

None.
