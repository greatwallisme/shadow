spec: task
name: "shadow-080-m2-config-provider-reliability"
inherits: project
tags: [m2, review-fix, config, provider, cli, skills, class-level]
depends: [shadow-008-config-layer, shadow-019-config-hot-reload, shadow-021-provider-openai,
  shadow-004-provider-deepseek, shadow-017-skills, shadow-009-cli-modes]
estimate: 2d
---

## 意图

处置 M2 max 评审在 config/provider/cli 三处发现的**四个缺陷 + 一处顺带直证**，根因同属
一类——「同一不变量在兄弟面失效」：凭证不出日志、适配器可靠性常数一致、信任门在调用点
真实消费、变更报告对照真实基线：

1. **Config Debug 泄漏明文密钥（MEDIUM，代码直证）**：`shadow-config/src/lib.rs:158`
   `Config`（与 :377 `ConfigLoader`）`#[derive(Debug)]`，直接打印含 `provider.*.api_key`
   明文的合并 TOML 表，绕过 `Display`/`redacted_json`（:360）的脱敏纪律。crate 自身
   CLAUDE.md 声明「序列化输出中安全键值替换为 redaction 标记」——`{:?}` 路径（tracing
   `?config`、断言/expect 消息、未来嵌入方日志）直接违反；同 crate 的 `Secret` 类型自
   redact Debug，纪律已在但没有覆盖 Config。
2. **OpenAI 适配器零重试零熔断（MEDIUM，代码直证）**：`openai/mod.rs:284 stream_chat` 是
   单发 `attempt_once`；兄弟 DeepSeek 适配器有完整 `ExponentialBackoff` + `CircuitBreaker`
   （deepseek/mod.rs:222-255，默认 3 重试 500ms×2±20%，HLD §7.8 可靠性常数），agent core
   不补偿（无 core 级重试）。瞬时 429/503 令 OpenAI 整 turn 即败，持续 5xx 无熔断地每 turn
   锤挂掉的端点——同为 `/chat/completions` 适配器，可靠性面不对称。
3. **reload_cmd 自比空转（MEDIUM，代码直证）**：`shadow-cli/src/lib.rs:305-320 reload_cmd`
   把**同一次**新发现的 `skills` 同时构造为 `entries`（旧）与 `candidates`（新）喂给
   `reload_skills`/`diff_named`——一次性进程没有持久化旧快照，`/reload` 永远输出
   "0 added, 0 modified, 0 deleted"，`prefix_rebuild` 预警永不触发；合约 019 的手动重载
   变更报告端到端空转。
4. **skills 信任门硬编码 true（MEDIUM，代码直证）**：`shadow-skills/src/discovery.rs:37`
   `if self.trusted` 门控项目目录扫描，唯一调用点 `cli/lib.rs:301`
   `SkillLoader::new(cwd, skills_global_dir(), true)` 硬编码——未受信 checkout 的
   `.shadow/skills/**`（可含 prompt-injection 描述）照常被发现并经 skill_listing 注入模型
   上下文；与 R5 为 config 修复的「可信本地层无信任门控」同类。
5. **顺带直证（LOW）**：`openai/mod.rs:54` `EffortLevel::Max` 映射 `reasoning_effort="max"`，
   非 OpenAI chat-completions 合法值（low/medium/high 族），effort=max 用户每次请求 400。

## 已定决策

- **Debug 脱敏单源**：为 `Config` 与 `ConfigLoader` 手写 `impl fmt::Debug`，内部经
  `redact_security`（:957 既有单源）产出脱敏表后格式化——`{:?}` 与 `Display`/`redacted_json`
  三面同源脱敏，禁止任何派生 Debug 直打印原始表。
- **可靠性常数单源共享**：`deepseek/backoff.rs` 提升为 crate 级 `src/backoff.rs`（DeepSeek
  引用路径跟随，行为常数零变化）；OpenAI `stream_chat` 以同一 `ExponentialBackoff` +
  `CircuitBreaker` 包裹 `attempt_once`：默认 `max_retries=3`、429/503/瞬时网络错重试，
  401 不重试不开闸（对齐 `test_auth_error_does_not_open_circuit` 纪律）、404 不开闸
  （对齐 `test_404_does_not_trip_circuit_breaker`）。
