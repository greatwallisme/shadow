# fix(cli): /resume /rename 补进宿主命令登记，/help 聚合宿主命令，修正注释漂移

- 前置 issue：issue-02（宿主路由命令 /resume /rename 不出现在斜杠补全菜单，/help 不列宿主命令）
- 变动类型：B 修 bug（shadow-cli 必改；/help 聚合涉及 shadow-commands 时为 D 跨 crate）

## 改动内容

`/resume`、`/rename` 可执行（硬路由存在）但不在任何登记表，补全菜单不提示、`/help` 不列出。三处修改：

1. `crates/shadow-cli/src/interactive.rs:2790-2826` `HOST_SLASH_TABLE` 补 `resume`（visible: true，描述「Resume a previous session」）与 `rename`（visible: true，描述「Rename the current session」）。
2. `/help`（`crates/shadow-commands/src/commands.rs:510-513`）从只列 `self.names()` 改为聚合 dispatcher 表 + 宿主表可见项：shadow-cli 在渲染 `/help` 输出处注入宿主清单（dispatcher 不感知宿主，单一命令清单源收敛在两表并集）。
3. 修正 `interactive.rs:2840-2843` 注释漂移（注释声称保留集含 resume/rename/status/rewind，与表格不符）。

## 合约与测试

- 合约前置：补场景「所有可执行斜杠命令必须出现在补全菜单与 /help（隐藏别名除外）」，挂 shadow-cli 与 shadow-commands 各自活合约，测试先红后绿。
- 新增测试：
  - `completion_menu_lists_host_commands`（shadow-cli）
  - `help_lists_host_commands`（shadow-cli 聚合输出断言）
- 冻结表面动作：宿主命令可见性若属冻结 CLI 表面，同步 `shadow-contract/src/cli.rs` 快照后跑 `cargo test -p shadow-cli --test cli_contract`（提交时按 cli_contract 实际结果确认此步是否适用）。
- 先红证明：（提交时贴 CI 输出）

## 验收清单

- [ ] `agent-spec lint <spec> --min-score 0.7`（两份 spec）
- [ ] `agent-spec contract <spec>` 已读，Forbidden 未违反
- [ ] `agent-spec lifecycle <spec> --code . --format json` 0 fail 0 skipped
- [ ] `cargo test -p shadow-cli` / `cargo test -p shadow-commands` / `cargo test -p shadow-cli --test cli_contract`
- [ ] `cargo fmt --check`
- [ ] `cargo clippy` 两 crate `--all-targets` 零警告
- [ ] `agent-spec guard --spec-dir specs/generated --code . --min-score 0.7`
- [ ] `bash scripts/spec-gate.sh --staged`

## 冻结表面确认

- [ ] Cli：按上面「冻结表面动作」执行后勾选
- [ ] 缓存前缀：不触碰（补全菜单与 /help 是 TUI 出口层）

## 平台确认

- [ ] linux / macOS / windows 同源：纯登记数据与文本聚合
