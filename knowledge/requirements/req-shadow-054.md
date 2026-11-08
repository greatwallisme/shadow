---
kind: requirement
id: REQ-SHADOW-054
title: "`@` 文件提及在提交时展开为上下文附件"
liveness: auto
status: accepted
tags: [tui, cli, core, completion, context]
---

## Problem

补全菜单今天把 `@` 当纯打字辅助：按 Tab 之后把 `@` 连同片段一起换成路径文本，提交时
没有任何消费者（全仓唯一的 `strip_prefix('@')` 就是补全匹配器自己）。操作者以为自己在
「把文件带进对话」，模型实际只收到一个字面路径，还得自己再 `read` 一次。

pi / claude-code 的语义是相反的：`@` 提及在提交时把文件内容并入这条用户消息。本需求把
shadow 对齐到该语义，并且**只在提交点并入**——输入框里永远只有路径，正文不进编辑器
（这条与技能展开的定案同构：KB 级正文绝不进输入行）。

本需求按 capability 拆成三份子需求：提及的词法落 shadow-tui（纯匹配），读面与提交入口落
shadow-core，装配（渲染块、预算、告警、两模式接线）落 shadow-cli。

## Requirements

[REQ-SHADOW-054] 本需求为分组节点：规范性条款 SHOULD 分别经 REQ-SHADOW-054-TUI、
REQ-SHADOW-054-CORE、REQ-SHADOW-054-CLI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-054-TUI
- REQ-SHADOW-054-CORE
- REQ-SHADOW-054-CLI

## Dependencies

None.

## Source Trace

- specs/generated/shadow-tui.spec.md：Rule `mention-token-grammar`
- specs/generated/shadow-core.spec.md：Rule `mention-content`、`prompt-submission-entry`
- specs/generated/shadow-cli.spec.md：Rule `cli-mention-expansion`、Rule `cli-completion`（应用文本修订）

## Open Questions

None.
