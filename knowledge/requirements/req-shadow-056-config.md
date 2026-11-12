---
kind: requirement
id: REQ-SHADOW-056-CONFIG
title: "自定义系统基线 prompt：`[prompt]` 配置段"
liveness: auto
status: accepted
tags: [prompt, config]
---

## Problem

操作者的诉求是「模板位置可以在 `shadow.toml` 里设置」。但项目 `shadow.toml` 随 git 提交，
而基线改写 agent 的身份与行为约束——这与 `project.instructions` 是同一类信任面。
若归为安全键，项目层会被无条件剥离（本项目实测：`merge_layer` 对项目层一律剥），
「在配置里设置」这个诉求当场落空。

## Requirements

[REQ-SHADOW-056-CONFIG] MUST 提供 `[prompt]` 段，两个键：`baseline`（内联）与
`baseline_file`（路径）。两者 MUST 互斥（同给是分类错误），且 MUST 校验为字符串。

[REQ-SHADOW-056-CONFIG] 该段 MUST 受项目信任门约束：未受信项目的段 MUST 被移除且访问器
返回 None；受信后生效。

[REQ-SHADOW-056-CONFIG] `baseline_file` 的相对路径 MUST 相对 `shadow.toml` 所在目录解析；
绝对路径与跳出项目目录的路径 MUST 被拒绝。

## Scenarios

Scenario: 两个键互斥与类型校验
  Given `[prompt]` 分别缺席、只写 baseline、只写 baseline_file、两个都写、某个键写成整数
  When 加载配置
  Then 缺席时两个访问器都为 None；单键原样返回；同给两键是分类错误；非字符串是分类错误

Scenario: 未受信项目剥离 [prompt]
  Given 项目 shadow.toml 写了 [prompt] baseline_file，分别在未受信与受信下加载
  When 加载
  Then 未受信时访问器返回 None，受信后返回操作者的值

Scenario: 路径锚与越界拒绝
  Given 声明相对路径 `prompts/base.md`、绝对路径、以及 `../outside.md`
  When 解析
  Then 相对路径解析到配置目录下，绝对路径与跳出项目都被拒绝并点名

## Dependencies

- REQ-SHADOW-056

## Source Trace

- specs/generated/shadow-config.spec.md：Rule `config-prompt-section`

## Open Questions

None.
