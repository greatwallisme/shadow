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
〔2026-09-30 修订（随 226）：能力面扩展至 CC 对齐三件——resources / prompts / roots；
sampling 与 elicitation 明确排除，另立后续合约。〕

## Requirements

[REQ-SHADOW-013] shadow MUST 提供 MCP 客户端，支持 stdio + streamable HTTP + SSE 三种传输。

[REQ-SHADOW-013] MCP 工具 MUST 与内建工具同 schema、同审批管线。

[REQ-SHADOW-013] MCP 客户端 MUST 应答 server 的 `roots/list` 反向请求，并以进程工作目录的 `file://` URI 应答。〔2026-09-30 新增（随 226）〕

[REQ-SHADOW-013] MCP 客户端 MUST 以 JSON-RPC -32601 应答未知反向方法。〔2026-09-30 新增（随 226）〕

[REQ-SHADOW-013] MCP 客户端 MUST 经 `resources/list` + `resources/read` 暴露模型面双工具 `ListMcpResourcesTool` / `ReadMcpResourceTool`。〔2026-09-30 新增（随 226）〕

[REQ-SHADOW-013] server 未广告对应能力时 MCP 客户端 MUST 拒绝资源调用。〔2026-09-30 新增（随 226）〕

[REQ-SHADOW-013] MCP 客户端 MUST 经 `prompts/list` + `prompts/get` 注册 `mcp__<server>__<prompt>` 斜杠命令。〔2026-09-30 新增（随 226）〕

[REQ-SHADOW-013] resources 与 prompts 内容 MUST 经注入防御清洗后方可进入模型上下文。〔2026-09-30 新增（随 226）〕

## Scenarios

Scenario: 三种传输均可连接
  Given 三种传输的 MCP server 各一个
  When 客户端分别连接并调用一个工具
  Then 三种传输均返回工具结果

Scenario: MCP 工具走审批管线
  Given 一个声明破坏性的 MCP 工具
  When agent 调用该工具
  Then 工具结果经权限审批管线且未批准则返回阻断错误

Scenario: 反向请求获应答〔2026-09-30 新增（随 226）〕
  Given 一个会在握手期发送 roots/list 的 MCP server
  When 客户端经任一传输连接
  Then server 收到 roots 应答且客户端自己的请求响应不受扰动

Scenario: 资源双工具暴露〔2026-09-30 新增（随 226）〕
  Given 一个广告 resources 能力的 MCP server
  When agent 调用 ListMcpResourcesTool 与 ReadMcpResourceTool
  Then 资源条目与内容返回且经注入清洗

Scenario: prompt 斜杠命令〔2026-09-30 新增（随 226）〕
  Given 一个广告 prompts 能力的 MCP server
  When 用户调用 mcp__<server>__<prompt> 命令
  Then 清洗后的 prompts/get 消息文本出现在该回合会话 JSONL 的用户输入中

## Dependencies

None.

## Source Trace

- doc/prd.md#section-6.2: MCP 客户端
- doc/prd.md#section-6.7.1: MCP 工具（内建同 schema）
- doc/prd.md#section-12.7: MCP 信任分级
- /root/project/reference/claude-code packages/tool-registry/src/tools/ListMcpResourcesTool|ReadMcpResourceTool、packages/mcp-runtime/src/roots.ts: CC 对齐取证〔2026-09-30 新增（随 226）〕

## Open Questions

None.
