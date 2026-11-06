---
kind: requirement
id: REQ-SHADOW-053
title: "远程面的插件命令通道"
liveness: auto
status: accepted
tags: [serve, webui, commands, lua]
---

## Problem

serve 装配时声明 `consumes_lua_commands: false`，插件用 `shadow.register_command` 注册的命令
（例如 planning 插件的 `/plan`、`/session-catchup`）在远程面没有任何消费方，启动只会打一条
「registered but not consumed」告警。根因是 `SlashDispatch::classify` 被定义成纯函数：插件命令的
答案就是它 Lua 体返回的文本，纯函数无法执行它。结果是 Web UI 里打 `/plan` 被当普通文本发给模型。

本需求按 capability 拆分：判定函数从纯函数改为可 await 的异步面落 shadow-server；真实的命令表
（markdown + Lua）装配与执行落 shadow-cli。

## Requirements

[REQ-SHADOW-053] 本需求为分组节点：规范性条款 SHOULD 分别经 REQ-SHADOW-053-SERVE、
REQ-SHADOW-053-CLI 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-053-SERVE
- REQ-SHADOW-053-CLI

## Dependencies

- REQ-SHADOW-043-LUA

## Source Trace

- bug.md（2026-11-06）：serve 启动告警「2 command(s) registered but not consumed」
- specs/generated/shadow-server.spec.md（Rule `serve-slash-channel`）
- specs/generated/shadow-cli.spec.md（Rule `cli-serve-command-channel`）

## Open Questions

None.
