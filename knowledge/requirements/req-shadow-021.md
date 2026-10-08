---
kind: requirement
id: REQ-SHADOW-021
title: "Provider 生态与认证"
liveness: auto
status: accepted
tags: [functional, provider]
---

## Problem

v1 以 API-key provider 为基线；OAuth 订阅、自定义 provider 扩展（Lua）、网络代理进 roadmap；
provider 解析顺序需实现。
〔2026-09-25 修订：原「凭据入 keyring」与「模型目录离线缓存需实现」随评审 PR-1/PR-3 移除——
keyring 槽位生产零安装点经用户定夺退役，deepseek::model_catalog 死面（155 行零生产入口）按
025 纪律退役；OS keyring 保留为未来 OAuth 订阅类凭据的 roadmap 落点。〕

## Requirements

[REQ-SHADOW-021] shadow MUST 支持 API-key provider（v1 基线）：DeepSeek 与 OpenAI 兼容。

[REQ-SHADOW-021] provider 解析顺序 MUST 为：显式指定 > 环境变量 > 全局配置 > 项目配置 > 默认。

[REQ-SHADOW-021] OAuth 订阅 / 自定义 provider（Lua）/ 网络代理 MUST NOT 在 v1 实现（进 roadmap）。

## Scenarios

Scenario: API-key 可用
  Given 环境变量含 DeepSeek key
  When 发起请求
  Then 解析到 DeepSeek provider 且认证成功（返回 200）

Scenario: 解析顺序
  Given 项目配置与全局配置均定义 provider
  When 解析
  Then 解析输出显式指定优先于全局优先于项目

Scenario: 凭据缺失认证失败
  Given 无有效凭据
  When 发起请求
  Then 返回认证错误且不重试

## Dependencies

- REQ-SHADOW-007

## Source Trace

- doc/prd.md#section-7.9: Provider 生态与认证
- doc/prd.md#section-4.1: pi providers.md / custom-provider.md
- doc/prd.md#section-12.6: 提供商密钥不落明文（keyring 已随 2026-09-25 评审 PR-1 退役）

## Open Questions

None.
