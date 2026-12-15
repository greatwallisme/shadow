# 宿主路由命令 /resume /rename 不出现在斜杠补全菜单，/help 不列宿主命令

## 环境信息

- shadow 版本 / commit：master `85e97d5e`
- 涉及 crate：shadow-cli（interactive）、shadow-commands

## 复现步骤

1. TUI 输入 `/` 打开斜杠补全菜单，输入 `res`、`ren`——`/resume`、`/rename` 不出现。
2. 输入完整 `/resume` 回车——命令可以执行（说明命令已注册，只是不可见）。
3. `/help`——帮助列表没有 resume/rename/clear/mcp/vault/exit 等宿主命令。

## 期望行为

可执行的斜杠命令都出现在补全菜单（隐藏别名除外）；`/help` 列全所有可执行命令。

## 实际行为

补全菜单宇宙只由两张表组成，宿主硬路由命令缺席：

- dispatcher 内置表：`crates/shadow-commands/src/commands.rs:270-288`
- `HOST_SLASH_TABLE`：`crates/shadow-cli/src/interactive.rs:2790-2826`（仅 exit/clear/mcp/vault 可见；quit/reset/new 隐藏）
- 菜单宇宙装配：`crates/shadow-cli/src/interactive/submit.rs:143-157`（两表并集）

`/resume`（`interactive/routes.rs:1513-1576`）与 `/rename`（`interactive/submit.rs:602-607`）由 `route_submit` 硬路由，两张表都没有登记。排除特性开关因素：Minimal 档过滤（`interactive.rs:2837,2844`）均不含 resume。

旁证——注释与表格已漂移：`interactive.rs:2840-2843` 注释声称保留集含 "resume / rename / status / rewind"，表格里没有 resume/rename。

`/help` 同源缺口：只列 `self.names()`（`shadow-commands/src/commands.rs:510-513`），宿主命令永远不出现。命令可发现性目前有三个不一致的来源（菜单、/help、注释）。

## 修复方案

1. `HOST_SLASH_TABLE` 补 `resume`、`rename`（visible: true，带描述），菜单恢复提示。
2. `/help` 改为聚合 dispatcher 表 + 宿主表可见项——由 shadow-cli 注入宿主清单（dispatcher 不必知道宿主），收敛为单一命令清单源。
3. 修正 `interactive.rs:2840-2843` 注释漂移。

## 补充

新增宿主命令可见性若属冻结 CLI 表面，需同步 `shadow-contract/src/cli.rs` 快照并跑 `cli_contract` 回归。
