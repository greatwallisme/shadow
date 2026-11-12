---
kind: requirement
id: REQ-SHADOW-056-CORE
title: "自定义系统基线 prompt：组合器与占位符规范化"
liveness: auto
status: accepted
tags: [prompt, core]
---

## Problem

基线文本现在编译进二进制，且 `BaselineSource::Custom` 只接受 `'static`——运行时读盘或来自
命令行的文本无法进入组合器。同时占位符纪律是「不合规就报错」，这对操作者资产过于严苛：
一个手写的基线漏了 `{{TOOLS}}` 会让整个会话装配失败，而不是告警后继续。

## Requirements

[REQ-SHADOW-056-CORE] `BaselineSource` MUST 能借用一个运行时提供的文本
（任意生命周期），MUST NOT 要求 `'static`。

[REQ-SHADOW-056-CORE] MUST 提供一个规范化函数，把操作者基线修成组合器可接受的形状并返回
逐条告警：缺 `{{TOOLS}}` MUST 追加工具段；重复能力标记 MUST 只保留第一份；整行标记夹在
散文中 MUST 只剥标记本身；未知 `{{...}}` 形态 MUST 剥离。

[REQ-SHADOW-056-CORE] 规范化 MUST NOT 作用于内置基线资产（内置资产按严格口径由组合器拒绝）。

[REQ-SHADOW-056-CORE] MUST 提供模板资产与其编译副本的字节相等守卫，并钉定模板里三种标记
各恰好一次。

[REQ-SHADOW-056-CORE] task 子代理前缀 MUST 使用会话冻结的自定义基线，并用自己的收窄工具表
展开 `{{TOOLS}}`。

## Scenarios

Scenario: 缺 {{TOOLS}} 告警并补工具段
  Given 一份不含 {{TOOLS}} 的自定义基线
  When 规范化并组合
  Then 得到一条点名该标记的告警，且组合结果含完整工具清单

Scenario: 标记重复与散文标记被修复
  Given 含两份同一能力标记的基线，以及把整行标记写进散文的基线
  When 规范化
  Then 前者只保留第一份并告警，后者只剥标记并告警，两者的其余文字都保留

Scenario: 模板资产与编译副本一致
  Given 仓库模板资产与 crate 内编译副本
  When 逐字节比对
  Then 两者相等且模板含三种标记各一次

Scenario: 子代理继承会话基线
  Given 一个冻结了自定义基线的会话上下文
  When 组合 task 子代理前缀
  Then 前缀以该基线开头，工具清单按子代理的工具表展开

## Dependencies

- REQ-SHADOW-056
- REQ-SHADOW-036-CORE

## Source Trace

- specs/generated/shadow-core.spec.md：Rule `core-prompt-custom-baseline`

## Open Questions

None.
