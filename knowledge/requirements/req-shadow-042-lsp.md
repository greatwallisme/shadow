---
kind: requirement
id: REQ-SHADOW-042-LSP
title: "LSP 配置变量展开面"
liveness: auto
status: accepted
tags: [functional, lsp]
---

## Problem

REQ-SHADOW-042 拆分的 lsp 面：LspClientConfig.command/env（client.rs:52-59）静态直传。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-LSP] LSP server 配置的 `command` 各元素与 `env` 各值 MUST 经与 MCP 面
同一展开器替换 `${VAR}` 与 `${VAR:-default}`；任一被引用变量缺失且无默认值 MUST 收集
报错；展开 MUST 发生在 Connection::spawn 之前。

## Scenarios

Scenario: command 与 env 展开
  测试:
    过滤: test_lsp_config_command_env_expand
    层级: 单元
  假设 进程 env 有 PROBE_HOME 且 LSP 配置 command 含 `${PROBE_HOME}/bin/ls`、env 含
    `RUST_LOG=${PROBE_LOGLEVEL:-info}`
  当 配置解析展开
  Then command 元素替换为实路径，env 值取 PROBE_LOGLEVEL 实值或默认 info

Scenario: 缺失变量收集报错
  测试:
    过滤: test_lsp_config_missing_variable_reported
    层级: 单元
  假设 LSP 配置 env 含 `${ABSENT_LSP_VAR}` 且无默认值
  当 展开执行
  Then 返回错误且信息含该变量名

## Dependencies

- REQ-SHADOW-042

## Source Trace

- CC 锚点：plugins/3069.js expandLspServerConfig（env 基底三键中 PROJECT_DIR 面 shadow 不做，
  保持最小面）
- 2026-10-13 评估档 H3：单展开器两消费面

## Open Questions

None.
