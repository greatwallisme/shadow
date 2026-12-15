<!-- 依据 doc/manual/contributing.md：合约先于代码，门禁不绿不要提交。 -->

## 变动类型（勾选其一，判定标准见 contributing.md 第 3.1 节）

- [ ] A 新增需求（REQ 文档 + 活合约场景先行，代码在第 3 步之后才动笔）
- [ ] B 修 bug（先在合约找到/补上该行为场景，测试先红后绿）
- [ ] C 重构 / 行为不变（合约场景零改动，lifecycle 重跑全绿即为机械证明）
- [ ] D 跨 crate 变动（每个受影响 crate 各自跑 lifecycle，最后全量 guard）

## 改动内容

<!-- 做了什么、为什么。列出涉及 crate 与关键文件。不要在本节粘贴大段代码。 -->

## 合约与测试

- 相关 REQ 文档（A 类必填，B 类引用复现场景的合约位置）：
- 活合约场景（spec 文件 + Rule / 场景名）：
- 新增 / 修改的具名测试（`cargo test --list` 可查到的名字）：
- 修复 bug 的，先红证明：<!-- 贴出修复前该测试失败的输出片段 -->

## 验收清单

- [ ] `agent-spec lint <spec> --min-score 0.7`：0.7 以上且 exit 0
- [ ] `agent-spec contract <spec>`：已读决策 / 边界 / 完成条件，Forbidden 未违反
- [ ] `agent-spec lifecycle <spec> --code . --format json`：0 fail 0 skipped（仅改动 spec 场景语义时）
- [ ] `cargo test -p <crate>`：通过
- [ ] `cargo fmt --check`：干净
- [ ] `cargo clippy -p <crate> --all-targets`：零警告零错误（pedantic / cargo / restriction 组）
- [ ] `agent-spec guard --spec-dir specs/generated --code . --min-score 0.7`：全绿（C/D 类与新增场景时）
- [ ] `bash scripts/spec-gate.sh --staged`：四 gate + 三结构守卫全绿

## 冻结表面确认（碰到才勾，未碰到不勾）

- [ ] Cli：flags / 子命令语义变化已同步 `shadow-contract/src/cli.rs` 冻结快照，`cli_contract` 测试通过
- [ ] Provider：上游 API 变化已同步 `shadow-contract/src/upstream.rs` 基线
- [ ] Session：破坏性 schema 变更已 `CURRENT_SESSION_VERSION` bump + `shadow-contract` 迁移步骤配对
- [ ] Config：新配置键已登记词表，未知键硬报错行为保留
- [ ] 缓存前缀：system prompt 拼装 / 工具表 / 指令注入次序 / FlagState 相关改动，`test_flag_flip_preserves_request_bytes` 仍绿，稳态命中率 ≥ 99%

## 平台确认

- [ ] linux / macOS / windows 三平台同源；平台特例（进程组 killpg、named-pipe SSH agent 等）均有平台门控
