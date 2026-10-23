spec: task
name: "shadow-234-retire-skill-allowed-tools-enforcement"
inherits: project
tags: [skills, allowed-tools, orchestration, protocol, observability, done]
depends: [shadow-217-skill-allowed-tools-enforcement, shadow-017-skills, shadow-006-tool-system]
estimate: 1d
satisfies: [REQ-SHADOW-012]
---

## 意图

撤除 217 建立的 skill `allowed-tools` 执行期白名单，把 `allowed-tools` 还原为**声明性
字段**；`skill_activated` 事件降级为纯观测记录。子代理工具面（`SubagentSpec` 的
`allowed_tools` / `disallowed_tools`，018）**保持不变**——它是注册表构建期过滤，与 skill
激活边界无关。

移除的四条实测理由（均在 2026-10-22 的真实会话与代码中核实，不是风格偏好）：

1. **执行期收窄、可见面不收窄**：发给模型的 tool schema（`turn.rs::schema_bytes` →
   `registry.schema()`）与系统提示的能力句都不经过白名单，模型仍被明确告知
   「Plan multi-step work with the task tools (TaskCreate / TaskUpdate)」，调用后却在
   编排层被拒。一次 4 个 `TaskCreate` 的整批调用全灭，纯 token 浪费。
2. **无解除路径**：`SkillGateState::clear` 在生产代码中零调用方，也没有 `/skill off`
   之类的命令。一次 `/code-review` 收窄整个会话，包括其后与评审无关的工作轮次。
3. **空白名单=放开全部**：`allows()` 把空集视为不收窄，而仓库 7 个 skill 里 5 个没有
   `allowed-tools`。读一个 advisory skill 的 `SKILL.md` 即可静默解除另一 skill 的约束
   ——约束方自己握着解除开关，这不再是安全边界。
4. **单槽覆盖语义**：最后读到的 skill 顶掉前一个，约束随阅读顺序漂移；而「多 skill 的
   并集/交集」是 217 明确延后、从未定义的决策点。

移除后**冲突问题自然消失**：没有待合并的白名单，就没有并集/交集之争。因此本合约**不新增**
任何「多 skill 激活」机制——多份 skill 正文本来就可以同时进入上下文（read 是普通工具
结果，斜杠是 `<skill>` 展开），过去互斥的只有那个白名单槽。激活记录改为**名字集合**，
任意数量的 skill 可同时处于激活态。

## 已定决策

- **`allowed-tools` 是声明性字段**：frontmatter 仍解析、仍进入 `skill_activated` 事件与
  时间线 notice（运营者可见），**任何工具准入都不得读取它**。SKILL.md 正文里的工具指引
  仍由模型自行遵守，不由 harness 强制。
- **激活记录=集合，不是槽**：`SkillActivationState.activated: Vec<String>`，按首次出现排序；
  重复读取同一 skill 不产生第二个事件（幂等），读取第二个 skill **不**使第一个失效。
<!-- lint-ack: decision-coverage — 由「多个 skill 可同时处于激活态」（critical）与「重复读取不产生第二个激活事件」两场景覆盖 -->
- **事件词汇：`skill_activated` 保留、`skill_tool_denied` 破坏性退役**：
  `skill_activated` 继续发射（语义=记录）；`skill_tool_denied` 无生产发射点，**变体连同
  拼写一起从 `EventKind` 闭集移除**，并按 034 的破坏性 schema 纪律处理：
  `CURRENT_SESSION_VERSION` 32 → 33，配对 v32→v33 的 `StepKind::EventRewrite` 迁移步骤
  （`rewrite_retired_skill_tool_denied`）。
  迁移**重写而非丢弃**该行——seq 连续性经「文件行数」分配（052），丢行会让后续 append
  全部重编号；因此把 `kind` 对象整体换成中性的 `debug_trace`，保留 `seq`/`ts`/`turn_id`，
  原 `skill`/`tool_name`/`call_id` 折进 trace 的 message 以便历史仍可 grep。
  该变换仅命中携带确切 kind 标签的行，且幂等（无标签返回 `None`，沿用调用方字节）。
  `ChangeLog::register_event_step` 是本步的登记面（`register` 只服务 header 恒等步）。
- **子代理边界不继承记录**：`child_context_for` 仍不 clone `skill_activations`，
  子代理既不继承父记录也不写它（018 管辖其工具面）。与 217 相比只改了「不继承什么」的
  名字，结构不变。
- **不新增解除命令**：没有可解除的约束，就不需要 `/skill off`。这条是刻意的减法，
  不是遗漏。
- **`disable-model-invocation` / `user-invocable` 语义不变**：前者关闭模型 read 面
  （不记事件），后者关闭斜杠面；它们由发现层与补全层过滤，与本合约的移除无关。

## 边界

### 允许修改

