---
kind: requirement
id: REQ-SHADOW-013
title: "MCP 客户端"
liveness: auto
status: proposed
tags: [functional, mcp]
---

## Problem

MCP 是工具标准化接入通道。客户端必须支持 stdio + streamable HTTP + SSE 三种传输。

## Requirements

[REQ-SHADOW-013] shadow MUST 提供 MCP 客户端，支持 stdio + streamable HTTP + SSE 三种传输。

[REQ-SHADOW-013] MCP 工具 MUST 与内建工具同 schema、同审批管线。

## Scenarios

Scenario: 三种传输均可连接
  Given 三种传输的 MCP server 各一个
  When 客户端分别连接并调用一个工具
  Then 三种传输均返回工具结果

Scenario: MCP 工具走审批管线
  Given 一个声明破坏性的 MCP 工具
  When agent 调用该工具
  Then 工具结果经权限审批管线且未批准则返回阻断错误

## Dependencies

None.

## Source Trace

- doc/prd.md#section-6.2: MCP 客户端
- doc/prd.md#section-6.7.1: MCP 工具（内建同 schema）
- doc/prd.md#section-12.7: MCP 信任分级

## Open Questions

None.
