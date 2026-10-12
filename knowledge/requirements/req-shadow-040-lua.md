---
kind: requirement
id: REQ-SHADOW-040-LUA
title: "lua 插件 vault 模块与不透明 secret 面"
liveness: auto
status: accepted
tags: [functional, security, lua]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的 lua 面：shadow-lua stdlib 新增 `vault` 模块
（037 LAYOUT 每模块一目录一 VM 体系），插件经 `vault.get(name)` 取不透明 secret 对象——
不可 tostring、不可拼接、不可比较、不可作为脚本返回值进入模型上下文；仅可传给白名单
sink（v1 仅 `http` header 值；`process` env 注入 sink 后置——process 模块当前无 env 面）。
任何泄漏路径只显示引用名。父需求保留条款
与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-LUA] `vault.get` MUST 返回不透明对象且其任何字符串化/拼接/比较/返回值
路径 MUST 呈现引用名而非值；白名单 sink（v1 仅 http header）MUST 接受该对象
并在使用点出值；未知名与非 vault 引用名 MUST 以分类错误拒绝。值 MUST NOT 经脚本返回值、
print、错误消息进入模型上下文。

## Scenarios

Scenario: get 返回不透明对象且 tostring 只显引用名
  测试:
    过滤: test_lua_vault_get_opaque_tostring_reference_only
    层级: 单元
  假设 注入解析器含条目 user/k 且脚本执行 vault.get("vault://user/k")
  当 对返回对象 tostring 并 print
  Then 输出仅含引用名、值字节零出现（输出：print 面可断言）

Scenario: 拼接与比较拒绝泄漏
  测试:
    过滤: test_lua_vault_concat_compare_rejected
    层级: 单元
  假设 脚本对 secret 对象执行 `..` 拼接与 `==` 比较
  当 执行
  Then 拼接结果只含引用名、比较不成立且值零出现（输出：两操作面可断言）

Scenario: http header sink 使用点出值
  测试:
    过滤: test_lua_vault_http_header_sink_resolves
    层级: 单元
  假设 脚本把 secret 对象传给 http 请求 header
  当 出站构造
  Then header 持解析值且该值不出现在脚本可见输出（输出：出站面持值、脚本面零值）

Scenario: 未知名与非法名分类错误
  测试:
    过滤: test_lua_vault_unknown_and_invalid_names_rejected
    层级: 单元
  假设 脚本分别以未知名与缺 scope 的裸名调用 vault.get
  当 执行
  Then 两调用均得含名字的分类错误且不产出对象（输出：错误消息可区分两类）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- crates/shadow-lua/stdlib/（037 LAYOUT 每模块一目录一 VM）
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §7
- specs/capabilities/shadow-lua.spec.md（lua-vault-module Rule）

## Open Questions

None.
