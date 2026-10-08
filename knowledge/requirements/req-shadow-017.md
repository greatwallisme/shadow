---
kind: requirement
id: REQ-SHADOW-017
title: "SDK"
liveness: auto
status: accepted
tags: [functional, sdk]
---

## Problem

SDK 是三大支柱之一：双轨（进程内 Rust 库 + 进程外协议客户端）+ 协议规范 + conformance 套件；
官方仅维护 Rust。

分层说明：SDK 双轨面落 shadow-sdk，wire 单源面落 shadow-protocol。

## Requirements

[REQ-SHADOW-017] 本需求为分组节点：SDK 双轨与 wire 单源的规范性条款 SHOULD 分别经 REQ-SHADOW-017-SDK 与 REQ-SHADOW-017-PROTO 的验收场景裁定后视为此需求被满足。

## Child Requirements

- REQ-SHADOW-017-SDK
- REQ-SHADOW-017-PROTO

## Dependencies

- REQ-SHADOW-002
- REQ-SHADOW-016

## Source Trace

- doc/prd.md#section-11: SDK 设计
- doc/prd.md#section-10.1: 协议（SDK 与远程共享）

## Open Questions

None.
