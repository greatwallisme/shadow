---
kind: requirement
id: REQ-SHADOW-049-AUTH
title: "token 熵源与不落日志"
liveness: auto
status: accepted
tags: [ide, integration]
---

## Problem

可预测的 token 等于没有认证；日志里的 token 等于把它交给了任何能读日志的人。

## Requirements

[REQ-SHADOW-049-AUTH] authToken MUST 来自 OS CSPRNG，禁止用伪随机数生成。锁文件 MUST NOT 被其他用户可读（0600/0700）。shadow CLI MUST NOT 在日志或诊断输出中打印 authToken 值。

## Scenarios

Scenario: token 不可预测且不外泄
  Given a prerequisite holds
  When 检查 token 生成与输出面
  Then 来自 OS CSPRNG；锁文件 0600/0700；日志与诊断中不出现 token 值

## Dependencies

- REQ-SHADOW-049

## Source Trace

- REQ-SHADOW-049 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-ide.spec.md：Rule `ide-auth`

## Open Questions

None.
