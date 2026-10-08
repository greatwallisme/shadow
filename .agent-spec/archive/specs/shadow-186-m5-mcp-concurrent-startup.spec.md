spec: task
name: "shadow-186-m5-mcp-concurrent-startup"
inherits: project
tags: [performance, mcp, startup, done]
depends:
  - shadow-161-m4-mcp-production-wiring
  - shadow-183-tui-mcp-completion
estimate: 1d
---

## 意图

启动实测（2026-09-07，release ee42c04）：完整配置（双 npx MCP）启动到可交互
4.7~4.8s，无 MCP 基线 0.49s——MCP 接线独占 88%。两个根因：`wire_mcp_servers_with_reports`
（shadow-mcp wiring.rs）对 server 逐个 for-await 串行握手（2×npx 成本相加）；且接线发生在
`build_agent` 内、`run_tui` 首帧之前（interactive.rs:337），MCP 冷启动整体阻塞终端出现。
本合约把 MCP 接线并发化（限流 4），并把 interactive 入口的首帧与 MCP 接线解耦——TUI 先行
渲染可交互，MCP 握手移入后台任务，工具迟到注册进 registry 并在 timeline 可见。对齐 codex
启动形态（codex 连接层 join_set 后台接线 + 渐进 McpStartupUpdateEvent 事件），
CPU 保护取限流而非 codex 的无上限 join（实测 8 核 10 server：无上限 97% / 限流 4 66% /
串行 41%）。

## 已定决策

- 并发上限 `MCP_CONNECT_CONCURRENCY = 4`：`tokio::sync::Semaphore` 许可制，固定常量，
  不加配置键（实测数据定夺：限流 4 峰值 66%，无上限 97%，串行 41% 且最慢）。
- 注册序 = 声明序：并发只作用于「握手」（spawn+initialize+list_tools），注册
  （`register_mcp_tools`）按配置声明顺序归位——005 的 schema 字节序（key 序由插入序定）
  与 183 的报告序不得因并发完成序漂移。
- interactive 后台化边界：`build_agent` 不再 await MCP 接线，返回一个携带
  `JoinHandle`/接收通道的后台接线任务；事件循环新增一条 wiring 臂消费「就绪 server」，
  在循环内完成注册、`toolset_changed_rebuild`（合约 062 既有通道，`&self` 可从共享路径
  调用）与 timeline 提示。注册与 prompt 重建必须在事件循环臂内做，不在后台任务里做
  （TUI 只渲染不决策；`&mut agent` 归属事件循环）。
- run/rpc/serve 语义不变：三入口保持 await 全部就绪（一次性执行模式，工具表必须先于
  首请求完整），自动吃到并发化收益（串行和 → max）。
- 迟到注册的缓存纪律：迟到注册后调用 `toolset_changed_rebuild` 重建系统提示词并清
  `schema_memo`（下回合请求重读工具表）；若首个用户回合在 MCP 就绪前发出，该回合工具表
  不含 MCP 工具（模型看不到），就绪后的下一回合自然补上——不加等待门槛。
- timeline 提示形态：每 server 一条 notice，`mcp <name> ready (N tools)`；失败
  `mcp <name> failed: <kind>`（沿用 183 的 warning 分类字符串）。
- `ToolRegistry` 内建可变性：`tools`/`extension_tiers` 改 `RwLock` 包裹（或等价内锁
  结构），`get` 改返回 `Option<Arc<dyn Tool>>`，`schema()`/`names()` 读锁遍历。既有
  13 处 `.get()` 调用面随签名迁移。注册路径仍走 `register_extension`（077 冲突守卫
  语义不变）。
  （[186 修订 2026-10-06 批4b N-3 归真] 注册路径现走 `register_extension_replacing`
  （V-3 收编）：同名仲裁由 registry 层 tier 决策——内建/MCP 按 tier 拒绝并具名、
  严格更低在位者替换并双侧溯源；077 冲突守卫语义由该面承载，`register_extension`
  旧名退役）
- `wire_mcp_into_registry` 签名拆分（`test_guard_wire_mcp_split_single_source`
  守卫）：拆出「解析声明 + 生成握手 future 列表」与「消费报告并注册」两段，
  interactive 用分段形态，run/rpc/serve 用等价聚合形态（内部同一实现，两入口
  不得漂移出双源）。
- npx 文档建议：`shadow.toml.example` 的 MCP 段注释加一行「省去 `@latest` 后缀可避免
  每次启动强制查询 npm registry（实测 2~3s）；固定版本启动最快」（镜像守卫
  test_shadow_toml_example_is_byte_mirror_of_sample 自动同步）。

2026-09-07 评审修订（14 findings 全修复，原地修订留痕）：

