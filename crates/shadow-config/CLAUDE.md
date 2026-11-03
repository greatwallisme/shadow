# shadow-config — shadow.toml 六层合并 + 安全键白名单（008/019）

## 模块

- `layers.rs` — 合并优先级（低 → 高）：`default → managed → global → project → local → env`；环境层由 `SHADOW_*` 变量喂入。**项目层永远不能覆盖安全敏感键**（键面定义在 `shadow-execpolicy` `security.rs`）；只有受信 gitignored `.shadow.local/` 与 managed/global/env 层可设置
- vault 引用面：`CredentialSource::Vault` 变体 + 注入式 `VaultSource` trait（同 EnvSource 形，生产实现与测试桩均在消费侧）+ `VaultResolutionError` 三分类（Malformed/NoSource/Failed，全带引用名）+ `api_key()` 改 `Result` 零静默降级 + 安全键项目层放行 `vault://` 引用（明文继续拦，值感知谓词）+ redaction 三面（Debug/Display/redacted_json）对引用原样保留、解析值零出现；引用解析单源在 shadow-vault `VaultReference`
- `reload/` — 热重载（019/228）：`watcher.rs` notify 防抖观察器（**写族事件白名单**：仅 Create/Remove/Modify(Data|Name|Any) 入防抖核——Access/Open/Metadata 类被丢弃，228 冒烟实证 reload 轮自身读扫的 Access(Open) 事件会自喂成 113 轮零变更自持循环；**结构性事件重挂牌**：Create/Remove/Modify(Name) 置 `needs_rearm`，在静默 tick 对全部已武装根重新 `watch()`——notify 经子项 inode 挂内核监视，软链接被 unlink+relink 后内核丢弃该监视且从不自愈，2026-10-29 实测 relink 后编辑 8 秒排空 0 事件而普通目录删除重建正常；重挂牌延迟到 tick 是因为 notify 回调执行时已持有其内部锁，在那里取 watcher mutex 会锁序反转；重复挂牌幂等，实测 200 次 re-arm 后 inotify 监视数不变；检测线程只持 `Weak`，消费方持有唯一强引用以保证 drop 仍关闭通道并发出 `Disconnected`）+ `report.rs` 变更范围分类 + skills/agents/config diff 原语（`reload_skills`/`reload_agents`/`config_changes`/`fingerprint_skill`）；`config_change` 生产者=228 reload apply face（core 外派发，`externally_produced_events` 单源），其余三无生产者事件仍拒配；exit 2 veto 已退役（2026-09-23）

## 边界

- 项目未受信（`projectTrust`）前，其 instructions 不暴露、敏感内容不读取
- 序列化输出中安全键值替换 `<redacted>`（清单单源 `shadow-protocol`）
- 配置 schema 受 shadow-034 契约冻结：v1 后只能走版本化变更

## 调试表（REQ-SHADOW-DEBUG）

`[debug]` 是运行期观测与调试发射的**唯一**配置表（14 键：`enabled` / `level` / `dir` /
`sample_interval_ms` / `stall_cpu_milli_pct` / `stall_secs` / `cpu_sustained_secs` /
`rss_growth_mb_per_min` / `loop_lag_ms` / `incidents_keep` / `metrics_keep_days` /
`ring_samples` / `ring_logs` / `capture_stacks`），读取面 `debug_from_config`。
旧 `[diagnostics]` 段整体迁移（`debug_migration_notice` 提示一次）：存在 `[debug]` 时
**先迁旧表再由新表覆盖**（旧表独有的键不会丢），迁移提示仍触发。其中
`log_to_stderr` / `tui_footer` 已退役、报错并点名替代面。档位只有
`off` / `silent` / `trace` / `verbose`（`shadow-protocol::DEBUG_LEVELS` 单源）——
旧的六值 `log_level` 不存在了。

`dir` 是**安全键**（`shadow-execpolicy::security::SecurityKey::DebugDir`）：解析它会创建并
`0700` 目录、在其下追加 `events.jsonl`，是写入+改权限原语，项目层不得指向项目之外
（绝对路径 / `..` / 空串都会越界）。其余键非安全，项目层可设。

## 会话收割链键（REQ-SHADOW-042-CONFIG）

`[hooks]` 表新增 `session_env`（布尔，**默认 false**）：开启后 hooks 面导出
`SHADOW_ENV_FILE`、Bash 面开启 session-env 收割（shadow-core/CLAUDE.md 的收割链节）。
该键是**显式 opt-in**——收割链是注入面（钩子可塑形后续全部 Bash 子进程环境），默认关是
合约不是便利默认；键进入既有安全键白名单扫描。`hooks_from_config` 解析时跳过该键
（它不是事件名），读取面 = `hooks_session_env_enabled`。

## 验证

```bash
cargo test -p shadow-config
cargo clippy -p shadow-config --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-config.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-config.spec.md   # 跨 crate 一律 --code .
```
