spec: capability
name: "shadow-flags"
tags: [capability]
satisfies: [REQ-SHADOW-026]
---

## 意图

实验性、未发布特性的两级门控系统（contract 024）。一级是构建期——`demo-buildtime`
Cargo feature 经 `#[cfg]` 死码消除，标记字面量只在 feature 开启时编入产物；二级是
运行期——`FlagState` 是会话变量开关，经 `/experimental` 命令（命令面接线在
shadow-commands + shadow-cli，contract 221）浏览与翻转。

三条铁律：

1. **旗标值走旁路表，永不进入请求字节**。翻转一个旗标不改变系统提示或前缀拼装
   （contract 005 latch 纪律），端到端守卫 `test_flag_flip_preserves_request_bytes`
   在 shadow-cli（contract 221）。024 修订已删除零消费者的 `cache_key`——其旧文档
   声称「core 用作缓存键身份」与事实不符，属纸面 API
2. **过期即移除**。过期旗标从可切换面（`active` 目录）移除、`set` 拒绝、读取面
   一律按 off 回报——`default=true` 的旗标过期后不得静默继续生效（可见性、可控性、
   有效值三面一致）
3. **翻转归因可诊断但有限界**。翻转台账保留最近 256 条（`CHANGES_CAP` 环形上界），
   记录旗标名、前后值与时间戳；配置种子（`[flags]` 表）写初值但不记台账
   （seed 非 operator flip）

`WIRED_FLAGS` 是已接线旗标的声明式台账（携 `FlagWiring` 生效层级）：名单外旗标
渲染时标注 `not yet wired`，装配期生效的旗标（`AtStartup`，当前唯一载体
`experimental_lua`）标注 `takes effect next session`，不夸大会话内效果。

