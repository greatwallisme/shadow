spec: task
name: "shadow-217-skill-allowed-tools-enforcement"
inherits: project
tags: [skills, allowed-tools, orchestration, protocol, security]
depends: [shadow-017-skills, shadow-006-tool-orchestration, shadow-002-core-loop]
estimate: 2d
satisfies: [REQ-SHADOW-012]
---
## 意图

把 `allowed-tools` 从纸面字段变为真实约束（skills 评审 SK-4 定夺：接线强制，
2026-09-21 立项、后续单轮实现）。017 修订后 shadow 保留该字段解析但明确「咨询性
文本非安全属性」——本合约补上缺失的 skill 激活运行时边界：模型（或用户斜杠）
装载某 skill 时记录激活态，core 工具编排在其后的工具调用按白名单过滤，白名单外
拒绝并回报。状态：**已实现（2026-09-22，11 场景测试全数落地）**。

> 2026-09-22 实现轮修订（原地）：状态由立项草案转已实现。实现期落定的补充决策——
> ①事件词汇定名 `skill_activated`（skill/source/allowed_tools，source ∈ read|slash）与
> `skill_tool_denied`（call_id/tool_name/skill），wire v22→v23（纯加性，header 不变）；
> ②批内顺序语义：激活检测在回合入批循环逐 call 执行、白名单过滤在编排批准入单点执行，
> 过滤点在整批激活检测完成之后运行，故同一批中的 read 激活约束该批全部准入（含该 read
> 之前位置的 call——fail-closed，批内位置不可绕过同批激活）；激活按实际执行的输入判定
> （hook Rewrite 后以改写参为准）；hook 否决的 call 不产生激活（模型未读到）；③过滤点实现为编排批首循环的 `skill_refusal_outcome` 判定（拒绝 outcome 带
> `denied_by_skill` 标记，错误文本点名 skill 与白名单，无 started 记录无耗时），拒绝
> 记录由回合层在配对 `tool_result` 旁补发；④激活态载体 `ToolContext.skill_gate`
> （OnceLock 单次装配，子代理上下文构建器不克隆=结构性不继承）；gate 条目由 CLI 装配期
> 把 `skills_layer_with_diagnostics` 的同一次发现快照桥接为 `SkillGateEntry`（listing 与
> gate 永不分歧，信任语义由 loader 承担）；⑤斜杠激活在 CLI 提交路由的 skill 展开位触发，
> 事件走 store.append_batch + model.apply 带外面（141 BashExec 同法）；⑥TUI 呈现=激活
> notice 行（点名 skill、入口、生效白名单；空白名单明示 advisory），拒绝不加渲染第二块
> （配对工具卡已承载）。场景 `test_skill_activation_events_on_wire` 落 shadow-tui
> （wire 形态直喂渲染面）。
>
## 已定决策

- 激活判定：模型以 read 工具读取某已发现 skill 的 `source_path`（路径规范化后
  字节等价）时置「该 skill 激活」
- 斜杠激活：用户 `/skill-name` 显式提交同样置激活——这是
  `disable-model-invocation` skill 唯一的激活入口（模型路径对其关闭）
- 施加点：core 工具编排管道（006）的工具过滤位——激活期间白名单外工具调用被拒，
  以工具错误回报模型并发出拒绝事件（不静默降级、不放行）
<!-- lint-ack: decision-coverage — 由白名单收窄编排场景覆盖（critical） -->
- 白名单语义：条目与运行时注册表工具名**精确匹配**（内建与 MCP 工具名同面）；
  Agent Skills 规范的 `Bash(git:*)` 模式语法 v1 不支持——含非工具名字符的条目
  按字面名匹配、永不命中（等于该条目禁用）；字段缺省或空集=不收窄
<!-- lint-ack: decision-coverage — 由精确匹配与模式条目不命中场景覆盖 -->
- 失活与切换：单激活槽 v1——读到另一 SKILL.md 即切换，原白名单随之失效
  （多 skill 并发激活的槽集合/并集语义为后续演进，不在本合约）
- 激活态是会话内存态：不落盘、resume 后清零，重新读取 SKILL.md 或斜杠提交再激活
- 协议：新增激活/拒绝事件词汇，wire 版本 +1；TUI 呈现激活态
- 子代理边界：`task` 工具本身受白名单约束；spawn 出的子代理**不继承**激活态与
  白名单（子代理工具面由 SubagentSpec 既有字段管辖，018）；未受信项目不产生
  激活证据（同 017 信任语义族）