- **effort 映射饱和**：`EffortLevel::reasoning_effort` 的 reasoning_effort 映射表收口为
  `{Low→low, Medium→medium, High→high, Max→high}`——Max 饱和到 OpenAI 全模型合法最高档，
  `FromStr` 仍接受 `max`（CLI 面不变），仅 wire 值钳制。
- **reload 基线持久化**：`reload_cmd` 在重新发现前从项目状态文件
  `<project>/.shadow/reload-fingerprints.json` 读取上次指纹作为旧基线（缺失时旧基线为空 =
  首跑全部记 added），发现后把新指纹写回（原子写：临时文件 + rename）。旧/新永不来自同一次
  发现调用。
- **信任门真实消费**：CLI 侧 `SkillLoader::new(cwd, global, trusted)` 的 `trusted` 一律取
  `shadow_config::Config::project_trusted()` 的既有信任判定，删除字面量 `true` 传参；未受信
  项目仍可发现**全局** skills（既有语义），仅项目 tier 被门控。
  （原地修订 2026-09-01，评审 commit 082b5d2：`global` 参数自此 Option 化——
  `SkillLoader::new(cwd, Option<PathBuf>, trusted)`，None=跳过全局 tier 收集，绝不回退
  CWD 相对路径；原「不改构造签名」禁令就此解除并留痕——`skills_global_dir()` 的 `"."
  回退双实现是 cwd 相对冒充缺陷（159 形态），单源收口到 `completion::global_skills_dir`。
  None 语义与 171 `without_global` 同构，全局 tier 冒充面由
  `test_none_global_dir_skips_global_tier`/`test_none_global_dir_untrusted_collects_nothing` 钉死。）
- 既有行为零变化：`test_redaction_output_consistent`、deepseek 全部重试/熔断测试
  （`test_429_exponential_backoff` 等 4 项）不回归。

## 边界

### 允许修改
- crates/shadow-config/src/lib.rs（手写 Debug + 测试）
- crates/shadow-provider/src/backoff.rs（自 deepseek/backoff.rs 提升，语义零变化）
- crates/shadow-provider/src/deepseek/mod.rs（引用路径跟随 + 测试迁移按需）
- crates/shadow-provider/src/openai/mod.rs（重试/熔断/effort 映射 + 测试）
- crates/shadow-cli/src/lib.rs（reload 基线持久化 + 信任门传参 + 测试）
- crates/shadow-cli/tests/cli.rs（集成测试）

### 禁止做
- 不改 backoff/circuit 常数语义（HLD §7.8：max_retries=3、500ms×2±20% 抖动、熔断阈值）
- 不改 DeepSeek 适配器任何可观察行为（回归测试钉死）
- 不改 `redacted_json`/`Display` 既有输出形状（Debug 向其对齐，不是反向）
- 不把重载指纹写进 shadow.toml 或任何 034 冻结的配置 schema（状态文件独立）
- 不在 OpenAI 路径引入 Responses API（PRD §1.3 红线，永久）
- 不改 `SkillLoader` 全局 tier 发现语义（仅构造签名 Option 化与调用点传参修正，2026-09-01 原地修订解禁）

## 完成条件

### Rule: debug-redaction — 任何格式化路径不泄漏明文密钥

场景: Config Debug 输出不含明文 api_key（critical）
  标签: critical
  测试:
    过滤: test_config_debug_redacts_api_key
    层级: 单元
  假设 合并后的 Config 含 `provider.deepseek.api_key = "sk-secret-value"`
  当 `format!("{config:?}")`
  那么 输出不含 `sk-secret-value`（安全键以 redaction 标记呈现）

场景: ConfigLoader Debug 输出不含明文 api_key（负例）
  测试:
    过滤: test_config_loader_debug_redacts_api_key
    层级: 单元
  假设 global/project 层含 api_key
  当 `format!("{loader:?}")`
  那么 输出不含明文密钥（层内原始表同样脱敏）

场景: 既有脱敏输出不回归（负例）
  测试:
    过滤: test_redaction_output_consistent
    层级: 单元
  当 既有脱敏一致性用例运行
  那么 通过（Display/redacted_json 形状零变化）

### Rule: openai-reliability — 可靠性常数与 DeepSeek 对称

场景: 429 触发指数退避重试后成功（critical）
  标签: critical
  测试:
    过滤: test_openai_429_retries_with_backoff
    层级: 单元
  假设 mock 端点前两次回 429、第三次回 200 流
  当 `stream_chat` 执行
  那么 重试后成功返回流（单发即败的缺陷消除）

场景: 持续 5xx 打开熔断器（负例）
  测试:
    过滤: test_openai_circuit_breaker_opens_on_sustained_5xx
    层级: 单元
  假设 本地 stub HTTP 端点（进程内 TcpListener fixture）持续回 503
  当 连续 `stream_chat` 超过熔断阈值
  那么 熔断器打开、后续调用快速失败（不再每 turn 全额打挂端点）

场景: 401 不重试不开闸、404 不开闸（负例，对齐 DeepSeek 纪律）
  测试:
    过滤: test_openai_auth_and_404_do_not_trip_circuit
    层级: 单元
  假设 mock 端点分别回 401 与 404
  当 `stream_chat` 执行
  那么 401 立即 Auth 错误（零重试）、404 不开闸（配置类错误不污染熔断状态）

场景: effort=max 映射表饱和到合法档位不再 400（负例）
  测试:
    过滤: test_openai_effort_max_maps_to_high
    层级: 单元
  当 `EffortLevel::Max.reasoning_effort()` 求值（映射表
  `{Low→low, Medium→medium, High→high, Max→high}`）
  那么 返回 `high`（wire 值恒为 OpenAI 合法档位，`FromStr` 仍接受 `max`）

场景: DeepSeek 重试行为不回归（负例）
  测试:
    过滤: test_429_exponential_backoff
    层级: 单元
  当 DeepSeek 既有重试套件运行（`src/backoff.rs` 单源提升后）
  那么 `test_429_exponential_backoff`、`test_max_retries_one_allows_one_retry`、
  `test_404_does_not_trip_circuit_breaker`、`test_auth_error_does_not_open_circuit` 全通过
  并且 `ExponentialBackoff`/`CircuitBreaker` 自同一单源（无 per-adapter 拷贝）

### Rule: reload-baseline — 变更报告对照持久化基线

场景: 修技能后 reload 报告真实 diff（critical）
  标签: critical
  测试:
    过滤: test_reload_diff_against_persisted_snapshot
    层级: 集成
  假设 首次 `reload` 建立基线后，修改一个 SKILL.md 并新增一个技能目录
  当 再次执行 `reload_cmd`
  那么 报告含 1 modified + 1 added，且 `prefix_rebuild` 预警按变更性质触发

场景: 首跑无基线记全部 added（负例）
  测试:
    过滤: test_reload_first_run_reports_all_added
    层级: 集成
  假设 状态文件不存在且磁盘已有 2 个技能
  当 首次 `reload_cmd`
  那么 报告 2 added（空基线语义，不是 0/0/0 空转）

### Rule: skills-trust-gate — 信任门在调用点真实消费

场景: 未受信项目不发现项目 tier 技能（critical）
  标签: critical
  测试:
    过滤: test_reload_untrusted_project_skills_not_discovered
    层级: 集成
  假设 项目目录含 `.shadow/skills/x/SKILL.md` 且 `projectTrust` 为 false
  当 CLI 侧技能发现执行
  那么 项目 tier 技能不被发现（信任门生效；全局 tier 语义不变）

场景: 受信项目项目 tier 技能正常（负例）
  测试:
    过滤: test_reload_trusted_project_skills_discovered
    层级: 集成
  假设 同目录但 `projectTrust` 为 true
  当 技能发现执行
  那么 项目 tier 技能正常进入清单（既有受信语义不回归）
