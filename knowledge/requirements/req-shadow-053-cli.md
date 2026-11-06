---
kind: requirement
id: REQ-SHADOW-053-CLI
title: "远程面插件命令通道：真实命令表装配"
liveness: auto
status: accepted
tags: [serve, cli, commands, lua]
---

## Problem

REQ-SHADOW-053 的 CLI 面：serve 必须像 TUI 一样把 markdown 与 Lua 命令注册进一张真实命令表，
菜单与执行都从这张表来。父需求保留条款与溯源，本需求承载 CLI 面验收场景。

## Requirements

[REQ-SHADOW-053-CLI] serve 装配 MUST 通过 TUI 同一个接线函数（`wire_custom_commands_into_dispatcher`）
把自定义 markdown 命令与插件 Lua 命令注册进命令表；启动 MUST NOT 再对这些命令报
「registered but not consumed」。

[REQ-SHADOW-053-CLI] 命令目录（`session_state.slash`）MUST 包含这些命令，且每个条目 MUST 有执行路径；
插件命令的执行结果 MUST 按既有语义成为展开文本（提交给模型），失败 MUST 以该命令自己的错误文本拒绝。

## Scenarios

Scenario: 插件命令在远程面执行
  Given 一个 `.shadow/lua/<module>/init.lua` 注册了 `/plan` 的项目
  When 远程面判定 `/plan <args>`
  Then 判定结果为该 Lua 体返回的文本；菜单里出现 `plan`；`/compact` 与未知命令的语义不变

## Dependencies

- REQ-SHADOW-053

## Source Trace

- specs/generated/shadow-cli.spec.md：Rule `cli-serve-command-channel`
- crates/shadow-cli/src/serve.rs（`serve_command_face` / `ServeSlashDispatch`）

## Open Questions

None.