- `mcp add` CLI 形态修订：stdio 命令不再用 `--command` 选项（clap 规定
  trailing_var_arg 只能用于最后一个位置参数，选项写法在 debug build 解析即 panic、
  release 下静默错解），改为 `--` 分隔的末尾位置参数
  `shadow mcp add <name> [--env K=V]... -- <argv...>`（docker/cargo 惯例，`--` 后
  一切原样收进 argv 含 `-` 开头参数）；`shadow-contract` 的 CLI 冻结面描述同步。
- `mcp` 家族入口运行形态：dispatch 已在 `#[tokio::main]` runtime 内，`mcp_cmd` 改为
  async 直接 await，禁止自建 `Runtime::new()+block_on`（嵌套建 runtime 在 runtime
  线程上必 panic，add/refresh/list/remove 四动作全部不可用）。
- 声明写入单源化：`write_declaration` 禁止手拼 TOML 字符串（env 元素引号不包整元素
  产出非法 TOML、name/argv 含引号或点号时坏文件），改经 `toml` 序列化器生成 section；
  重复声明检查前移到握手之前（避免握手成功后才发现重复、留下孤儿目录条目），且已存在
  配置文件解析失败时拒绝追加（不往坏文件上叠写）。
- `mcp add` 握手失败必须打印失败原因（warning kind + message 到 stderr）再退出码 1，
  静默退出为违例（场景 test_mcp_add_failure_keeps_declaration_out 的「报告传输类
  错误」断言落地）。
- 目录缓存存储三修：条目文件按声明指纹寻址（`<fingerprint>.json`，真·fingerprint
  addressed——按名字 ASCII 清洗寻址在 `a/b` 与 `a_b` 上碰撞互相覆盖）；写盘走
  tmp+rename 原子替换（对齐 reload baseline 纪律，崩溃不留半截 JSON）；握手成功但
  工具表为空时删除旧条目而非短路（server 升级后合法空表时旧工具不得经目录复活，
  目录是派生缓存必须可被新握手结果收敛）。`list` 面改为读目录摘要（server 名+工具数），
  不再按文件名 stem 反推。
- interactive 警告通道分流：wiring 警告（kind/message 明细）在 run/rpc/serve 聚合面
  保持 stderr 输出；interactive 事件循环臂内一律走 timeline notice 通道，禁止在
  alternate screen + raw mode 内 `err_out` 直写 stderr（本仓 phantom-row 纪律，
  persist_turn_tail 先例）。
- 握手排队计入连接预算：`handshake_all` 的 Semaphore 许可等待与握手共用
  `connect_timeout` 总预算（从排队开始计时；纯握手超时仍由内层超时先行报出更精确
  的文本）——限流 4 下第 5 台之后的等待不再无上界，尾部 server 最坏在
  `connect_timeout` 内得到确定结果（成功或 budget 超时）。
- 全命中落地零重建分流：wiring 臂仅当存在非 reserved 的新注册（目录 miss 的 server
  真实进表）时执行 `toolset_changed_rebuild` 与补全表重建；目录全命中的会话前缀字节
  未变，schema memo 保持有效，落地零重建。
- wiring 臂装配快照安全降级：`layers` 取值从 `expect` 改为 if-let 降级（装配层尚未
  填充时跳过重建并给出 notice），消除对「装配总在循环前完成」这一隐式约定的 panic
  依赖。
- `/mcp` 面板 connecting 中间态：wiring 未落地且声明非空时面板显示 connecting 提示
  （声明数），不再以空 reports 显示误导性的「no MCP servers connected」；落地后恢复
  原面板形态。
- 目录测试串行化形态：依赖 HOME 交换的目录集成测试改为同步 `#[test]` +
  `Runtime::block_on`，锁覆盖整个阻塞窗口（async 测试在首个 await 前取又立即放锁的
  形态对 set_var 全局态无保护，是活的 flake 源）。
- 结构守卫真实化：`test_guard_mcp_registration_runs_in_event_loop_arm` 的切分 needle
  必须与源码真实文本匹配（当前 needle `IdleWake::McpWiring => {` 与真实
  `IdleWake::McpWiring(joined) => {` 不匹配，rsplit 无命中返回整串致守卫恒真）；
  守卫对 needle 缺失必须 fail 而非退化为全文件扫描。守卫形态纪律：needle 命中为 0
  时 panic（结构守卫以「真实切出目标区段」为前提，失配即测试缺陷）。
- `mcp refresh` 错误语义分流：`refresh <name>` 的「no such declared server」仅表示
  该名字不在声明中；声明级解析失败（单个坏 section）不得整体吞掉其余健康 server 的
  刷新——逐台刷新、失败逐台报告，整体报错仅限配置不可加载。

<!-- lint-ack: decision-coverage — 目录测试串行化与结构守卫真实化为测试基建决策，其验证面即守卫测试自身（场景 test_guard_mcp_registration_runs_in_event_loop_arm），不另设产品行为场景 -->

