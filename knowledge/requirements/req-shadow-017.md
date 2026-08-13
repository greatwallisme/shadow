---
kind: requirement
id: REQ-SHADOW-017
title: "SDK"
liveness: auto
status: proposed
tags: [functional, sdk]
---

## Problem

SDK 是三大支柱之一：双轨（进程内 Rust 库 + 进程外协议客户端）+ 协议规范 + conformance 套件；
官方仅维护 Rust。

## Requirements

[REQ-SHADOW-017] shadow MUST 提供双轨 SDK：进程内 Rust 库（shadow-core API）+ 进程外协议客户端（shadow rpc / WS）。

[REQ-SHADOW-017] shadow MUST 交付协议规范文档、Rust 官方客户端与语言无关 conformance 测试套件。

## Scenarios

Scenario: Rust 客户端驱动会话
  Given 一个 Rust 应用嵌入 shadow-core
  When 调用 AgentHarness 发起请求
  Then 返回类型化事件流（turn_started / tool_call / text_delta）

Scenario: conformance 套件跑通
  Given 一个对照协议实现的非 Rust 客户端
  When 运行 conformance 套件
  Then 全部协议用例返回通过

Scenario: 进程外通道
  Given 一个 shadow rpc 子进程
  When 以 JSON-RPC 2.0 over stdio 发送请求
  Then 收到一致的事件流响应

## Dependencies

- REQ-SHADOW-002
- REQ-SHADOW-016

## Source Trace

- doc/prd.md#section-11: SDK 设计
- doc/prd.md#section-10.1: 协议（SDK 与远程共享）

## Open Questions

None.
