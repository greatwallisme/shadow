---
kind: requirement
id: REQ-SHADOW-039-TUI
title: "report_findings 卡呈现面"
liveness: auto
status: accepted
tags: [functional, tui]
---

## Problem

REQ-SHADOW-039 按 capability 归属拆分的 TUI 呈现面（2026-10-11 用户批准）：`report_findings`
卡头行渲染 display name（Code review）与「level · 计数短语」标签（count_phrase 单源，
`1 finding` 单数、其余复数，CC renderToolUseMessage 同形）；折叠面渲染逐条
finding 单行（verdict 标记 + file:line 锚 + 紧凑标签），有界并在溢出时以省略行计量；
展开面渲染每条 finding 的 marker/锚/摘要行、Failure 场景行与 verdict/category 元行，
按 finding 数有界且不在 finding 组内切分；`--fix` 重报的 outcome 替换 verdict 标记。
载荷经 core 的 typed payload 解析（形状单源），解析失败退化为有界固定头行。父需求保留
条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-039-TUI] report_findings 卡头行 MUST 渲染 `Code review(level · 计数短语)`
形态（计数短语经 count_phrase 单源：`1 finding` 单数、`N findings` 复数）；折叠面 MUST 逐条渲染 verdict 标记（CONFIRMED→[C]、PLAUSIBLE→[P]、无→[·]）+
`file:line` 锚 + 紧凑标签（short_summary 优先、summary 兜底，过有界摘要），超过折叠上限
MUST 以省略行计量被隐藏条数（输出：省略行含计数）；展开面 MUST 为每条 finding 渲染
marker 行、`Failure:` 场景行与（有则）`(VERDICT · category: slug)` 元行，超过展开上限
MUST 以 finding 组为界截断并以省略行计量（输出：不在组内切分）；outcome 存在时 MUST
替换 verdict 标记为 `[fixed]`/`[skipped]`/`[no change needed]`；行族与高度估计 MUST 同源；
参数不可解析时头行 MUST 退化为有界固定文本且不渲染参数 JSON 墙；空报告折叠面 MUST 无
finding 行（结果行承载计数面）。

## Scenarios

Scenario: 头行与 display name
  测试:
    过滤: test_report_findings_head_summary_and_display_name
    层级: 单元
  假设 一次 level=high 两条 findings 的调用与一次参数畸形调用
  当 取头行摘要与 display name
  Then 头行摘要输出 `high · 2 findings` 且 display name 输出 `Code review`（输出：畸形参数的头行摘要为 `(findings report)` 单行）

Scenario: 折叠逐条行
  测试:
    过滤: test_report_findings_collapsed_face
    层级: 单元
  假设 一张折叠卡含 verdict 与无 verdict 两 findings
  当 取折叠行集
  Then 头行为标签形态且两行各含 `[C]`/`[·]` 标记、file:line 锚与紧凑标签

Scenario: 折叠上限省略
  测试:
    过滤: test_report_findings_collapsed_cap_elision
    层级: 单元
  假设 一张折叠卡含 10 条 findings
  当 取折叠行集
  Then 恰渲染折叠上限条且尾行以省略行计量其余 2 条（输出：省略行含计数）

Scenario: 展开组行与 outcome 替换
  测试:
    过滤: test_report_findings_expanded_face_and_outcome_markers
    层级: 单元
  假设 一张展开卡含 PLAUSIBLE+category 与 outcome=fixed 两 findings
  当 取展开行集
  Then 行集输出每条 finding 的 marker/锚/摘要行、`Failure:` 场景行与（有则）`(VERDICT · category: slug)` 元行（输出：outcome 条目的标记词为 outcome 词，替换 verdict 标记）

Scenario: 行族与估计器同源
  测试:
    过滤: test_report_findings_row_count_matches_family
    层级: 单元
  假设 折叠与展开两态各一张卡
  当 估计器取数与行族长度对账
  Then 两态均恰差一头行（输出：计数一致）

## Dependencies

- REQ-SHADOW-039

## Source Trace

- 父需求 REQ-SHADOW-039 分层拆分（2026-10-11，036/038 先例）
- crates/shadow-tui/src/render/mod.rs:49-55（折叠/展开上限）、:2266-2279（summary 臂）、
  :2594-2722（载荷/marker/锚/行族单源）、:2752-2754（折叠臂）、:2777-2784（展开臂）、
  :2855-2861（估计器臂）
- specs/capabilities/shadow-tui.spec.md: report-findings-card