2026-09-27 审核修订（doc/review/shadow-mcp.md MC-2/3/8/9/10，原地修订留痕）：

- 握手后核对落地（MC-2）：「post-handshake verification」由纸面声明变为真实
  机制——reserved 落地时以名字集合对比本次 `tools/list` 广告面与目录条目；
  不一致（服务器自身升级，同声明不同工具）= 目录陈旧面，该 server 放弃
  reserved 语义按迟到注册重建：shadow-core 注册表新增受限扩展层卸载面（仅
  扩展层可卸载、内建拒动，仅接线落地路径消费），陈旧 reserved 槽卸载后按
  本次广告面重注册，目录条目照常刷新；wiring 臂对该 server 强制
  `toolset_changed_rebuild`（前缀变化=用户可见纠正，非静默保留错表）并出
  timeline notice 点名工具集变化；一致=既有全命中零重建分流不变。
  报告面携增量标记（`McpServerReport` 增 `toolset_changed` 字段）使 wiring
  臂可判定，183 报告形状决策随迁修订
- 声明指纹稳定化（MC-9）：`DefaultHasher` 退役（std 明示算法不保证跨版本
  稳定，工具链升级会使目录整体失效降级），指纹改稳定哈希（SHA-256 截断
  16 hex，跨工具链稳定）；golden 指纹守卫钉死固定声明的指纹值——换哈希
  方案必须自觉破 golden 并修订本决策
- 目录孤儿回收（MC-10）：`store` 成功写入后回收同一 server 名下异指纹旧
  条目（声明变更后旧指纹文件不再单调累积）；`remove` 既有手动面不变
- 排队预算单一 deadline（MC-3 实现归真）：既有决策「Semaphore 许可等待与
  握手共用 `connect_timeout` 总预算（从排队开始计时）」的实现从两段独立
  timeout 收敛为单一 deadline 包裹（许可等待+握手同窗），尾部 server 最坏
  在 1×预算内得到确定结果；守卫上界收紧至能区分 1×与 2×（≤1.5×预算）
- 家目录解析单源下沉（MC-8）：`shadow-protocol` 新增家目录解析单源
  （unix `$HOME` / windows `%USERPROFILE%` + 空值过滤），`shadow-mcp` 的
  `catalog_dir` 与 `shadow-config` 的全局路径单源共同消费（161 的
  config←mcp 禁令不破坏——两者都向下依赖 protocol）；本地重定义由结构
  守卫封死（对齐 086/087 守卫写法）

2026-09-28 评审修复（/code-review 复审 6c96d1d findings，原地修订留痕）：

- 握手后核对基准收严（MC-2 复审）：对比两侧改为「落地集合 + 定义字节」——
  fresh 侧先过 T0 同门（名形门 + 注册表只读判定面
  `ToolRegistry::extension_would_land`，镜像 `register_extension_replacing`
  的写判定序：空槽=落、内建=拒、严格高层=接管、同/低层=拒），恒不可落地名
  （撞内建/同层撞名/非法名形）不参与对比——否则稳定服务器每次会话被误判
  changed、白拆白装重建+假 notice，且集合永不收敛；同侧再比
  description/input_schema 字节，同名重定义（同声明下服务器升级的漏网面）
  同样判 changed 重建，会话表不吃整场陈旧定义字节；重复名首见者胜（与 T0
  注册序一致）
- toolset_changed notice 诚实化：notice 只在重建真实发生的臂内发出
  （defensive deferred 臂已有「rebuild skipped」，不再同屏出现互相否定的
  「table rebuilt」而陈旧表原样保留）；notice 文本与点名收敛 interactive
  单源 helper（shape 测试同源消费，下方 2026-09-27 场景的 timeline notice
  子句由此获得测试见证）
- 排队守卫绝对余量去抖（MC-3 守卫）：预算 500ms→1s（1.5× 比率不变，守卫
  上界 750ms→1.5s），满载 spawn/sched 抖动不再偶发打红（同 90277c6/6c96d1d
  留档的满载抖动形态；产品单一 deadline 语义零变化）
- 家目录单源 sweep（MC-8 复审）：instructions `platform_global_dir` 与 cli
  `global_skills_dir` 同车迁入 `platform::home_dir()`（零行为变化）；
  shadow-config 两个全局路径面的 `#[cfg]` 双胞胎随单源收敛为单函数（平台
  分派已在单源内完成）；ssh known_hosts 基座为 contract 120 钉定回退链
  （`HOME`→`USERPROFILE`）的记档例外（`~/.ssh` 域非 `.shadow` 域），仅补
  空值过滤（空 `HOME` 曾解析出 CWD 相对路径=仓库可种植面冒答 host-key
  校验）；跨 crate 结构守卫
  `no_local_home_reads_outside_the_single_source` 全 workspace src 扫描
  封口（例外两处显式在白名单）
