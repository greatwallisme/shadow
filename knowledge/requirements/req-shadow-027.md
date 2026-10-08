---
kind: requirement
id: REQ-SHADOW-027
title: "LSP 内置客户端"
liveness: auto
status: accepted
tags: [functional, lsp]
---

## Problem

agent 在代码工程内工作，需要语言级语义（诊断/定义/引用）支撑工具决策；外置 LSP 集成依赖用户自建环境，
不符合「单静态二进制、零远端安装」定位。内置 LSP 客户端让 shadow 直接对接语言服务器获取诊断流。

## Requirements

[REQ-SHADOW-027] shadow MUST 内置 LSP 客户端，以 stdio 接线语言服务器（rust-analyzer 等）。

[REQ-SHADOW-027] LSP 帧编解码 MUST 按 Content-Length 分帧，批量帧可解析、恶意输入报错不 panic。

[REQ-SHADOW-027] 诊断 MUST 以事件流入会话（发布/订阅），接线到 agent 可观测面。

[REQ-SHADOW-027] 服务器进程生命周期 MUST 受客户端管理：spawn 失败归为 transport 错误，握手超时归为 handshake 错误。

## Scenarios

Scenario: 帧编解码回路
  Given 一段合法 LSP Content-Length 帧
  When 编码后解码
  Then 解码结果与原帧逐字节一致（输出解码帧）

Scenario: 批量帧解析
  Given 一个 TCP 载荷携带多帧粘连
  When 逐帧解析
  Then 解析出与粘帧数相同的帧列表（输出帧计数与各帧负载）

Scenario: 恶意输入不 panic
  Given 非法帧头或截断帧体
  When 解析
  Then 返回错误且进程不 panic

Scenario: 诊断流入会话
  Given 语言服务器发布诊断通知
  When 客户端接收
  Then 诊断以事件形式进入会话事件流（输出诊断事件）

## Dependencies

- REQ-SHADOW-001 (主循环)
- REQ-SHADOW-019 (工具系统)

## Source Trace

- doc/prd.md#section-6: LSP 面随 202/203/204 修复合约引入
- specs/capabilities/shadow-lsp.spec.md: lsp-client-base / lsp-manager-tool / lsp-diagnostics 三 Rule
- git 202-204（2026-09 批次交付）

## Open Questions

None.
