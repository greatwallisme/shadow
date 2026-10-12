---
kind: requirement
id: REQ-SHADOW-040-CLI
title: "shadow vault 管理命令组与 run 注入面"
liveness: auto
status: accepted
tags: [functional, cli, security]
---

## Problem

REQ-SHADOW-040 按 capability 归属拆分的 CLI 面：`shadow vault` 嵌套子命令组
（set/get/list/remove/passwd/run，镜像 `mcp` 先例——顶层零旗标，嵌套面不进冻结快照），
`--global` 选用户库、默认项目库。口令经 tty 不回显提示或非 tty 读
`SHADOW_VAULT_PASSPHRASE`；`get` 只显元数据（存在/scope/名称/长度）永不打印值；
`run --env <name>... -- <cmd>` 解密后仅注入子进程环境变量、shadow 自身零输出；
serve token 的 Configured 通道支持 vault 引用（装配点解析）。CLI 冻结契约随本面
走 versioned revision。父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-040-CLI] `shadow vault` 子命令组 MUST 提供 set/get/list/remove/passwd/run
且 `--global` 语义生效；`get` 与 `list` 的任何输出 MUST NOT 含条目值；`run` MUST 仅以
环境变量向 `--` 后子进程交付值且 shadow 自身 stdout/stderr MUST NOT 出现值；未知名与
锁定态 MUST 以分类错误退出。serve token 配置为 vault 引用时装配 MUST 解析出值，解析
失败 MUST 以含引用名的错误拒绝启动而非空 token 启动。CLI 冻结契约快照 MUST 同步本面
revision。interactive 装配期 MUST 在检测到任一 vault 库时经遮蔽组件提示一次解锁且
MUST 可跳过（跳过回落会话内首次需要提示），跳过路径 MUST 零阻塞零条目数据。

## Scenarios

Scenario: set 后 get 只出元数据
  测试:
    过滤: test_vault_cli_get_prints_metadata_only
    层级: 单元
  假设 项目库 set 条目值 "s3cret-value"
  当 执行 vault get <name>
  Then 输出含存在/scope/名称/长度元数据且值字节零出现（输出：元数据行可读、明文零泄漏）

Scenario: run 注入子进程且 shadow 零打印
  测试:
    过滤: test_vault_run_injects_env_without_echo
    层级: 单元
  假设 库含条目 k 且执行 `vault run --env k -- <打印环境变量的探针命令>`
  当 子进程运行
  Then 子进程读到注入值且 shadow 自身输出不含值（输出：仅子进程侧可见）

Scenario: run 未知名分类失败
  测试:
    过滤: test_vault_run_unknown_name_fails
    层级: 单元
  假设 库无条目 missing
  当 执行 `vault run --env missing -- true`
  Then 非零退出且错误含引用名、探针命令未启动（输出：错误行点名 missing）

Scenario: --global 选用户库
  测试:
    过滤: test_vault_cli_global_scope_selection
    层级: 单元
  假设 分别对默认库与 --global 库 set 同名不同值条目
  当 list 全量
  Then 两 scope 条目分列且互不串库（输出：scope 列正确）

Scenario: 冻结契约收录 vault 面
  测试:
    过滤: test_cli_contract_includes_vault_command
    层级: 单元
  假设 contract 回归对账
  当 比较冻结快照与 live 面
  Then vault 顶层命令在册且嵌套面不进快照（输出：零 drift）

Scenario: serve token 引用装配解析
  测试:
    过滤: test_serve_token_vault_reference_resolved_at_assembly
    层级: 单元
  假设 serve token 配置为 vault 引用且注入解析器含该条目
  当 组装 serve 状态
  Then TokenAuth 持解析值；缺条目时启动被含引用名错误拒绝（输出：装配面两态可观测）

Scenario: 启动有库提示可跳过
  测试:
    过滤: test_vault_startup_prompt_skippable
    层级: 单元
  假设 存在用户级 vault 库且启动输入选择跳过
  当 装配会话
  Then 会话以锁定态继续且零条目数据出现、装配零阻塞（输出：跳过路径可观测）

Scenario: 非交互自动化写入与读取
  测试:
    过滤: test_vault_cli_noninteractive_automation_roundtrip
    层级: 集成
  假设 非 tty 环境设 SHADOW_VAULT_PASSPHRASE 且条目值经管道进入 stdin
  当 执行 vault set 后 vault get，再以缺 env 前提重复 get
  Then set/get 均成功且 get 仅出元数据、值字节零出现；缺 env 臂得点名 env 通道的分类错误而非 ioctl 原文（输出：元数据行与错误行可区分）

Scenario: 项目库 gitignore 守卫写入
  测试:
    过滤: test_vault_set_project_gitignore_guard
    层级: 单元
  假设 项目 .gitignore 已有其他行时执行项目库 set
  当 落盘成功
  Then .gitignore 增补 vault 路径行且既有行保留、重复 set 幂等单行、user 库零触碰、无 .gitignore 新建即含该行（输出：文件行可断言）

Scenario: 启动检测未 ignore 项目库告警
  测试:
    过滤: test_vault_startup_unignored_project_vault_warns
    层级: 单元
  假设 项目库文件存在于 git 工作树且 .gitignore 无覆盖行
  当 启动装配检测
  Then 出点名 .gitignore 的告警；精确行/目录行/glob 行与 .shadow 嵌套 ignore 任一覆盖即静默，非 git 工作树与库缺失亦静默（输出：告警与静默两态可区分）

## Dependencies

- REQ-SHADOW-040

## Source Trace

- 父需求 REQ-SHADOW-040 分层拆分（2026-10-11，002/039 先例）
- crates/shadow-contract/src/cli.rs（冻结面 versioned revision 流程，mcp 嵌套先例 :116）
- crates/shadow-server/src/auth/mod.rs:63（TokenAuth::from_config 消费点）
- 设计定稿 .planning/2026-10-11-shadow-vault-module/design.md §5/§9
- specs/capabilities/shadow-cli.spec.md（vault-cli-face Rule）

## Open Questions

None.
