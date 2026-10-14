---
kind: requirement
id: REQ-SHADOW-043
title: "自定义命令生产加载与 Lua 扩展命令/hook 消费面"
liveness: auto
status: accepted
tags: [functional, commands, lua, hooks]
---

## Problem

斜杠命令系统的自定义面（markdown / Lua）在生产零加载：`Command::Markdown` 与
`Command::Lua` 仅有测试构造点，Lua 脚本注册的命令与 hook 被「registered but
ignored」诊断显式丢弃（第三方复审 CM-1 / CM-2 / LU-1，批 6-#2）。PRD §10.3 写明
v1 承诺「Slash commands：内建 + 用户自定义（markdown 或 Lua 实现）」与「Lua 扩展：
工具 + 命令 + hooks」。2026-10-14 用户四定夺收齐：范围=全落（markdown loader +
Lua 命令消费 + Lua hooks 桥接）；命令语义=扩展驱动回合（与 skill 行扩展 / MCP
prompt 同形，合约 142/226/229 先例）；参数=`${SHADOW_ARGUMENTS}` 注入；
热加载=/reload 重扫命令。跨 crate 特性按 capability 归属拆分七个子单。

## Requirements

[REQ-SHADOW-043] 本需求为分组节点：变量渲染面 MUST 经 REQ-SHADOW-043-PROTOCOL 的
验收场景裁定；loader 单源与扩展结果形状 MUST 经 REQ-SHADOW-043-COMMANDS 的验收
场景裁定；Lua 载荷与适配器面 MUST 经 REQ-SHADOW-043-LUA 的验收场景裁定；hook 第
五变体与执行臂 MUST 经 REQ-SHADOW-043-HOOKS 的验收场景裁定；装配、宿主臂与
reload 换表面 MUST 经 REQ-SHADOW-043-CLI 的验收场景裁定；reload 报告分类面 MUST
经 REQ-SHADOW-043-CONFIG 的验收场景裁定；审计投影族面 MUST 经 REQ-SHADOW-043-AUDIT
的验收场景裁定。

## Child Requirements

- REQ-SHADOW-043-PROTOCOL
- REQ-SHADOW-043-COMMANDS
- REQ-SHADOW-043-LUA
- REQ-SHADOW-043-HOOKS
- REQ-SHADOW-043-CLI
- REQ-SHADOW-043-CONFIG
- REQ-SHADOW-043-AUDIT

## Dependencies

None.

## Source Trace

- 批 6-#2（2026-10-14 立项）：CM-1 / CM-2 / LU-1 收编（2026-10-06 批 4a 定夺 #22
  顺延）；PRD §10.3 v1 承诺项
- 2026-10-14 用户四定夺（AskUserQuestion 实录）：全落 / 扩展驱动回合 /
  ${SHADOW_ARGUMENTS} / reload 重扫
- 侦察锚点：commands.rs（dispatcher 内建表 + run_builtin 兜底面）、tool.rs
  report_stored_registrations（registered but ignored 诊断）、reload/report.rs:125
  （ReloadKind::Command 预留位）、interactive.rs SubmitRoute::Command（skill/MCP
  prompt 扩展语义先例）
- 设计定形：.planning/2026-10-04-third-party-review-fixes/task_plan.md Phase 20

## Open Questions

None.
