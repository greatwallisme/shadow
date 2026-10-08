spec: task
name: "shadow-134-m4-config-init-sample"
inherits: project
tags: [m4, fix, cli, config, contract, done]
estimate: 0.5d
---

## 意图

配置体系六层合并（default→managed→global→project→local→env）与 `shadow config`（生效配置展示）、
`doctor`、`reload` 均已实现，但没有任何「生成样例配置」的入口：新用户无从得知键面、放置位置与
安全键约束。本合约给 `config` 命令加 `--init` flag，向 cwd 写入带注释的样例 `shadow.toml`
（内容与 HLD §3 schema 一致、只含已接线键），已存在则拒绝覆盖。CLI 表面变更（config 命令新增
flag）按合约 034 走版本化迁移：冻结快照 v1→v2 + changelog 登记。

## 已定决策

- 表面形态：`shadow config --init`（flag，非新子命令——Command enum 命令集不变，仅 config 的
  flag 集扩展）
- 冻结表面同步三处单点：`shadow-contract/src/cli.rs` `cli_surface()` snapshot_version 1→2 且
  config flags = ["--init"]；`shadow-cli/tests/cli_contract.rs` `live_surface()` 同步 v2 + flag；
  `shadow-contract/src/versioning.rs` `shipped_changelog()` 登记本次破坏性变更（纯表面扩展，
  无数据迁移步骤）
- 写入目标恒为 `<cwd>/shadow.toml`；成功 → 退出码 0 且 stdout 输出写入路径（stdout 数据 /
  stderr 进度纪律，合约 009）
- 目标已存在 → 拒绝：退出码 2、stderr 报错、原文件字节不变（永不覆盖）
- 样例内容单源：`shadow-cli` 内 const 字符串模板；只含已接线键（[project] / [include] /
  [provider] / [effort] / [permissions] / [sandbox] / [model] / [telemetry] 与安全键注释指引），
  注释标注六层优先级与「项目层禁设安全键」
- round-trip 硬断言：生成的样例必须能被 `ConfigLoader::new(空 env).with_project_dir(dir).load()`
  无错误加载——样例永远不许是解析不过的死模板

## 边界

### 允许修改
<!-- 路径必须为纯 glob（边界校验器逐行匹配）。范围说明：lib.rs 限 Command::Config 的
init flag、config_cmd 分派、样例常量与写入逻辑；cli_contract.rs 限 live_surface v2 同步；
config_init.rs 为新集成测试文件；shadow-contract 两文件限冻结快照 v2 与 changelog 登记；
末项为本合约自身 -->
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/tests/cli_contract.rs
- crates/shadow-cli/tests/config_init.rs
- crates/shadow-contract/src/cli.rs
- crates/shadow-contract/src/versioning.rs
- specs/shadow-134-*.spec.md

### 禁止做
- 不允许改其余命令的 flags/语义（run/rpc/serve/doctor/reload 冻结不动）
- 不允许覆盖已存在的 shadow.toml（任何形态的 --force 都不做）
- 不允许在样例中放入未接线键或安全键实际值（api_key 内联仅注释指引到 global/local 层）
- 不允许跳过 versioning.rs 登记（034：破坏性变更必须带版本号与迁移路径）
- 不允许实现 --global（写全局层）、--force（覆盖）、交互式向导（本合约范围外）
- 不允许用 unwrap()/todo!()

## 完成条件

### Rule: init-writes-sample — 空目录生成可解析样例
<!-- lint-ack: verification-metadata-suggestion — 场景绑定真实集成测试（临时目录真实文件 I/O，无替身可标注） -->
场景: 空目录生成样例并输出路径
  测试:
    过滤: test_config_init_writes_sample_to_cwd
    层级: integration
  假设 cwd 无 shadow.toml
  当 执行 shadow config --init
  那么 cwd/shadow.toml 存在且 stdout 含该路径
  并且 退出码为 0

场景: 样例可被 ConfigLoader 解析（round-trip）
  测试:
    过滤: test_config_init_sample_round_trips_through_loader
    层级: 集成
  假设 以 --init 生成样例
  当 ConfigLoader 以空环境加载该目录
  那么 加载无错误且 effort_default 为 "medium"

### Rule: init-refuses-overwrite — 已存在即拒绝
场景: 已存在 shadow.toml 时拒绝且字节不变
  测试:
    过滤: test_config_init_refuses_to_overwrite_existing
    层级: 集成
  假设 cwd 已有内容为 "anchor" 的 shadow.toml
  当 执行 shadow config --init
  那么 退出码为 2 且 stderr 含 "already exists"
  并且 文件内容仍为 "anchor"

### Rule: frozen-surface-v2 — 冻结表面版本化同步
场景: 冻结快照与活表面在 v2 一致
  测试:
    过滤: test_cli_contract_stable
    层级: 集成
  假设 cli_surface() 与 live_surface() 均同步为 snapshot_version 2
  当 contract_regression 比对
  那么 compatible 为真且 drift 为空