- 目录 store identical-bytes 快速面：盘上条目字节一致时跳过原子写与孤儿
  扫盘（全命中常态路径不再每会话每台白付一次 fsync 写 + 全目录扫盘）；
  `remove` 与孤儿回收共享同一同名条目谓词循环；指纹 hex 收敛一行
  `format!` 拼写（golden 值不变）

## 边界

### 允许修改

- crates/shadow-mcp/src/wiring.rs（并发化 + 报告分段）
- crates/shadow-mcp/src/lib.rs（导出面）
- crates/shadow-core/src/tools/mod.rs（ToolRegistry 内建可变性）
- crates/shadow-core/src/agent/mod.rs（`get` 迁移的调用面；不改 loop 语义）
- crates/shadow-cli/src/interactive.rs（后台接线任务 + 事件循环 wiring 臂）
- crates/shadow-cli/src/run.rs（`wire_mcp_into_registry` 分段 + 聚合形态）
- crates/shadow-cli/src/rpc.rs、crates/shadow-cli/src/serve.rs（调用点随迁）
- crates/shadow-cli/src/mcp_cmd.rs（mcp 子命令实现）
- crates/shadow-cli/src/lib.rs（McpAction clap 形态与 dispatch 接线）
- crates/shadow-cli/tests/invariant_guards.rs、crates/shadow-cli/tests/cli_contract.rs（守卫与冻结面测试随迁）
- crates/shadow-contract/src/cli.rs（`mcp` 命令冻结面描述随 `--` 形态同步）
- crates/shadow-mcp/src/catalog.rs（目录缓存：指纹寻址 + 原子写 + 空表收敛；
  [2026-09-27 修订 MC-8/9/10] 家目录单源消费 + 稳定指纹 + 孤儿回收）
