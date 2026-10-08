---
kind: requirement
id: REQ-SHADOW-003
title: "单二进制多平台"
liveness: auto
status: accepted
tags: [non_functional, platform]
---

## Problem

shadow 以 Rust 实现单静态二进制，linux / macOS / windows 三平台同源分发，是「多平台」原则的硬约束。

## Requirements

[REQ-SHADOW-003] shadow MUST 以 Rust 实现单静态二进制。

[REQ-SHADOW-003] 二进制 MUST 在 linux / macOS / windows 三平台同源构建通过。

## Scenarios

Scenario: 三平台构建
  Given 三平台 CI 流水线
  When 对同一源码分别执行 cargo build --release
  Then 三平台均输出可执行二进制

Scenario: 单二进制形态
  Given 一个 release 二进制
  When 检查其动态依赖
  Then 不依赖外部 agent harness 运行时进程（文件清单中不存在）

## Dependencies

None.

## Source Trace

- doc/prd.md#section-1.2: 目标 3「单静态二进制、多平台」
- doc/prd.md#section-5.2: 技术栈（Rust）
- doc/prd.md#section-13.2: 多平台

## Open Questions

None.
