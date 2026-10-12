---
kind: requirement
id: REQ-SHADOW-040-MCP
title: "mcp env 与 http header 的 vault 引用面"
liveness: auto
status: accepted
tags: [functional, security, mcp]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的 mcp 面：`[mcp.servers.<name>]` 的 env 注入值
（stdio 子进程）与 http/sse 传输的 per-server header 值支持 `vault://` 显式引用，
wiring 装配 `McpServerConfig` 时解析出值——mcp 服务器的 API token 等不落配置明文。
http/sse 传输当前无 per-server headers 字段，本面随引用支持一并补齐该配置面。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-MCP] mcp 服务器 env 值与 http/sse header 值为显式 vault 引用时，wiring
MUST 在装配 `McpServerConfig` 前经注入解析器出值；未知名引用 MUST 以含引用名的装配错误
拒绝该服务器接入而非静默丢弃 header/env；解析值 MUST NOT 出现在 mcp 观测面（连接错误/
工具错误/日志）。非引用值行为 MUST 保持逐字节不变。

## Scenarios

Scenario: stdio env 引用装配解析
  测试:
    过滤: test_mcp_env_vault_reference_resolved_at_wiring
    层级: 单元
  假设 服务器 env 值为 vault 引用且解析器含该条目
  当 wiring 装配 McpServerConfig 并 spawn
  Then 子进程环境变量持解析值（输出：探针服务器回显变量名存在）

Scenario: http header 引用出站携带
  测试:
    过滤: test_mcp_http_header_vault_reference_sent
    层级: 单元
  假设 http 服务器声明 Authorization header 为 vault 引用
  当 向 mock http 服务器发起 initialize
  Then 请求携带解析值且 mock 断言头值正确（输出：出站头可断言）

Scenario: 未知名引用拒绝接入
  测试:
    过滤: test_mcp_unknown_vault_reference_rejects_server
    层级: 单元
  假设 某 header 引用未知名
  当 wiring 装配
  Then 该服务器以含引用名错误拒绝接入、其余服务器不受影响（输出：错误行点名引用）

Scenario: 非引用 env 逐字节不变
  测试:
    过滤: test_mcp_non_reference_env_unchanged
    层级: 单元
  假设 服务器 env 值为普通字符串
  当 spawn
  Then 注入值与配置逐字节相等（输出：回归面零扰动）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- crates/shadow-mcp/src/client.rs:30（McpServerConfig，env 通道契约 161）、
  crates/shadow-mcp/src/transport.rs:494（spawn_with_env）、crates/shadow-mcp/src/wiring.rs
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §4
- specs/capabilities/shadow-mcp.spec.md（mcp-env-vault-reference Rule）

## Open Questions

None.