- crates/shadow-mcp/tests/wiring.rs（目录集成测试形态与新增场景）
- crates/shadow-protocol/src/**（[2026-09-27 修订 MC-8] 家目录解析单源新模块）
- crates/shadow-mcp/Cargo.toml（[2026-09-27 修订 MC-9] sha2 依赖，workspace root 同步；
  [2026-09-27 修订 MC-12] webpki-roots 退役）
- crates/shadow-config/src/lib.rs（[2026-09-27 修订 MC-8] 全局路径单源改消费 protocol 单源）
- crates/shadow-mcp/src/bin/mock_server.rs（测试替身开关随新增场景扩展）
<!-- lint-ack: boundary-entry-point — shadow-contract/cli.rs 是冻结面载体非独立可测入口（其验证即 cli_contract 回归），mock_server 是测试替身载体非被测入口 -->
<!-- lint-ack: verification-metadata-suggestion — 排队预算场景已带 层级:集成 + 替身: mock stdio（限流排队语义由 mock 计算验证）；「预算」措辞触发启发式残留 -->
- crates/shadow-core/src/memory/mod.rs、crates/shadow-core/src/prompt/mod.rs、crates/shadow-core/src/subagent/**、crates/shadow-core/src/tooling/mod.rs、crates/shadow-core/src/tools/orchestrator.rs（`get` 迁移的既有调用面随迁）
- shadow.toml.example（MCP 段注释）
- specs/shadow-186-m5-mcp-concurrent-startup.spec.md（本合约）
- 受影响合约的原地修订：012（接线语义）、161（装配序）、183（报告时机）、005（schema
  时机措辞）、062（迟到工具集通道先例措辞）——修订须在「已定决策」段留痕

- remove/add 卫生两修（2026-10-05 批3c修订，第三方复审 cli NEW-3/NEW-4，用户定夺=remove 实现声明剥离）：
  (1) NEW-3 `shadow mcp remove` 对称 `add` 的 write_declaration——同时从项目层配置文件剥离该
  server 声明（默认项目层；声明不在项目层而在 global 层时保留并提示位置），目录条目与声明同删，
  「先 remove 再 add」提示语成为真闭环；
  (2) NEW-4 `mcp add --env KEY`（缺 `=`）不再静默丢弃——stderr 警告点名被弃条目，其余合法
  env 条目照常生效

### 禁止做

- 禁止给并发上限加配置键（`[mcp] max_concurrent_connect` 等）——定夺为固定常量。
- 禁止把注册/prompt 重建/timeline 提示放进后台任务（决策归属事件循环臂）。
- 禁止在 MCP 未就绪时阻塞用户输入或等待门槛（无 grace、无 pending 态机）。
- 禁止修改 077 冲突守卫语义（`register_extension` 的跳过逻辑）与 164 层级仲裁。
- 禁止改动 run/rpc/serve 的「首请求前工具表完整」语义。
- 禁止引入 dormant/required 分级与工具目录缓存（排除范围，理由见下）。
- 禁止在 interactive 事件循环内 `err_out` 直写 stderr（alternate screen phantom-row
  纪律；wiring 警告走 timeline notice）。
- 禁止在 dispatch 的 async 上下文内自建 tokio Runtime（`mcp_cmd` 改 async 直接 await）。
- 禁止手拼 TOML 生成配置 section（`write_declaration` 经 toml 序列化单源）。
- 禁止按 server 名清洗寻址目录条目（条目按声明指纹寻址，防碰撞覆盖）。

## 排除范围

- dormant/required 分级与 1s grace：shadow 配置面无 required 概念，限流已解 CPU 峰值，
  迟到注册已解可用性；若将来出 daemon/长驻形态再立项。
- 工具目录进程级缓存（codex `tool_catalog_cache` LRU 32/30min）：shadow 一会话一进程，
  冷进程缓存恒空，无收益。
- npx 本身慢的根治（registry 网络往返）：文档建议已覆盖，不劫持 npx 行为。
- 键盘探测/终端初始化优化：实测有界（≤100ms），非瓶颈。
- 会话内 MCP 热重载（`/mcp reload` 类）：另一独立特性。

## 完成条件

### 规则: concurrent-handshake — 并发握手限流 4 且注册序不漂移

场景: 多 server 并发握手且注册序保持声明序
  测试:
    过滤: test_wire_mcp_servers_concurrent_declaration_order
    层级: 集成
  假设 三个 mock stdio server 声明为 s1、s2、s3 且 s2 握手慢于 s1、s3
  当 并发接线完成
  那么 registry 中 s1、s2、s3 的工具注册序与声明序一致
  并且 报告列表的 server 顺序与声明序一致

场景: 并发上限为 4（第五个 server 等待许可）
  测试:
    过滤: test_mcp_connect_semaphore_caps_concurrency
    层级: 集成
  假设 五个 mock server 同时开始握手
  当 握手进行中
  那么 任意时刻同时在握手的 server 数不超过 4
  并且 全部五个最终完成握手

场景: 单 server 失败不阻塞其它 server（并发下逐个降级）
  测试:
    过滤: test_concurrent_wiring_degrades_failed_server_only
    层级: 集成
  假设 三个 mock server 其中 s2 启动即失败
  当 并发接线完成
  那么 s1 与 s3 的工具注册成功
  并且 s2 出现在 failed 列表且不产生报告

场景: 握手排队计入连接预算
  测试:
    过滤: test_handshake_queue_wait_bounded_by_connect_budget
    层级: 集成
    替身: mock stdio MCP server（握手延迟与排队位可编程）
  假设 五台 server 声明（限流 4）且第 5 台在最坏排队位
  当 全部握手执行
  那么 第 5 台在 connect_timeout 预算内得到确定结果（成功或超时）
  并且 纯握手超时先行报出时错误文本仍含更精确的握手超时描述
  并且 第 5 台总耗时不超过 1.5 倍 connect_timeout（单一 deadline，区分 1 倍与 2 倍，2026-09-27 修订）

场景: remove 剥离项目层声明
  测试:
    过滤: test_mcp_remove_strips_project_declaration
    层级: 集成
  假设 add 已把 server 声明写入项目层 shadow.toml
  当 `shadow mcp remove <name>` 执行
  那么 目录条目与声明同删且再次 add 成功（声明在 global 层时保留并提示）

场景: add env 缺等号警告
  测试:
    过滤: test_mcp_add_env_missing_equals_warns
    层级: 集成
  假设 `--env` 携带 `KEY`（无 `=`）与 `K2=V2`
  当 add 执行
  那么 stderr 警告点名 `KEY` 被弃且 `K2=V2` 照常生效

### 规则: interactive-first-frame — interactive 首帧不等 MCP

场景: 首帧先于 MCP 就绪渲染
  测试:
    过滤: test_interactive_first_frame_precedes_mcp_ready
    层级: 集成
    替身: mock stdio MCP server（握手延迟可编程）
  假设 一个握手需 500ms 的 mock server 已声明
  当 interactive 会话启动
  那么 首帧（提示符可交互）在 MCP 握手完成前渲染
  并且 首帧耗时与无 MCP 基线的差小于 200ms

场景: 就绪 server 迟到注册并提示
  测试:
    过滤: test_late_mcp_registration_notice_and_toolset_rebuild
    层级: 单元
  假设 MCP 握手在首帧后完成
  当 wiring 臂消费就绪报告
  那么 该 server 工具进入 registry 且下一请求工具表包含它们
  并且 timeline 出现 mcp `<name>` ready (N tools) 通知
  并且 系统提示词经 toolset_changed_rebuild 重建（schema 缓存被清）

场景: 首回合抢在 MCP 就绪前发出
  测试:
    过滤: test_first_turn_without_mcp_tools_still_completes
    层级: 单元
  假设 用户在 MCP 就绪前提交首回合
  当 该回合执行
  那么 回合正常完成且不因工具缺席报错
  并且 就绪后的下一回合工具表包含 MCP 工具

场景: 后台接线失败在 timeline 可见
  测试:
    过滤: test_background_mcp_failure_lands_on_timeline
    层级: 单元
  假设 声明的 server 握手即失败
  当 wiring 臂消费失败报告
  那么 timeline 出现 mcp `<name>` failed 通知
  并且 会话不中断、后续回合可继续提交
  并且 失败明细不经 stderr 直写（alternate screen phantom-row 纪律）

场景: 全命中落地零重建
  测试:
    过滤: test_catalog_all_hit_landing_skips_rebuild
    层级: 单元
  假设 全部声明 server 目录命中（工具 T0 已在表）
  当 wiring 臂消费握手结果
  那么 schema memo 保持有效（不发生 toolset_changed_rebuild）
  并且 timeline 无 ready 通知

场景: 部分命中只对真实新注册重建
  测试:
    过滤: test_partial_catalog_hit_rebuilds_only_on_new_registration
    层级: 单元
  假设 两台声明 server 一台目录命中一台 miss 且握手成功
  当 wiring 臂消费握手结果
  那么 miss server 工具经注册进表且发生一次 toolset_changed_rebuild
  并且 timeline 仅对 miss server 出现 ready 通知

场景: wiring 臂在装配层未就绪时安全降级
  测试:
    过滤: test_wiring_arm_degrades_when_layers_unfilled
    层级: 单元
  假设 wiring 臂触发时装配层快照尚未填充
  当 臂体执行
  那么 跳过 prompt 重建且 timeline 出现说明性 notice
  并且 不 panic、事件循环继续

场景: /mcp 面板在 wiring 未落地时显示连接中状态
  测试:
    过滤: test_mcp_panel_shows_connecting_before_landing
    层级: 单元
  假设 声明了两台 server 且握手未完成
  当 首帧后落地前执行 /mcp
  那么 面板显示 connecting 提示（含声明数）
  并且 不显示 no MCP servers connected（误导性空态）

### 规则: entry-semantic-parity — run/rpc/serve 语义不变

场景: run 入口等待全部 MCP 就绪后再首请求
  测试:
    过滤: test_run_entry_awaits_all_mcp_before_first_request
    层级: 集成
  假设 两个 mock server 声明且握手需数百毫秒
  当 run 一次性执行
  那么 首请求的工具表已包含全部 MCP 工具

场景: rpc 与 serve 入口语义与 run 一致
  测试:
    包: shadow-cli
    过滤: test_rpc_serve_entries_await_mcp_semantics
    层级: 集成
  假设 rpc 与 serve 的装配路径声明了 mock server
  当 各自完成装配
  那么 两入口的 registry 工具表在首个请求处理前完整

### 规则: registry-internal-mutability — ToolRegistry 内建可变性

场景: 共享 Arc 下迟到注册可见
  测试:
    过滤: test_registry_late_registration_visible_through_shared_arc
    层级: 单元
  假设 ToolRegistry 已包装进 Arc 并被多方共享
  当 通过内部写锁注册新工具
  那么 所有共享方立即可 get 到该工具
  并且 schema 序保持注册序

场景: 既有 get 调用面迁移后行为等价
  测试:
    过滤: test_registry_get_migration_equivalence
    层级: 单元
  假设 registry 含内建与扩展工具
  当 调用迁移后的 get
  那么 返回 Option<Arc<dyn Tool>> 且查找语义与迁移前一致

### 规则: doc-npx-suggestion — npx 文档建议

场景: 样例模板含 @latest 建议
  测试:
    过滤: test_example_mcp_section_advises_against_latest
    层级: 单元
  假设 模板样例含 MCP server 声明段
  当 读取 shadow.toml.example 的 MCP 段
  那么 注释包含 @latest 后缀与 registry 查询成本提示
  并且 字节镜像守卫 test_shadow_toml_example_is_byte_mirror_of_sample 通过

场景: 分段与聚合接线形态同源
  测试:
    过滤: test_guard_wire_mcp_split_single_source
    层级: 集成
  假设 run.rs 同时存在 interactive 分段形态与 run/rpc/serve 聚合形态的 wire_mcp_into_registry 调用
  当 扫描两形态的调用链
  那么 两者消费同一握手与注册实现
  并且 聚合形态按声明序注册（与分段形态零漂移）

### 规则: catalog-cache — 磁盘目录缓存与 T0 完整表

场景: 目录命中时首请求工具表完整且无通知
  测试:
    过滤: test_catalog_hit_full_table_at_t0_and_silent_landing
    层级: 集成
  假设 一个 server 的目录缓存已存在且指纹匹配
  当 interactive 会话启动并立即检查 registry
  那么 该 server 的工具已在 registry 中（占位形态）
  并且 首请求的 wire 工具表包含它们（前缀从 T0 完整）
  并且 握手落地后 schema 字节零变化且 timeline 无 ready 通知

场景: 占位工具在握手前调用返回不可达
  测试:
    过滤: test_reserved_tool_reports_unreachable_before_landing
    层级: 集成
  假设 占位工具已注册但握手尚未完成
  当 调用该工具
  那么 返回 server 不可达执行错误（非 panic）
  并且 错误文本含 server 名与 handshake 字样

场景: 指纹失效降级为迟到注册
  测试:
    过滤: test_fingerprint_mismatch_degrades_to_late_landing
    层级: 集成
  假设 目录缓存存在但声明指纹已变化（配置被编辑）
  当 会话启动
  那么 目录不被读取（registry 无该 server 工具）
  并且 握手成功后经迟到注册路径进表（schema_memo 被清）
  并且 新目录随握手落盘

场景: 握手失败保留表位
  测试:
    过滤: test_handshake_failure_keeps_catalog_tools_in_table
    层级: 单元
  假设 目录命中且工具已 T0 注册，但该 server 握手失败
  当 会话继续
  那么 该 server 工具仍在 wire 工具表中（前缀不变）
  并且 timeline 出现该 server 的 failed 通知

场景: 握手成功刷新目录条目
  测试:
    过滤: test_handshake_success_persists_catalog
    层级: 集成
  假设 一个 server 握手成功并列出工具
  当 接线完成
  那么 目录条目按声明指纹落盘
  并且 下次启动同指纹可读取

场景: 目录条目按声明指纹寻址且不因同名清洗碰撞
  测试:
    过滤: test_catalog_entries_fingerprint_addressed_no_collision
    层级: 集成
    替身: mock stdio MCP server
  假设 两个声明名清洗后同文件名（如 a/b 与 a_b）的 server 先后握手
  当 各自落盘目录条目
  那么 条目文件按声明指纹寻址（`<fingerprint>.json`），两个条目文件独立存在互不覆盖
  并且 各自 load 按声明指纹读回自己的工具集

场景: 空工具表握手收敛删除旧条目
  测试:
    过滤: test_empty_toolset_handshake_removes_stale_catalog
    层级: 集成
  假设 一个 server 的目录条目存在（旧工具非空）
  当 该 server 升级后握手成功且 tools/list 返回空表
  那么 旧目录条目被删除
  并且 下次启动不再经目录读到旧工具（降级迟到注册）

场景: 目录命中但服务器工具集已变时重建（2026-09-27 新增）
  测试:
    过滤: test_catalog_hit_with_changed_toolset_rebuilds
    层级: 集成
  假设 目录条目携工具集 [a, b] 且同声明指纹的服务器本次广告 [b, c]
  当 reserved 落地执行握手后核对
  那么 会话工具表为 [b, c]（陈旧 a 卸载、新增 c 注册）
  并且 发生 toolset_changed_rebuild（前缀变化=用户可见纠正）
  并且 timeline 出现点名该 server 工具集变化的 notice
  并且 目录条目刷新为 [b, c]
  [2026-09-28 评审修订] 对比基准=落地集合+定义字节（2026-09-27 决策行的
  「名字集合对比」由本修订接替）；notice 子句的文本单源与点名见证见
  下方工具集变化 notice 场景

场景: 不可落地工具名不触发每会话重建（2026-09-28 评审新增）
  测试:
    过滤: test_catalog_hit_with_unlandable_name_stays_put
    层级: 集成
  假设 目录条目携一个恒被 077 守卫拒绝的名（撞内建）与一个字节忠实的可落地工具
  当 reserved 落地执行握手后核对
  那么 判定为一致（toolset_changed=false，零重建零修正 notice）
  并且 reserved 槽原样保持连接、内建槽原样在位
  并且 不产生任何落地告警

场景: 同名工具定义漂移触发重建（2026-09-28 评审新增）
  测试:
    过滤: test_catalog_hit_with_drifted_definition_rebuilds
    层级: 集成
  假设 目录条目与本次广告的工具同名但 description 已漂移
  当 reserved 落地执行握手后核对
  那么 判定为 toolset_changed（会话表按新定义重建）
  并且 会话表内该工具的 description 不再是目录陈旧字节

场景: 工具集变化 notice 点名单源（2026-09-28 评审新增）
  测试:
    包: shadow-cli
    过滤: test_late_registration_notice_text_shape
    层级: 单元
  当 wiring 臂对 toolset_changed 报告渲染修正 notice
  那么 notice 文本由单源 helper 产出且逐台点名
  并且 仅 toolset_changed 服务器出现（一致落地零修正 notice）

场景: store 回收同名异指纹孤儿条目（2026-09-27 新增）
  测试:
    过滤: test_catalog_store_collects_orphan_fingerprints
    层级: 集成
  假设 同一 server 的声明编辑前后为两个指纹且旧指纹条目已在盘
  当 新指纹握手成功并 store
  那么 盘上仅存新指纹条目（旧指纹孤儿被回收）
  并且 list 面该 server 只出现一条

场景: 声明指纹 golden 稳定守卫（2026-09-27 新增）
  测试:
    过滤: test_catalog_fingerprint_golden_stable
    层级: 单元
  假设 固定声明（name/argv/env/url/trusted 全字面量）
  当 计算声明指纹
  那么 指纹等于 golden 常量（SHA-256 截断 16 hex；换哈希方案必须自觉破此守卫并修订决策）

### 规则: mcp-cli — 未启动预接线命令面

场景: add 握手成功后写配置与目录
  测试:
    过滤: test_mcp_add_handshakes_catalogs_then_writes
    层级: 集成
  假设 一个 mock stdio server 已就绪
  当 shadow mcp add <name> --env K=V -- <argv> 执行
  那么 目录条目按指纹落盘且声明写入配置层
  并且 写入的 shadow.toml 可被 ConfigLoader 原样解析（合法 TOML）
  并且 stdout 报告工具数量
  并且 下次会话启动 T0 即含该 server 工具

场景: add 握手失败则声明不落盘
  测试:
    过滤: test_mcp_add_failure_keeps_declaration_out
    层级: 集成
  假设 目标端口无监听
  当 shadow mcp add <name> --url <dead> 执行
  那么 退出码非 0 且配置层无该声明
  并且 stderr 报告传输类错误（含 kind 与 message，非静默退出）

场景: add 拒绝重复声明且在握手前发现
  测试:
    过滤: test_mcp_add_rejects_duplicate_before_handshake
    层级: 集成
  假设 配置层已有同名 [mcp.servers.<name>] 段
  当 shadow mcp add <name> ... 执行
  那么 以重复声明错误退出（退出码 2）
  并且 不发生握手、不产生目录条目

场景: add 写入的声明 env 元素为合法 TOML 字符串
  测试:
    过滤: test_mcp_add_declaration_env_toml_roundtrip
    层级: 集成
  假设 已声明环境变量对 "API_KEY=abc" 与可用目标 server
  当 add 命令带该 --env 对执行成功
  当 重新加载该配置文件
  那么 env 解析为 ["API_KEY=abc"]（整元素引号包裹）
  并且 不出现非法 TOML 解析错误

场景: refresh 重握手并刷新条目
  测试:
    过滤: test_mcp_refresh_rehandshakes_and_updates
    层级: 集成
  假设 一个已声明的 server 目录条目已过期
  当 shadow mcp refresh <name> 执行
  那么 条目按新握手结果重写
  并且 失败时删除条目（下会话降级迟到注册）

场景: refresh 未知名字报错但部分失败不吞掉健康 server
  测试:
    过滤: test_mcp_refresh_unknown_name_and_per_server_isolation
    层级: 集成
  假设 声明含 docs 与 web 两台且目录含未知名 ghost 的刷新请求
  当 shadow mcp refresh ghost 执行
  那么 报 no such declared server 且退出码 1
  当 shadow mcp refresh（全量）执行且 web 握手失败
  那么 docs 条目仍被刷新（健康 server 不被个别失败拖累）
  并且 web 报失败并删除其条目

场景: list 与 remove 维护目录
  测试:
    过滤: test_mcp_list_and_remove_faces
    层级: 集成
  假设 目录含若干条目
  当 shadow mcp list 执行
  那么 逐条报告 server 名与工具数
  当 shadow mcp remove <name> 执行
  那么 该条目删除且 list 不再显示

### 规则: regression-guards — 结构守卫

场景: 接线并发原语与上限守卫
  测试:
    过滤: test_guard_mcp_wiring_concurrency_limited
    层级: 集成
  假设 生产源码处于当前形态
  当 扫描 wiring.rs 的并发原语
  那么 存在 Semaphore 且常量值为 4
  并且 不存在逐 server 串行 await 的接线循环（分段聚合形态除外）

场景: 注册决策留在事件循环臂守卫
  测试:
    过滤: test_guard_mcp_registration_runs_in_event_loop_arm
    层级: 集成
  假设 interactive.rs 处于当前形态
  当 扫描后台任务与 wiring 臂
  那么 register_mcp_tools 与 toolset_changed_rebuild 的调用点位于事件循环 wiring 臂内
  并且 后台任务源码不含这两个调用

场景: 家目录解析单源守卫（2026-09-27 新增）
  测试:
    过滤: test_home_dir_resolution_single_source
    层级: 守卫
  假设 生产源码处于当前形态
  当 守卫扫描 shadow-mcp 非测试源码
  那么 不存在本地家目录解析（HOME/USERPROFILE 环境读取）
  并且 catalog_dir 消费 shadow-protocol 单源
