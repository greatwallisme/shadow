---
kind: requirement
id: REQ-SHADOW-040-CONFIG
title: "vault 引用语法解析与安全键/redaction 面"
liveness: auto
status: accepted
tags: [functional, security, config]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的配置面：shadow.toml 值位置出现 `vault://user/<name>`
或 `vault://project/<name>`（仅显式前缀，裸名与近似前缀均不构成引用）即声明 vault 引用。
shadow-config 新增 `CredentialSource::Vault` 通道并经注入的解析器在 accessor 边界出值；
安全键策略对引用值放宽——引用字符串不含秘密本身，项目层可写引用而内联明文继续拦；
redaction 对引用值原样保留（引用名非秘密），解析后的明文值绝不进入任何序列化/审计/日志面。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-CONFIG] 配置值 MUST 仅在整体等于 `vault://user/<name>` 或
`vault://project/<name>` 时判定为 vault 引用；裸名（`vault://x`）与近似前缀 MUST NOT
被判定为引用。provider 凭据通道 MUST 新增 Vault 通道并经注入解析器出值，解析失败 MUST
以含引用名的分类错误上浮且不静默降级。安全键合并 MUST 放行项目层写 vault 引用、继续拦
内联明文。redaction 输出 MUST 原样保留引用字符串，且解析后的明文凭据值 MUST NOT 出现在
Config 的 Debug/Display/redacted_json 任一面。

## Scenarios

Scenario: 三通道引用判定与优先序
  测试:
    过滤: test_credential_source_vault_reference_channel
    层级: 单元
  假设 provider 段分别配置 vault 引用、keyring、api_key_env
  当 取 credential_source
  Then 各自判定为 Vault/Keyring/EnvVar 且引用携带 scope 与 name（输出：通道与载荷正确）

Scenario: 裸名与近似前缀不构成引用
  测试:
    过滤: test_vault_reference_requires_explicit_scope
    层级: 单元
  假设 值分别为 `vault://x`、`vault://user/`、`xxvault://user/k`
  当 解析引用
  Then 三者均非引用（裸名报含引用名的分类错误，近似前缀按普通字符串）（输出：判定边界可观测）

Scenario: 引用经注入解析器出值
  测试:
    过滤: test_vault_reference_resolves_via_injected_store
    层级: 单元
  假设 注入含条目 `user/k` 的解析器且 api_key 配置为该引用
  当 取 api_key
  Then 得解析值；解析器缺条目时得含引用名的分类错误（输出：出值与错误均带上下文）

Scenario: 项目层引用放行与明文继续拦
  测试:
    过滤: test_project_layer_vault_reference_allowed_plaintext_still_blocked
    层级: 单元
  假设 项目层分别写 `provider.deepseek.api_key = "vault://user/k"` 与明文值
  当 合并配置
  Then 引用生效、明文按安全键拒绝（输出：violation 仅报明文那次）

Scenario: redaction 保留引用且明文零出现
  测试:
    过滤: test_redaction_preserves_vault_reference_and_hides_resolved
    层级: 单元
  假设 配置含 vault 引用且解析器注入了真实值
  当 取 Debug/Display/redacted_json 三面
  Then 引用字符串原样出现且解析值零出现（输出：三面均无明文）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- crates/shadow-config/src/lib.rs:87（CredentialSource 既有五通道）、:281（credential_source
  键序）、:150（redaction 单源纪律）
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §4
- specs/capabilities/shadow-config.spec.md（vault-reference-resolution Rule）

## Open Questions

None.
