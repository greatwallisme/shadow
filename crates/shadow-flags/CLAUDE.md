# shadow-flags — 特性开关（024）

实验性、未发布特性的两级门控：

## 模块

- `registry.rs` — `FlagState`：运行时开关与 `ExperimentalCommand` 命令逻辑；
  `/experimental` 的命令面接线在 shadow-commands（内建壳）+ shadow-cli（`route_submit`
  拦截与处理臂，221），本 crate 不持有命令分派
- `bin/flag_demo.rs` — `shadow-flag-demo`：build-time 演示 bin

## 关键不变量

- **旗标值走旁路表，永不进入系统提示或前缀拼装**：翻转不改请求字节（005 latch；
  端到端守卫 `test_flag_flip_preserves_request_bytes` 在 shadow-cli，221）。
  024 修订删除了零消费者的 `cache_key`——其旧文档声称「core 用作缓存键身份」与事实
  不符，属纸面 API
- `WIRED_FLAGS` 是已接线旗标的声明式台账（携 `FlagWiring` 生效层级）：
  `render` 对名单外旗标注 `not yet wired`；装配期生效旗标（`AtStartup`，
  experimental_lua 的消费点在 wire_lua_into_registry，仅会话装配期读）由
  `render` / `apply` 标注 `takes effect next session`，不夸大会话内效果。
  一致性三方钉死——`test_wired_flags_in_catalogue`（本 crate，台账⊆目录）、
  `test_production_flag_readers_sit_on_wired_ledger`（cli 侧源码扫描，
  生产字面读点集合==台账，双向）、`test_production_flag_reader_in_catalogue`
  （cli 侧，读者旗标在目录）
- 翻转归因台账保留最近 256 条（环形上界，`CHANGES_CAP`）
- `[flags]` 未知键在 config 门硬失败（typo 纪律，与 `[features]`/`[compaction]` 同款）；
  旗标下线后用户须自行移除配置键，不得静默改行为
- Build-time：`demo-buildtime` Cargo feature 经 `#[cfg]` 死码消除——字面量只在 feature
  开启时编入产物（集成测试对编译后二进制断言）
- 过期旗标从可切换面移除、读取面一律按 off 回报（运行时值被忽略——`default=true`
  过期后不得静默继续生效）；`[flags]` 种子写初值但不记翻转台账（seed 非 flip）；
  测试时钟经私有 `from_overrides_report_at` 注入与墙钟解耦（2030 过期行为由
  `test_expired_seed_reports_default_at_clock` 确定性钉死，不再有到点必红的墙钟单测）

## 验证

```bash
cargo test -p shadow-flags                    # 全量 18 个（lib 内联 + 集成）
cargo test -p shadow-flags --test buildtime   # 只跑编译期死码消除，快循环
cargo clippy -p shadow-flags --all-targets
# 024/221 的场景锚跨 crate（cli/config 侧测试），lifecycle 须以仓库根为 --code：
# 改本 crate 任何行为前：先在 specs/generated/shadow-flags.spec.md 补场景，再改代码。
agent-spec lifecycle --code . specs/generated/shadow-flags.spec.md   # 跨 crate 一律 --code .
```
