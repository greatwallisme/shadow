---
kind: requirement
id: REQ-SHADOW-040
title: "vault 敏感凭据加密存储与管理"
liveness: auto
status: accepted
tags: [functional, security, config]
---

## Problem

模型 api_key、ssh 服务器凭据、serve token、mcp 敏感值目前以明文（shadow.toml）或环境变量
方式存在。vault 模块提供口令保护的加密凭据库：口令派生密钥（Argon2id + AES-256-GCM）使
「拿到 vault 文件与 shadow 全部源码、无口令」的攻击者不可恢复任何条目；用户级与项目级
双库镜像配置分层；管理面 = CLI 全管 + TUI 只读；shadow.toml 引用语法仅显式前缀
（`vault://user/<name>`、`vault://project/<name>`）；库本身是通用 name→value 存储，任意
自定义凭据条目可存可引用。九项方案裁决（2026-10-11 用户 AskUserQuestion 三轮）见
Source Trace；跨 crate 特性按 capability 归属拆分八个子单。

## Requirements

[REQ-SHADOW-040] 本需求为分组节点：加密核心与存储面 MUST 经 REQ-SHADOW-040-VAULT 的
验收场景裁定；引用语法解析与安全键/redaction 面 MUST 经 REQ-SHADOW-040-CONFIG 的验收
场景裁定；CLI 管理与注入面 MUST 经 REQ-SHADOW-040-CLI 的验收场景裁定；TUI 只读与遮蔽
解锁面 MUST 经 REQ-SHADOW-040-TUI 的验收场景裁定；hooks env/header 引用面 MUST 经
REQ-SHADOW-040-HOOKS 的验收场景裁定；lua 插件消费面 MUST 经 REQ-SHADOW-040-LUA 的验收
场景裁定；ssh 端点段 password 认证面 MUST 经 REQ-SHADOW-040-SSH 的验收场景裁定；
mcp env/header 引用面 MUST 经 REQ-SHADOW-040-MCP 的验收场景裁定。

## Child Requirements

- REQ-SHADOW-040-VAULT
- REQ-SHADOW-040-CONFIG
- REQ-SHADOW-040-CLI
- REQ-SHADOW-040-TUI
- REQ-SHADOW-040-HOOKS
- REQ-SHADOW-040-LUA
- REQ-SHADOW-040-SSH
- REQ-SHADOW-040-MCP

## Dependencies

None.

## Source Trace

- 用户裁决九项（2026-10-11，AskUserQuestion 三轮）：①主密钥=口令派生 ②层级=用户级+
  项目级双库 ③交互=CLI 全管+TUI 只读 ④入库=provider api_key/ssh 凭据/serve token/
  mcp env·header+自定义条目 ⑤引用=仅显式前缀 ⑥解锁=TUI 遮蔽提示+env 兜底 ⑦CLI 取值=
  get 元数据+run 注入、永不打印明文 ⑧落点=四落点全做 ⑨lua=不透明 secret 对象
- 设计定稿：.planning/2026-10-11-shadow-vault-module/design.md（威胁模型/文件格式/分批）

## Open Questions

None.
