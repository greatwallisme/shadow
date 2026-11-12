---
kind: requirement
id: REQ-SHADOW-056
title: "自定义系统基线 prompt 与模板"
liveness: auto
status: accepted
tags: [prompt, cli, config, sdk]
---

## Problem

系统基线 prompt（模型提示的前缀身份段与行为约束段）目前只有两份编译进二进制的资产：
`baseline.md`（Full 档）与 `baseline-minimal.md`（Minimal 档）。操作者无法在不重新编译的前提下
替换它，因此三类真实诉求无法满足：

1. **组织/个人的身份与纪律**：团队希望 agent 读同一份内部工程规范（提交风格、禁止事项、
   术语表），而不是每个会话手工重复粘贴。
2. **本地评测与对照**：同一模型在不同基线下的行为差异要用同一份 harness 测出来，基线必须
   可在启动时切换而不是改源码。
3. **仓库自带基线**：一个仓库可以随 `shadow.toml` 提交自己的基线文件，团队成员开箱即用。

基线里存在占位符（`{{TOOLS}}` 与两条能力句标记），操作者不可能每次都写对。缺占位符不是
一段「可疑文本」，而是一个会静默产生能力残缺会话的装配错误：没有 `{{TOOLS}}` 的基线会让
模型看不到工具清单。因此启动时必须检测并告警，但不能拒绝运行——基线是操作者资产，放弃运行
比降级运行对他更糟。

本需求按 capability 拆成四份子需求：组合器与规范化落 shadow-core；启动旗标与四模式穿线落
shadow-cli；`[prompt]` 配置段与信任门落 shadow-config；嵌入面落 shadow-sdk。

## Requirements

[REQ-SHADOW-056] 本需求为分组节点：规范性条款 MUST 分别经 REQ-SHADOW-056-CORE、
REQ-SHADOW-056-CLI、REQ-SHADOW-056-CONFIG、REQ-SHADOW-056-SDK 的验收场景裁定后视为此需求
被满足。

## Child Requirements

- REQ-SHADOW-056-CORE
- REQ-SHADOW-056-CLI
- REQ-SHADOW-056-CONFIG
- REQ-SHADOW-056-SDK

## Dependencies

- REQ-SHADOW-036

## Source Trace

- specs/generated/shadow-core.spec.md：Rule `core-prompt-custom-baseline`
- specs/generated/shadow-cli.spec.md：Rule `cli-prompt-custom-baseline`
- specs/generated/shadow-config.spec.md：Rule `config-prompt-section`
- specs/generated/shadow-sdk.spec.md：Rule `sdk-custom-baseline`

## Open Questions

None.
