---
kind: requirement
id: REQ-SHADOW-018
title: "隐私与零遥测"
liveness: auto
status: proposed
tags: [non_functional, privacy]
---

## Problem

默认零遥测、无任何默认网络外发；崩溃报告 opt-in；凭据经 OS keyring 存储，不落明文配置与会话日志。

## Requirements

[REQ-SHADOW-018] shadow MUST 默认零遥测，无任何默认网络外发。

[REQ-SHADOW-018] 崩溃报告 MUST 仅在用户明确同意后发送。

[REQ-SHADOW-018] provider 凭据 MUST 经 OS keyring 存储，不落明文配置文件，不写入会话日志。

## Scenarios

Scenario: 默认无外发
  Given 一个新安装的环境
  When 启动并完成一次本地会话
  Then 无任何网络外发请求（输出外发记录为空）

Scenario: 崩溃报告 opt-in
  Given 崩溃报告开关未开启
  When 进程崩溃
  Then 不发送任何崩溃数据（输出空记录）

Scenario: 凭据不落明文
  Given 已配置 provider key
  When 检查配置文件与会话日志
  Then key 明文不存在于两者（文件检索无结果）

## Dependencies

None.

## Source Trace

- doc/prd.md#section-12.6: 遥测与隐私
- doc/prd.md#section-13.4: 隐私与合规

## Open Questions

None.
