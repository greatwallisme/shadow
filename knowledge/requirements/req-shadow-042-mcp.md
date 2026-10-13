---
kind: requirement
id: REQ-SHADOW-042-MCP
title: "MCP 配置变量展开面"
liveness: auto
status: accepted
tags: [functional, mcp]
---

## Problem

REQ-SHADOW-042 拆分的 mcp 面：server 配置 command/args/env/url/headers 静态直传无变量
展开，token 只能写死配置。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-042-MCP] MCP server 配置的 stdio `command`/`args`/`env` 值与 http/sse/ws
`url`/`headers` 值 MUST 经统一展开器替换 `${VAR}` 与 `${VAR:-default}`（VAR 为进程环境
变量，支持 bash 风格默认值语法）；任一被引用变量缺失且无默认值 MUST 收集报错（展开
失败，不静默置空）；`vault://` 引用 MUST 经 040 既有上移解析面解析（引用值不过
shadow-mcp crate——040 纪律原样），解析值 MUST NOT 进入诊断；本面展开 MUST 对已解析
配置执行（vault:// 文本不参与展开，解析先行）；展开器 MUST 与 REQ-SHADOW-042-LSP 共用
同一实现（shadow-protocol 单源）。

## Scenarios

Scenario: env 值展开
  测试:
    过滤: test_mcp_config_env_expands_variables
    层级: 单元
  假设 进程 env 有 PROBE_TOKEN 且 server env 配 `API_KEY=${PROBE_TOKEN}`
  当 server 配置解析展开
  Then env 值为 PROBE_TOKEN 实值

Scenario: 默认值语法
  测试:
    过滤: test_mcp_config_expand_default_syntax
    层级: 单元
  假设 进程 env 无 MISSING_VAR 且配置含 `${MISSING_VAR:-fallback}`
  当 展开执行
  Then 产物为 fallback 且不报错

Scenario: 缺失变量收集报错
  测试:
    过滤: test_mcp_config_missing_variable_reported
    层级: 单元
  假设 配置含 `${ABSENT_VAR_A}` 与 `${ABSENT_VAR_B}` 且两者均无默认值
  当 展开执行
  Then 返回错误且错误信息同时含两个变量名

Scenario: url 与 headers 展开
  测试:
    过滤: test_mcp_config_url_headers_expand
    层级: 单元
  假设 http server 配置 url 与 headers 值含 `${PROBE_HOST}` 与 `${PROBE_TOKEN}`
  当 展开执行
  Then url 与各 header 值替换为实值

Scenario: vault 引用出进程前解析
  测试:
    过滤: test_resolve_secret_text_single_classification_point
    层级: 单元
  假设 vault 库存有目标键且 server env 配 `SECRET=vault://probe/key`
  当 server spawn 前的解析面执行
  Then 子进程收到解析值；该值不出现在任何诊断/日志面

Scenario: 无变量配置直传回归
  测试:
    过滤: test_mcp_plain_config_rides_through_untouched
    层级: 单元
  假设 server 配置各值均不含 `${` 形式
  当 展开执行
  Then 全部值逐字节不变（040 直传语义零扰动）

## Dependencies

- REQ-SHADOW-042

## Source Trace

- CC 锚点：plugins/2835.js:161 expandEnvString + 2836.js processMCPServerConfig
- 评估档 H3 + M4（动态 headers 走 vault:// 路线，不引入外部进程）

## Open Questions

None.
