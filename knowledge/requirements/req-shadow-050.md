---
kind: requirement
id: REQ-SHADOW-050
title: "模型服务客户端身份与会话标识（分组节点）"
liveness: auto
status: accepted
tags: [provider, config]
---

## Problem

OpenCode Go 要求调用方在 HTTP 头上介绍自己，并为每个对话发送稳定会话 ID（官方文档
`Where can I use it?` 与 `Sessions` 两节）。shadow 当前不发送 User-Agent，也不携带任何
会话头，在依赖该识别的模型服务上表现为匿名客户端：无法获得按会话的路由与 prompt cache
复用，并可能落入匿名限流。身份信息必须由 operator 在 `shadow.toml` 中配置，不能硬编码。

## Requirements

[REQ-SHADOW-050] 本需求为分组节点：身份配置键的解析与校验面 MUST 经
REQ-SHADOW-050-CONFIG 的验收场景裁定；三家适配器的头部发送面 MUST 经
REQ-SHADOW-050-PROVIDER 的验收场景裁定；会话 id 进入请求的构造面 MUST 经
REQ-SHADOW-050-CORE 的验收场景裁定；装配面把配置接到三家适配器上 MUST 经
REQ-SHADOW-050-CLI 的验收场景裁定。头部发送实现 MUST 为单源（适配器共享同一注入点），
MUST NOT 各写一份。

## Child Requirements

- REQ-SHADOW-050-CONFIG
- REQ-SHADOW-050-PROVIDER
- REQ-SHADOW-050-CORE
- REQ-SHADOW-050-CLI

## Dependencies

None.

## Source Trace

- https://opencode.ai/v2/docs/console/go#where-can-i-use-it
- https://opencode.ai/v2/docs/console/harnesses#sessions
- 2026-11-05 operator 四项裁决：顶层 `[provider]` 段 / 会话 id 取 shadow 会话 id /
  内部一次性请求同带 / 仅显式配置时发送 UA

## Open Questions

None.
