---
kind: requirement
id: REQ-SHADOW-018
title: "隐私与零遥测"
liveness: auto
status: proposed
tags: [non_functional, privacy]
---

## Problem

默认零遥测、无任何默认网络外发；崩溃报告 opt-in；provider 凭据不落明文配置与会话日志，
凭据来源为环境变量 / auth 文件两源。
〔2026-09-25 修订：原「凭据经 OS keyring 存储」随评审 PR-1 移除——keyring 槽位生产零安装点，
用户定夺退役；OS keyring 保留为未来 OAuth 订阅类凭据的 roadmap 落点（PRD §7.9），
不再是 v1 API-key 凭据的义务。〕

## Requirements

[REQ-SHADOW-018] shadow MUST 默认零遥测，无任何默认网络外发。

[REQ-SHADOW-018] 崩溃报告 MUST 仅在用户明确同意后发送。

[REQ-SHADOW-018] provider 凭据 MUST 不落明文配置文件，不写入会话日志，凭据来源为环境变量与 auth 文件两源（原「经 OS keyring 存储」半句随 2026-09-25 评审 PR-1 退役移除）。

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

Scenario: 凭据缺失显式报错
  Given 环境变量与 auth 文件均未配置凭据
  When 发起请求
  Then 返回显式凭据错误且无任何网络外发

## Dependencies

None.

## Source Trace

- doc/prd.md#section-12.6: 遥测与隐私
- doc/prd.md#section-13.4: 隐私与合规

## Open Questions

None.
