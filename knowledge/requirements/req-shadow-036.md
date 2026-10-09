---
kind: requirement
id: REQ-SHADOW-036
title: "shell cwd 重置告知面"
liveness: auto
status: accepted
tags: [functional, tools, prompt]
---

## Problem

bash 工具每次调用都是全新 `sh -c` 子进程：命令内的 `cd` 随子进程消亡，下一次调用总从会话目录起跑（结构性 reset）。但模型不可见这一事实——cd 后它误以为下一调用仍驻留该目录，相对路径操作会落错位置。参考实现（claude-code BashTool）以「Shell cwd was reset to ...」结果尾消息 + 系统提示词预防句双面消除该心智模型失效。

分层说明：模型告知面、系统提示词预防句与结构化 `tool_result.notice` 事件面落 shadow-core；TUI 结果卡呈现面落 shadow-tui；WebUI 时间线消费面落 shadow-webui。

## Requirements

[REQ-SHADOW-036] 本需求为分组节点：core 模型面与事件面、TUI 呈现面、WebUI 消费面的规范性条款 SHOULD 分别经 REQ-SHADOW-036-CORE、REQ-SHADOW-036-TUI 与 REQ-SHADOW-036-WEBUI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-036-CORE
- REQ-SHADOW-036-TUI
- REQ-SHADOW-036-WEBUI

## Dependencies

- REQ-SHADOW-006 (工具系统)
- REQ-SHADOW-002-CORE (主循环/系统提示词)

## Source Trace

- /root/project/reference/claude-code/packages/tool-registry/src/tools/BashTool/utils.ts:171-196（resetCwdIfOutsideProject + stdErrAppendShellResetMessage）
- /root/project/reference/claude-code/packages/agent/prompts.ts:844（cwd reset 预防句）
- specs/capabilities/shadow-core.spec.md: bash-cwd-reset-notice / bash-cwd-reset-notice-event / prompt-cwd-reset-note
- specs/capabilities/shadow-tui.spec.md: bash-cwd-reset-notice-row
- specs/capabilities/shadow-webui.spec.md: tool-result-notice-row
- 2026-10-10 立项（用户实测 CC 行为对齐需求；触发条件=最终目录≠起跑目录，按优定案）；2026-10-10 用户定夺扩面=事件面结构化字段（wire v29）+TUI/WebUI 双消费，按 033 先例改组父分组+子单挂

## Open Questions

None.
