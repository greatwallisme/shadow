# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

# shadow-cli — `shadow` 二进制入口（合约 009）

全系统接线终点：三种模式共享同一 agent core 与事件模型，lib 拆分为四个模块避免 main 膨胀。

## 模块

- `main.rs` — 入口；`Cli::parse()` 后全部分派走库（`shadow_cli::dispatch`），集成测试与生产走同一路径。
  分配器策略（`purge_delay` / `arena_eager_commit` / `allow_thp`）挂在**前置构造器**
  （`.init_array` / `__DATA,__mod_init_func` / `.CRT$XCU`）里，不在 `main` 里：mimalloc 在自己
  初始化时就 latch 掉这些取值（arena 提交策略、`prctl(PR_SET_THP_DISABLE)`），而 Rust runtime
  进 `main` 前已经分配过——从 `main` 设置是空操作（实测同值）。`main` 仍调一次，只为没有构造器
  表的平台保留晚生效的 `purge_delay`。改这里要跑 `test_idle_rss_allocator_policy_is_pinned`
  （用敌意 `MIMALLOC_*` 环境反向验证钉定真的生效）
- `interactive.rs` — `shadow`（裸）= 交互 TUI（`shadow-tui` 渲染 + `shadow-core` 循环）
- `run.rs` — `shadow run` 一次性 headless 执行
- `rpc.rs` — `shadow rpc`：JSON-RPC 2.0 over stdio（wire 信封/方法词表/钉定文本/应答策略
  `rpc::respond` 单源在 `shadow-protocol/src/rpc.rs`，本面为薄封装——读侧 classify 一次、
  即时臂按词表 `RpcImmediateArm` 类别执行、未知方法文本与 `agent.debug` 出站帧走单源
  构造器、`agent.compact` 臂消费 core `AgentLoop::manual_compaction_round` 单源面；
  conformance fixtures 与参考 dispatch 在 `shadow-sdk`；
  中断标记走 `shadow_protocol::interrupt_marker` 单源构造器）
- `serve.rs` — `shadow serve`：远程服务器（`shadow-server` + `shadow-webui`）
- `vault_cmd.rs` — `shadow vault` 子命令组（set/get/list/remove/passwd/run）+ `FileVaultSource`
  生产 `VaultSource`（会话级 `SESSION_SOURCE` 单例：`/reload` 复用同一解锁实例零重提示）
  + noecho 口令读取（unix libc / windows console）+ 非交互面（口令走 `SHADOW_VAULT_PASSPHRASE`、
  `set` 值走管道 stdin、缺口令分类报错）+ 项目库 .gitignore 守卫（`set` 自动增补覆盖行、
  启动装配检测未 ignore 项目库即 stderr 告警——子集匹配：精确行/`.shadow` 目录行/`*.enc`/
  `.shadow/.gitignore` 嵌套）+ `install_vault_source` 挂 precheck_hooks 单点
  覆盖 run/rpc/interactive/serve 四入口
- `reload.rs` — 会话内 `/reload`（合约 228）：配置差异计算 + 五类热重载的应用面。**Lua 面在
  2026-10-24 补齐消费者**：手工面（`auto == false`）重扫 `.shadow/lua/` 得
  `RescannedLua { commands, hooks }` 挂 `ReloadOutcome.rescanned_lua`，调用方换入后重建命令表
  （`RouteOutcome::Reloaded(Option<RescannedLua>)`）；自动面永不重扫（Lua 模块是可执行内容，
  与 hooks/权限同一道显式闸），`ReloadFace.flags` 让重扫重判 `lua.enabled` 与
  `flags.experimental_lua`（关掉的通道不得被一次重载复活）。**工具永不重注册**——改工具表会
  移动 provider `tools` schema 并断缓存前缀
- `diag.rs` — 调试面的 CLI 侧（REQ-SHADOW-DEBUG）：`[debug]` 解析 + 项目级根
  （`<project>/.shadow/debug/`）、一个 sink 的装配（`null` / `file` / `broadcast` / `tee`）、
  告警摘要、手动事故信号（`SIGUSR2`）、pprof 抓取、`/debug` 面板的读面
  （`debug_rows` / `debug_events_section`），以及 `shadow doctor [--dir]` /
  `shadow doctor symbols [--bundle DIR] [--binary PATH] [--dir DIR]`（读 bundle 的
  `crash.txt`，把 `module+0xoffset` 交给 `shadow_debug::symbolize` 还原函数名）/
  `shadow stats [--last N] [--session ID] [--dir DIR]`。所有读面按写入侧同一规则解析产物根
  （`shadow.toml` 所在项目根 + `[debug] dir`），显式 `--dir` 覆盖；**不读用户级目录**。
  sink 在一个 `DiagInputs` 上**只构造一次**（`OnceLock` + `Tee`），四个消费方共享同一句柄与
  同一份轮转状态；migration/degrade 提示在 resolve 时**收集**，`init_tracing` 之后才
  `flush_notices`（resolve 时还没有 subscriber，直接 warn 会丢，且 degrade 的一次性旗标会被
  白白消耗）。服务面（serve）必须把同一个 sink 装上 provider / tool context / loop / store，
  否则 `/ws/debug` 只会有 sandbox 与采样器行
- 另有两个轻量子命令直接在 lib.rs：`config`（生效配置展示，密钥脱敏）、`doctor`（环境/配置健康检查 + 034 冻结面版本/上游基线可见面）；
  v1 曾有独立 `reload` 子命令，合约 228 退役（cli ledger v5）——会话内 `/reload` 接管五类热重载；全局 flag 含 `--no-approve`（短路审批，接线到 rpc 等模式）

## 接线责任

新 crate / 新能力落地后必须在 CLI 出现可用的入口（M4 评审主题教训：
「crate 零反向依赖、serve 未进 CLI」类接线断层）。CLI 依赖几乎全部表现层与领域层 crate。
CLI 表面（flags/子命令语义）被 `shadow-contract` 冻结快照约束，改动前先看
`crates/shadow-contract/src/cli.rs` 是否需要同步（漂移会让 `contract_regression` 失败）。

## 集成测试

`tests/cli.rs`（模式行为）、`tests/cli_contract.rs`（对冻结 CLI 表面的回归）、
`tests/workspace.rs`。

## 验证

```bash
cargo build -p shadow-cli          # 产出主二进制 `shadow`
cargo test -p shadow-cli
cargo clippy -p shadow-cli --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-cli.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-cli.spec.md   # 跨 crate 一律 --code .
```