测试时钟经私有 `from_overrides_report_at` 注入与墙钟解耦——2030 年过期行为由
`test_expired_seed_reports_default_at_clock` 确定性钉死，不再有到点必红的墙钟单测。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-flags/**：src/lib.rs、src/registry.rs、src/bin/flag_demo.rs、

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁让旗标值进入系统提示或请求前缀拼装（005 latch 纪律；端到端守卫在 shadow-cli contract 221，本 crate 不重复实现）
- 禁重引入 `FlagState::cache_key` 及其文档声称——024 修订已实证零消费者，属纸面 API
- 禁让过期旗标的 `default=true` 在读取面回退为默认值——过期是三面一致的移除 （目录隐藏、set 拒绝、读取 off），不是静默回落
- 禁把配置种子（`[flags]` 表初值）记进翻转归因台账——seed 非 operator flip， 记台账会挤占 256 条窗口并误读配置行为启动翻转
- 禁让 `set` 的值写入与台账推送分离在两个临界区——同一旗标并发翻转必须提交顺序 与台账顺序一致（NF-5），`changes` 锁永远第二个获取
- 禁在 `WIRED_FLAGS` 台账上登记目录外的旗标名——`test_wired_flags_in_catalogue` 钉死台账⊆目录；反向一致性（生产字面读点==台账、读点∈目录）由 shadow-cli 侧 源码扫描守卫，本 crate 不旁路自建
- 禁让 `FlagState` 直接持有命令分派或 TUI 渲染逻辑——命令面接线在 shadow-commands（内建壳）+ shadow-cli（`route_submit` 拦截与处理臂，contract 221）， 本 crate 只提供 `render` / `apply` 纯函数面
- 禁移除 `demo-buildtime` 构建期死码消除演示——contract 024 的构建期一级门控 由集成测试 `test_build_time_dead_code_elimination` 对编译产物断言

## 完成条件

### Rule: flag-lifecycle — 生命周期与构建期门控

场景: 运行期开关翻转 等 5 项见证
  标签: critical
  测试:
    过滤: test_runtime_flag_toggle
    过滤: test_build_time_dead_code_elimination
    过滤: test_expired_flag_removed
    过滤: test_expired_default_true_flag_reads_off
    过滤: test_invalid_flag_rejected
    过滤: test_invalid_flag_rejected_24
    层级: 单元
  假设 运行期开关翻转：一个默认关闭的旗标注册进目录；构建期死码消除：`demo-buildtime` Cargo feature 处于关闭态（workspace 默认构建形态）；过期旗标三面移除：一个过期日为昨天的旗标注册进目录；过期 default-true 旗标读取 off 而非默认值：一个 default=true 且已过期的旗标；未知旗标名 set 拒绝：目录只含旗标 beta-known
  当 运行期开关翻转：运行期 set 为 true 再 set 回 false；构建期死码消除：读取已编译的 `shadow-flag-demo` 二进制字节并运行之；过期旗标三面移除：检查 active 目录、尝试 set、读取 is_enabled；过期 default-true 旗标读取 off 而非默认值：检查 active 目录、尝试 set、读取 is_enabled；未知旗标名 set 拒绝：对 beta-nope 调用 set
  那么 以下各条同时成立：
    - 运行期开关翻转：两次 set 各返回新值，is_enabled 随翻转同步改变（开时 true、关时 false）， 默认值未被翻转污染
    - 构建期死码消除：产物内查无 `SHADOW_BUILD_TIME_DEMO_MARKER` 字面量（feature 关闭时 `#[cfg]` 死码消除生效）且运行输出为回退分支 marker: none
    - 过期旗标三面移除：目录为空（不可见）、set 返回 ExpiredFlag 错误（不可控）、is_enabled 报 false （有效值 off）——三面一致过期即移除
    - 过期 default-true 旗标读取 off 而非默认值：目录为空、set 拒绝、is_enabled 报 false 而非 true——若回退默认值则该旗标 永久生效却不可见不可关，三面一致原则禁绝此形态
    - 未知旗标名 set 拒绝：返回 UnknownFlag 错误且点名该名；读取面无错误臂（未知名静默报 false， 诊断职责在命令面与 config 门）

### Rule: flip-ledger — 翻转归因台账

场景: 翻转归因环形上界 等 4 项见证
  测试:
    过滤: test_changes_capped_ring
    过滤: test_same_value_sets_skip_the_ledger
    过滤: test_concurrent_same_flag_flips_keep_ledger_order_consistent
    过滤: test_toggle_recorded_from_in_lock
    层级: 单元
  假设 翻转归因环形上界：对同一旗标连续翻转 300 次（256 上界之上 44 次）；同值 set 不进台账：对旗标连续 266 次 set 为与当前值相同的值（256 窗口之上 10 次）；同旗标并发翻转台账与值序一致：4 线程各对同一旗标翻转 50 轮、值写入与台账推送共享一个临界区；from 在读锁内取不陈旧：旗标先 set 为 true
  当 翻转归因环形上界：读取翻转台账；同值 set 不进台账：读取翻转台账；同旗标并发翻转台账与值序一致：全部线程结束后读取台账；from 在读锁内取不陈旧：再 set 回 false
  那么 以下各条同时成立：
    - 翻转归因环形上界：恰保留最近 256 条、最旧在前、每条 from/to 正确链接（窗口首条 from 为 flip 43 的值、末条 to 为 flip 299 的值）
    - 同值 set 不进台账：台账为空——同值 set 非 flip， phantom 自翻转会挤占 256 窗口并驱逐真翻转； 随后一次真翻转正常记录且不被驱逐
    - 同旗标并发翻转台账与值序一致：保留窗口内每条 from 等于前一条 to（无 phantom 自翻转、无乱序）， 末条 to 等于当前提交值——值序与台账序不可分叉
    - from 在读锁内取不陈旧：第二条台账 from=true、to=false——from 在 values 写锁内读取， 永不记录翻转前的陈旧值

### Rule: experimental-command — /experimental 命令面

场景: render 列表与 apply 翻转全形态 等 5 项见证
  测试:
    过滤: test_experimental_command
    过滤: test_apply_confirmation_carries_wired_annotation
    过滤: test_wiring_note_arms_pinned
    过滤: test_wired_flags_in_catalogue
    过滤: test_toggle_near_expiry_effective_for_command_clock
    层级: 单元
  假设 render 列表与 apply 翻转全形态：内建目录（含 off/on/default 态旗标与零消费者旗标）；apply 确认携带接线标注：对零消费者旗标与装配期生效旗标各做一次 apply；接线标注三臂钉死：对装配期生效旗标与未知名各调 wiring_note；台账名单与目录一致性守卫：WIRED_FLAGS 台账登记全部已接线旗标名；临期翻转对命令时钟生效：旗标明日过期，翻转携带过期前 1 毫秒的命令时间戳
  当 render 列表与 apply 翻转全形态：render 列表、apply 翻转载配期生效旗标、apply 翻转零消费者旗标；台账名单与目录一致性守卫：与内建目录对照；临期翻转对命令时钟生效：以同一命令时钟 render
  那么 以下各条同时成立：
    - render 列表与 apply 翻转全形态：列表含全部目录旗标及 on/off 值、零消费者旗标标 not yet wired、 装配期生效旗标标 takes effect next session、usage 尾行同串；apply 确认 与 render 共享同一接线标注词汇（不夸大零消费者旗标的生效面）、翻转即时 落 is_enabled、重渲染反映新值
    - apply 确认携带接线标注：零消费者旗标确认报 on (not yet wired)，装配期生效旗标确认报 on (takes effect next session)——确认面与 render 面共用 wired_annotation， 裸名 on 不再误读为已生效
    - 接线标注三臂钉死：前者返回 takes effect next session 标注、后者返回空串——可达臂经 生产函数钉死，预留 Live 臂由穷尽匹配覆盖（无独立载体时不可被单测独立证伪）
    - 台账名单与目录一致性守卫：每个台账名都在目录内——旗标下线若遗留台账名则本测试变红， 不留死消费在账上
    - 临期翻转对命令时钟生效：翻转对该时钟生效、render 报 on——命令时间戳与 render 时钟一致， 不被稍后墙钟过期检查覆写

### Rule: config-seeding — 配置种子装配（contract 164）

场景: 覆写种子写初值不记台账 等 3 项见证
  测试:
    过滤: test_from_overrides_seeds_runtime_values
    过滤: test_from_overrides_report_names_refused_seeds
    过滤: test_expired_seed_reports_default_at_clock
    层级: 单元
  假设 覆写种子写初值不记台账：[flags] 表种子只含 experimental_lua=true；目录拒绝的种子具名诊断：种子名 definitely-not-a-flag 不在目录；过期种子对显式时钟报默认：种子 experimental_lua=true 且时钟拨到 2030 年 6 月（越过固定 2030 过期日）
  当 覆写种子写初值不记台账：以显式时钟构造 from_overrides_report_at；目录拒绝的种子具名诊断：经 from_overrides_report 构造；过期种子对显式时钟报默认：以该时钟构造并读取
  那么 以下各条同时成立：
    - 覆写种子写初值不记台账：种子旗标读 on、未种子旗标读默认值、零警告、翻转台账为空—— 种子是初值非 operator flip，记台账会误读配置为启动翻转并挤占窗口； 目录未知名种子返回一条警告且保持默认、同样不记台账
    - 目录拒绝的种子具名诊断：构造成功、返回恰一条点名该名的警告、该旗标读 off—— 拒收种子是具名诊断而非静默 no-op
    - 过期种子对显式时钟报默认：返回恰一条含 expired 的警告、is_enabled 报 false——过期种子被忽略且具名 上报；行为在显式时钟下确定性钉死，不再存在到点必红的墙时钟单测
