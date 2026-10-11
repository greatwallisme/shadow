---
kind: requirement
id: REQ-SHADOW-039
title: "code-review 评审工作流与 findings 上报面"
liveness: auto
status: accepted
tags: [functional, tools, tui]
---

## Problem

code-review 技能的评审质量机器需要对齐 Claude Code 的现代形态：多代理 finder/verifier
流水线产出 CONFIRMED/PLAUSIBLE 三态裁决的 findings，经一个内建结构化上报工具交宿主 UI
渲染（typed 列表），而非旧式单代理 0-100 置信度文本。上报载荷是 core 与 TUI 的跨 crate
契约面，按 capability 归属拆分：工具与载荷校验面落 shadow-core，findings 卡呈现面落
shadow-tui。技能文本（`.shadow/skills/code-review/SKILL.md`）是流程的提示词面：五档
effort（low/medium/high/xhigh/max）、verify 阶梯、recall 偏置判据、sweep 缺口轮、
`--fix` 修后 outcome 重报闭环、finder 预算提示；报告数量无默认上限，仅由调用旗标
`--max-findings` 决定（2026-10-11 用户定夺）。

## Requirements

[REQ-SHADOW-039] 本需求为分组节点：上报工具与载荷校验面 MUST 经 REQ-SHADOW-039-CORE 的
验收场景裁定；findings 卡呈现面 MUST 经 REQ-SHADOW-039-TUI 的验收场景裁定。

## Child Requirements

- REQ-SHADOW-039-CORE
- REQ-SHADOW-039-TUI

## Dependencies

None.

## Source Trace

- Claude Code 2.1.212 /code-review 机制取证：ReportFindings 工具（agents/3494.js +
  provider/3493.js）、prompt 碎片单源（tools/3603.js）、effort 分档与路由
  （process/5924.js）；影子侧取证档 .planning/2026-10-11-code-review-skill-cc-parity-research/findings.md
- 用户定夺三问（2026-10-11）：路线 A（inline 多代理+上报工具）；纳入 effort 五档全量 +
  --fix 闭环 + budget hint；--comment 不纳入；上限仅旗标、无默认帽；呈现面=折叠卡+摘要列表；
  工具名 report_findings；角度=CC A-E 全量 + shadow history/repair-surface 两增补

## Open Questions

None.