- crates/shadow-core/src/**（编排过滤位、激活记录、ToolContext 字段）
- crates/shadow-cli/src/**（装配桥接、斜杠记录、reload 快照刷新）
- crates/shadow-protocol/src/**（事件变体移除、`CURRENT_SESSION_VERSION` 32→33、事件文档）
- crates/shadow-contract/src/**（v33 迁移步骤与 changelog 登记）
- crates/shadow-tui/src/**（激活 notice 文案）
- crates/shadow-audit/src/**（仅退役注释）
- crates/shadow-skills/src/**（`allowed-tools` 注释的语义澄清）

### 禁止做

- **不得**把 `allowed-tools` 的强制逻辑搬到单个工具内部（217 的单点纪律仍然有效：
  若将来恢复任何准入过滤，只能在编排层单点做）
- **不得**在缺配 v33 迁移步骤的情况下删除 `SkillToolDenied` 变体或改
  `CURRENT_SESSION_VERSION`（034 冻结：破坏性 schema 变更必须版本 bump + 迁移步骤配对；
  本合约已配对，见已定决策）
- **不得**让子代理继承或写入父会话的激活记录
- **不得**以「多 skill 激活」为名重新引入合并语义（并集/交集）；记录是集合，
  不产生任何准入效果
- **不得**改动子代理工具面（`SubagentSpec.allowed_tools` / `disallowed_tools`）

## 完成条件

### Rule: retirement — 白名单退役

场景: 声明 allowed-tools 不再拒绝任何工具调用
  标签: critical
  测试:
    过滤: test_activation_records_never_deny_a_tool_call
    层级: 集成
  假设 一个 skill 只声明 `allowed-tools: [read]` 且已激活
  当 模型调用 `bash` 与 `grep`
  那么 两个调用都执行完成，不产生 `skill_tool_denied` 事件，该 skill 仍被记录为激活

场景: 编排层不再有 skill 准入过滤
  测试:
    过滤: test_no_skill_admission_filter_in_orchestrator
    层级: 单元
  假设 全仓编排器源码
  当 扫描生产代码
  那么 不存在读取 `allowed_tools` 做准入判定的代码路径

场景: 退役的拒绝变体仍可解析
  测试:
    过滤: test_session_version23_registration_and_roundtrip
    层级: 集成
  假设 一份 v23+ 的旧 session 行含 `skill_tool_denied`
  当 加载该 session
  那么 解析成功、不被判为 corrupt；该行被重写为 `debug_trace`（原 kind 拼写消失、
    标识符折入 message），行数与 `seq` 保持不变，会话版本升到 33

### Rule: record — 激活记录

场景: 多个 skill 可同时处于激活态
  标签: critical
  测试:
    过滤: test_multiple_skills_are_active_concurrently
    层级: 集成
  假设 同一会话先后读取两个不同 skill 的 SKILL.md
  当 两个 read 都执行
  那么 两个 skill 都在激活集合中，第一条不被第二条顶掉，顺序为首次出现序

场景: 重复读取不产生第二个激活事件
  测试:
    过滤: test_reread_reports_no_second_activation
    层级: 集成
  假设 同一 skill 的 SKILL.md 在一个会话内被读取两次
  当 两次 read 都执行
  那么 `skill_activated` 事件恰为一条

场景: 斜杠提交记录激活
  测试:
    过滤: test_skill_activation_on_slash_submit
    层级: 单元
  假设 操作者提交 `/skill-name`
  当 名字解析到已发现且 user-invocable 的 skill
  那么 记录该 skill（重复提交不再记录；未知或 opt-out 名字不记录）

场景: 模型不可激活被门控 skill
  测试:
    过滤: test_gated_skill_not_recorded_by_model
    层级: 集成
  假设 skill 声明 `disable-model-invocation: true`
  当 模型 read 其 SKILL.md
  那么 不记录激活

场景: 未受信项目无激活证据
  测试:
    过滤: test_untrusted_project_no_skill_activation
    层级: 集成
  假设 未受信项目树存在 SKILL.md
  当 模型 read 该路径
  那么 不记录激活；全局层 skill 仍可记录

场景: resume 不重放激活记录
  测试:
    过滤: test_resume_starts_with_no_activation
    层级: 集成
  假设 会话一记录了激活
  当 会话重建（resume）
  那么 激活集合为空，且不发射激活事件

场景: 子代理不继承激活记录
  测试:
    过滤: test_subagent_does_not_inherit_activation
    层级: 单元
  假设 父上下文携带激活记录
  当 `child_context_for` 构建子上下文
  那么 子上下文的 `skill_activations` 为 `None`

场景: reload 刷新快照但保留已激活名
  测试:
    过滤: test_refresh_entries_preserves_activated_names
    层级: 单元
  假设 会话已记录 skill A 的激活
  当 reload 以新快照调用 `refresh_entries`
  那么 A 仍在激活集合中，新快照只管辖后续激活
