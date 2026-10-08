spec: task
name: "shadow-221-experimental-command-wiring"
inherits: project
tags: [m4-fix, feature-flags, slash-commands, wiring, done]
depends: [shadow-024-feature-flags, shadow-014-slash-commands, shadow-207-minimal-discovery-gates]
estimate: 1d
satisfies: [REQ-SHADOW-026]
---
## 意图

把 024 已实现但生产零消费者的 `/experimental` 命令接线到斜杠命令面：交互会话运行期
可浏览旗标目录并开关，消除 doc/review/shadow-flags.md FL-1（命令全库不可达）与
FL-2 的测试面缺口（门闩纪律只有同义反复单测）。同批为「flag 翻转不改请求字节」补
端到端守卫测试，并给零消费者旗标加 `not yet wired` 标注（FL-3）。

## 已定决策

- host-driven 壳：`experimental` 注册进 dispatcher 内建表；交互面 `route_submit` 拦截，
  处理臂调 `render` / `apply`；非交互 dispatcher 回 usage 文案
- 语法：`/experimental` 列目录；`/experimental <name>` 翻转；`/experimental <name> on|off`
  显式设值；非法参数为 usage 错误
- `FlagState` 经 `TuiLoop` 进交互循环；`Minimal` 档不构建 flags（207），`experimental`
  归入内建过滤名单——过滤面与其余过滤名一致（unknown-command）
- 门闩守卫：`ScriptedProvider` 两回合会话，回合间翻转旗标，第二回合请求字节与不翻转
  的对照逐字节相同
- `render` 对零消费者旗标标注 `not yet wired`；`apply` 确认与 `render` 统一 `on` / `off`
  词汇
  （[221 修订 2026-10-06 批4b NF-2] `apply` 确认行补齐 `wired_annotation`：零消费者旗标
  翻转回执带 ` (not yet wired)`，与 `render` 标注完全同源——原确认行只走 `wiring_note`，
  无标注翻转一个无效旗标会被误读为已生效）
- 台账 `WIRED_FLAGS` 携 `FlagWiring` 生效层级（Live / AtStartup）：experimental_lua
  消费点在装配期，`render` / `apply` 对其标注 `next session`，不夸大会话内效果
- `Minimal` 过滤面在处理臂先于解析结果：flags 缺席时任何形态（含 usage 错误）
  都走 unknown-command 面
- usage 语法三面同串 `/experimental [<name> [on|off]]`：host 错误 / `render` 页脚 /
  非交互 builtin 同一字节

## 边界

### 允许修改
- crates/shadow-commands/src/**
- crates/shadow-cli/src/**
- crates/shadow-flags/src/**
- specs/shadow-024-feature-flags.spec.md

### 禁止做
- 不改 `FlagState` 的 `set` / `is_enabled` 语义与过期机制
- 不让旗标值进入任何 prompt 或前缀拼装路径
- 不动顶层 CLI 命令面（shadow-contract 冻结快照）

## 排除范围

- `cache_key` 删除与门闩文档改述（024 原地修订，同批另一面）
- config 侧 `[flags]` 未知键硬失败语义（维持现状，024 钉死）
- kebab/snake 旗标命名统一（维持现状）

## 完成条件

### Rule: experimental-route — 路由与语法

场景: /experimental 语法解析
  测试:
    过滤: test_experimental_route_parses_forms
    层级: 单元
  假设 交互循环的 `route_submit`
  当 解析 `/experimental`、`/experimental <name>`、`/experimental <name> on|off`、
    非法值与 `/experimentalfoo`
  那么 三种合法形态分别产出 列表 / 翻转 / 设值 路由，非法值产出 usage 错误
    且含 `/experimental [<name> [on|off]]` 同串文法，连写名不误路由

场景: 非交互 dispatcher 回 usage 文案
  测试:
    过滤: test_experimental_builtin_usage
    层级: 单元
  假设 非交互 dispatcher 注册 `experimental`
  当 dispatch `/experimental`
  那么 返回 usage 提示而非执行开关

### Rule: experimental-host-arm — 处理臂与 Minimal 过滤

场景: 处理臂输出面
  测试:
    过滤: test_experimental_output_faces
    层级: 单元
  假设 `TuiLoop` 携带 `FlagState`（目录含 on 与 off 旗标与零消费者旗标）
  当 `render` 列表、`apply` 翻转与显式设值、`apply` 未知名
  那么 列表含目录、`not yet wired` 与 `next session` 接线标注及同串 usage 文法、
    翻转即时落旗标状态并报 `on` / `off`、装配期生效旗标注 `next session`、
    未知名报错

场景: Minimal 档任意形态过滤面
  测试:
    过滤: test_experimental_minimal_face_covers_every_form
    层级: 单元
  假设 `Minimal` 档 flags 缺席
  当 裸 `/experimental`、带旗标名、显式 `on` / `off` 与解析错误各形态提交
  那么 全部走 unknown-command 面，任何形态不泄漏 usage 文法

场景: Minimal 档过滤 experimental
  测试:
    过滤: test_minimal_command_surface_filtered
    层级: 单元
  假设 `Minimal` 档
  当 构建 dispatcher 与命令面
  那么 `experimental` 不注册，过滤面与其余过滤名一致，`Full` 档保留

### Rule: latch-guard — 门闩守卫

场景: flag 翻转不改请求字节（critical）
  标签: critical
  测试:
    过滤: test_flag_flip_preserves_request_bytes
    层级: 单元
  假设 `ScriptedProvider` 两回合会话
  当 回合间经命令面翻转一个旗标
  那么 第二回合请求字节与不翻转的对照逐字节相同
    （2026-10-05 批2修订：被测面必须经生产装配持 `FlagState`——旧测试四参构造
    `AgentLoop` 与旁路 `FlagState` 无关联，断言结构上无失败路径；修订后另附
    正对照：临时夹具把旗标值泄漏进请求前缀，证明该守卫能转红。第三方复审
    flags NF-1，用户定夺=a 真装配端到端）

### Rule: wired-ledger — 台账与消费者互钉

场景: 生产读点与台账双向集合相等
  测试:
    过滤: test_production_flag_readers_sit_on_wired_ledger
    层级: 单元
  假设 shadow-cli 生产源码的字面读点全集（`is_enabled` 家族，测试段剔除）
  当 与 `WIRED_FLAGS` 台账对比
  那么 双向集合相等：漏登记的读者与无读者的台账都变红
