---
kind: requirement
id: REQ-SHADOW-048-ERRORS
title: "退避重试与失败提示"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

静默退出与立即无限重试是两个坏极端；运营者需要知道「该去加公钥」。

## Requirements

[REQ-SHADOW-048-ERRORS] relay 地址不可达时 shadow client MUST 指数退避重试，不静默退出。注册被拒绝后 MUST 指数退避重试，同时终端输出提示信息告知运营者需要将公钥加入许可名单。 ## 安全约束 - relay 被入侵后不能读取流量内容（端到端加密） - relay 被入侵后不能伪造 shadow client 注册（许可名单） - relay 被入侵后拿到的注册表只含 ID 和公钥，不含敏感信息 - 暴力猜测 ID 不可行（128-bit 随机） - shadow client 密钥泄露后可单独吊销（从 relay.allow 删除对应公钥） - relay 不产生连接级别的日志（IP、ID、时间戳） - 注册消息被篡改时签名验证 MUST 失败 - 隧道数据被篡改时 Noise 解密 MUST 失败并终止连接

## Scenarios

Scenario: 退避与提示
  Given a prerequisite holds
  When relay 不可达或注册被拒
  Then 指数退避重试，终端输出提示运营者把公钥加入许可名单

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-client-loop`

## Open Questions

None.