## 边界

### 允许修改
- crates/shadow-core/src/**（编排过滤位与激活态）
- crates/shadow-skills/src/**（激活查询面）
- crates/shadow-protocol/src/**（新事件词汇，wire +1）
- crates/shadow-tui/src/**（激活态呈现）
- crates/shadow-cli/src/**（接线）

### 禁止做
- 不在无激活态时对声明 `allowed-tools` 的 skill 静默放行（要么过滤要么明示未激活）
- 不以文件内容语义判定激活（只按 SKILL.md 路径与显式提交，禁语义/向量匹配）
- 不把白名单过滤做进单个工具内部（过滤必须单点在编排层）
- 不让子代理继承 skill 激活白名单

## 完成条件

### Rule: activation — 激活边界

场景: 读 SKILL.md 触发激活
  测试:
    过滤: test_skill_activation_on_read
    层级: 单元
  假设 模型 read 已发现 skill 的 SKILL.md 路径
  当 路径规范化匹配
  那么 该 skill 进入激活态并发出激活事件

场景: 斜杠显式激活（2026-09-21 复核补）
  测试:
    过滤: test_skill_activation_on_slash_submit
    层级: 单元
  假设 用户提交 `/skill-name`
  当 显式提交解析到已发现 skill
  那么 置激活态——`disable-model-invocation` skill 仅此路径可达

场景: 模型不可激活被门控 skill（2026-09-21 复核补）
  测试:
    过滤: test_gated_skill_not_activatable_by_model
    层级: 单元
  假设 skill 声明 `disable-model-invocation: true`
  当 模型 read 其 SKILL.md
  那么 不进入激活态（仅斜杠路径可激活）

场景: 未受信项目无激活证据（2026-09-21 复核补）
  测试:
    过滤: test_untrusted_project_no_skill_activation
    层级: 单元
  假设 未受信项目树存在 SKILL.md
  当 模型 read 该路径
  那么 不进入激活态（项目树不产生激活证据，017 信任语义族）

场景: resume 清零激活态（2026-09-21 复核补）
  测试:
    过滤: test_resume_clears_skill_activation
    层级: 单元
  假设 会话存在激活态后 resume
  当 会话重建
  那么 激活态清零，白名单不再生效，重新读取后才复激活

### Rule: enforcement — 白名单收窄

场景: 白名单收窄编排（critical）
  标签: critical
  测试:
    过滤: test_allowed_tools_narrow_orchestration
    层级: 单元
  假设 激活 skill 声明 `allowed-tools: [read, grep]`
  当 模型调用白名单外工具
  那么 调用被拒、错误回报点名约束、拒绝事件上 wire；白名单内工具照常

场景: 空白名单不收窄
  测试:
    过滤: test_allowed_tools_empty_is_unconstrained
    层级: 单元
  假设 激活 skill 未声明或声明空 `allowed-tools`
  当 模型调用任意内建工具
  那么 全部照常放行

场景: 二次读取切换激活
  测试:
    过滤: test_activation_switch_on_second_read
    层级: 单元
  假设 激活 skill A 后模型读取 skill B 的 SKILL.md
  当 B 路径命中
  那么 激活态切换为 B，A 的白名单不再生效

场景: 工具名精确匹配与模式条目不命中（2026-09-21 复核补）
  测试:
    过滤: test_allowed_tools_exact_name_matching
    层级: 单元
  假设 激活 skill 声明含 `Bash(git:*)` 形态条目的 `allowed-tools`
  当 模型调用任意工具
  那么 该条目按字面名匹配永不命中（模式语法 v1 不支持），注册表工具名
  （内建与 MCP 工具）逐一精确比对

场景: 激活与拒绝事件上 wire（2026-09-21 复核补）
  测试:
    过滤: test_skill_activation_events_on_wire
    层级: 单元
  假设 skill 激活与白名单拒绝先后发生
  当 事件落会话流
  那么 激活/拒绝新事件词汇按 wire 版本 +1 出现且 TUI 呈现激活态

场景: 子代理不继承激活（2026-09-21 复核补）
  测试:
    过滤: test_subagent_does_not_inherit_activation
    层级: 单元
  假设 父会话存在 skill 激活态时经 `task` 工具 spawn 子代理
  当 子代理调用其 `SubagentSpec` 工具面内的任意工具
  那么 照常放行（子代理工具面由 SubagentSpec 管辖，018，不继承白名单）
