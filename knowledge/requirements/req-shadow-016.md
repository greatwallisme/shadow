---
kind: requirement
id: REQ-SHADOW-016
title: "远程控制"
liveness: auto
status: proposed
tags: [functional, remote]
---

## Problem

远程控制是三大支柱之一：serve + WS/JSON + 内建 Web UI + SSH 远程环境操作 + token 认证 + 审计日志。

## Requirements

[REQ-SHADOW-016] shadow MUST 提供 `shadow serve` 暴露 WS/JSON 服务与内建 Web UI。

[REQ-SHADOW-016] shadow MUST 提供内建 SSH 客户端，远端零安装执行命令与读写文件。

[REQ-SHADOW-016] shadow MUST 提供本地 token 认证与基础审计日志（复用会话 JSONL，可导出）。

## Scenarios

Scenario: Web UI 远程驱动
  Given serve 已启动且已认证
  When 浏览器连接到 Web UI 并发起一条消息
  Then 远端会话产生 text_delta 事件且 UI 收到回显（输出事件）

Scenario: SSH 远端零安装
  Given 一台可 SSH 且未安装 shadow 的主机
  When 执行远端命令或读写远端文件
  Then 命令成功执行且无需远端安装（返回输出）

Scenario: 审计日志导出
  Given 一个会话
  When 导出审计日志
  Then 导出文件含每条工具调用 / 消息 / 权限决策记录

Scenario: 未认证返回错误且连接被拒绝
  Given serve 已启动
  When 客户端以无效 token 握手
  Then 返回错误且连接被拒绝

## Dependencies

- REQ-SHADOW-011

## Source Trace

- doc/prd.md#section-10: 远程控制架构
- doc/prd.md#section-6.4: M4 远程与企业
- doc/prd.md#section-11: SDK 双轨共享协议

## Open Questions

None.
