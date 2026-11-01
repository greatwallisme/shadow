---
kind: requirement
id: REQ-SHADOW-048-KEY
title: "项目级 ed25519 密钥持久化"
liveness: auto
status: accepted
tags: [network, security]
---

## Problem

密钥是项目级身份；放在全局会让所有项目共享一个 ID，删除项目也无法吊销。

## Requirements

[REQ-SHADOW-048-KEY] shadow client MUST 首次启动时生成 ed25519 密钥对并持久化到项目级路径 `<项目目录>/.shadow/daemon/key.pem`（0600 权限），终端输出公钥和指纹供运营者加入许可名单。key.pem 已存在时 MUST 复用，不重新生成。密钥是项目级资源——每个项目一个独立的密钥和 ID，删除项目目录即删除密钥。

## Scenarios

Scenario: 首次运行生成密钥对且权限 0600
  Given a prerequisite holds
  When 项目目录下首次启动
  Then 生成 ed25519 密钥并落到 `<项目目录>/.shadow/daemon/key.pem`（0600），输出公钥与指纹；再次启动复用同一密钥

## Dependencies

- REQ-SHADOW-048

## Source Trace

- REQ-SHADOW-048 分层拆分（2026-11-01：父需求列了 child 但子文档缺失，graph gate 报 dangling-child）
- specs/generated/shadow-daemon.spec.md：Rule `daemon-identity`

## Open Questions

None.
