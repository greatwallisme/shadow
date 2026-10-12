---
kind: requirement
id: REQ-SHADOW-040-SSH
title: "ssh 端点段 password 认证面"
liveness: auto
status: accepted
tags: [functional, security, ssh]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的 ssh 面：shadow.toml 扩展现有 `[ssh]` 单端点段
（host/port/user + password 认证声明；多别名主机档不做——v1 消费面为单端点），
password 认证路径与既有 key/agent 路径并列补齐；password 仅接受 vault 显式引用
（明文 password 配置装载期直接拒绝——比 api_key 内联更严，贴合「明文非常不安全」的
用户定性）。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-SSH] `[ssh]` 端点段 MUST 解析出 host/port/user 与认证声明，缺 host MUST
以分类错误拒绝；password 认证 MUST 经 russh password 路径连接成功且 password 值 MUST 仅为
`vault://` 显式引用——明文 password MUST 在装载期双面拒绝（项目层安全键剥除并记档
violation；受信层解析面分类错误拒绝），两臂文案均零材料。认证材料 MUST NOT
出现在任何 ssh 观测面（错误消息/审计/会话输出）。

## Scenarios

Scenario: 端点段解析三键
  测试:
    过滤: test_ssh_hosts_profile_parses
    层级: 单元
  假设 `[ssh]` 段配置 host/user/port
  当 解析端点档
  Then 三键就位且缺 host 以分类错误拒绝（输出：解析面两态可观测）

Scenario: password 引用认证连接
  测试:
    过滤: test_ssh_password_auth_via_vault_reference
    层级: 单元
  假设 本地 mock sshd 接受口令 P 且端点 password 为指向存 P 条目的引用
  当 发起连接
  Then 认证成功且连接可执行命令（输出：认证成功面可观测）

Scenario: 明文 password 装载期双面拒绝
  测试:
    过滤: test_ssh_password_plaintext_rejected_at_parse
    层级: 单元
  假设 端点 password 配置为明文字符串
  当 项目层与受信层分别装载
  Then 项目层安全键剥除且 violation 记档零值装载、受信层解析面分类错误拒绝，两臂文案均不含该明文（输出：剥除面与错误类两态可观测）

Scenario: 认证失败观测面零材料
  测试:
    过滤: test_ssh_auth_failure_surfaces_no_material
    层级: 单元
  假设 mock sshd 拒绝该口令
  当 连接失败
  Then 错误消息不含 password 值与引用解析值（输出：错误行可扫描）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- crates/shadow-ssh/src/lib.rs:374（既有 agent/key 认证路径并列位）
- crates/shadow-cli/src/run.rs（ssh_endpoint_from_config 解析面；端点解析与明文拒绝测试宿主）
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §8
- specs/capabilities/shadow-ssh.spec.md（ssh-hosts-profile Rule）

## Open Questions

None.
