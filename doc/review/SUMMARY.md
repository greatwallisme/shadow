# 共享真源层 crate 审核汇总

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 范围 | 11 个共享真源（底层）crate，按 LOC 升序逐个审查 |
| 方式 | 逐行静态审查 + 全仓消费点计数 + 跨 crate 单源扫描；缺陷断言先在 `/tmp` 复刻算法/直调真实 API 复现后再写入（`shadow-protocol` 额外跑了 `cargo test` 83 passed 与 `clippy` 零警告） |
| 产物 | `doc/review/shadow-<crate>.md` 共 11 份（本文件为汇总） |

## 总量

| crate | LOC | P1 | P2 | P3 | 报告 |
| --- | ---: | ---: | ---: | ---: | --- |
| shadow-frontmatter | 97 | 1 | 0 | 4 | `shadow-frontmatter.md` |
| shadow-flags | 595 | 2 | 2 | 5 | `shadow-flags.md` |
| shadow-agents | 608 | 1 | 4 | 5 | `shadow-agents.md` |
| shadow-sanitize | 644 | 2 | 2 | 6 | `shadow-sanitize.md` |
| shadow-skills | 916 | 2 | 3 | 5 | `shadow-skills.md` |
| shadow-memory | 1005 | 0 | 4 | 4 | `shadow-memory.md` |
| shadow-audit | 1608 | 1 | 2 | 5 | `shadow-audit.md` |
| shadow-contract | 1742 | 0 | 3 | 6 | `shadow-contract.md` |
| shadow-instructions | 1889 | 0 | 2 | 6 | `shadow-instructions.md` |
| shadow-hooks | 2886 | 0 | 2 | 6 | `shadow-hooks.md` |
| shadow-protocol | 6060 | 0 | 4 | 3 | `shadow-protocol.md` |
| **合计** | **~18k** | **9** | **28** | **55** | |

## 9 个 P1

| 编号 | crate | 一句话 |
| --- | --- | --- |
| FM-1 | frontmatter | `find_close` 按**模式**而非位置择闭合点：CRLF 文件的闭合定界符是 CRLF、正文含行首 `---` 时，frontmatter 吞掉正文（已逐字节复现，LF 版本正确） |
| FL-1 | flags | `ExperimentalCommand` 全库零消费者、`CommandDispatcher` 内建表无 `experimental` → REQ-SHADOW-026「flag MUST 可经 `/experimental` 浏览与开关」在生产不可达 |
| FL-2 | flags | `FlagState::cache_key` 零消费者且 doc 谎称 core 用它做缓存键；`test_flag_flip_latch` 是同义反复（只读不可变 registry，断言结构上不可能失败） |
| AG-1 | agents | `parse_agent` 丢弃正文（`_body`），而 PRD §8.4:680 明写「正文为 system prompt」，core 桥接注释也自称正文是子代理的身份层——实际传的是 `initial_prompt` |
| SN-1 | sanitize | `boundary.rs` 整层零生产消费者（`wrap_data_block`/`escape_delimiters`/`SourceKind`/`McpTrust` 全 0）；spec 033 的 isolation 场景与 `tests/defense.rs` 只覆盖这层死代码，真路径（`<external-data>` 标记包裹）无 spec 条目 |
| SN-2 | sanitize | `suspicious_content_event` 零消费者、`EventKind::SuspiciousContent` 无生产者 → 「可疑内容可观测」是测试自证 |
| SK-1 | skills | 生产清单/菜单不做同名去重 → 项目侧 `disable-model-invocation: true` 锁不住全局同名 skill（那份无标记，照样进清单可调用）；文档承诺的责任挂在死类型 `SkillManager::get` 上 |
| SK-2 | skills | `SkillManager`/`inject_skill_listing`/`SkillListing` 等全 0 消费者；spec 017 的意图（附件注入 user 轮）与「禁止做：不把 skill 描述写入静态 system prompt」与生产（静态第六层）**直接相反** |
| AU-1 | audit | 审计投影的 ToolCall 臂只做键名脱敏，值内联密钥明文落盘；`shadow-rollout` 对**完全相同**的形状已按 052 修（值级 `sanitize_text`）→ 同一份数据两面结论不同，违反 031「禁止做」 |

## 跨 crate 共性问题

### A. 「机制存在、生产零入口」（最大族，约占 P1+P2 的 1/3）

`ExperimentalCommand`（FL-1）、`FlagState::cache_key`（FL-2）、`boundary.rs` 整层（SN-1）、`suspicious_content_event`（SN-2）、`SkillManager`/injection 面（SK-2）、`AgentRegistry::spawn`（AG-6）、`AuditLog::export`/`append_raw`（AU-4）、`migrate_session_lines`（SC-2）、`UpstreamBaseline.excluded`（SC-4）、`config_change` veto（HK-1）——共同形态是**库内实现完整、测试齐备、文档与 CLAUDE.md 都在描述它，但生产调用点为零**。危险在于 spec 的场景往往只覆盖死代码（SN-1/SN-2/SK-2/HK-1），所以 `agent-spec lifecycle` 查不出：过滤名全部能解析、全部通过。

**建议**：给每个 crate 补一条「零调用公开 API」扫描（`shadow-memory` 已有钉死 `grep_recall`/`DreamPass` 不得复活的结构守卫，是现成范式），或按 025 的纪律直接退役。

### B. spec / 需求与生产相反

SK-2（017 禁止写静态 system prompt，生产正是静态层）、AG-1（PRD 说正文是 prompt，实现丢正文）、IN-1（PRD §8.2 + spec 023 承诺 `paths` 只作用于匹配路径，实现解析了却零调用）、SN-1、HK-1、FL-1。这类比 A 更严重：不是「能力没接线」，而是**接线接反了**，而文档仍在为相反的行为背书。

**建议**：先修 spec 的「已定决策」与生产行为对齐，再决定实现方向；`paths`（IN-1）与 skill 同名去重（SK-1）是同一族的第二、三例，说明这是系统性而非偶发。

### C. 守卫失效：清单 / 检测针 / 兜底随实现漂移

`shadow-protocol` 的 fnv1a 守卫**双重失效**（PT-1：文件清单只列 4 个路径、针是 `"fn fnv1a"` 而副本叫 `fingerprint`，两份副本存活）；`min_session_version` 的 `_ => 1` 兜底关掉编译期护栏（PT-4）；`shadow-audit` 的 `_ => String::new()` 吞掉 `Error` 臂缺失（AU-2）；`shadow-contract` 六面只有 CLI 有快照（SC-1）；`shadow-memory` 的 `test_index_line_single_source` 前提随 180 退役而失效（MEM-1）；`shadow-skills` 手写 FNV-1a 副本（SK-6）。

**建议**：守卫一律改成「扫常数/全 workspace 递归」而非「扫私有文件清单 + 窄针」，并优先把兜底 `_` 换成穷尽臂——`EventKind` 非 `non_exhaustive`，`type_name` 已是正确范式。

### D. 静默失败与静默丢失

IN-2（空 `topic:` 被当合法 → 低优先级文档静默塌掉）、MEM-3/4（`description` 无单行校验 → 索引伪造 / 解析失败 → `dream_settle` 静默删文件）、MEM-5/6（丢最旧索引行、truncate 到 200 文件均静默）、AG-4（`collect_dir` 吞 read_dir 错误）、SK-9、HK-2（stdout 非纯 JSON 时 blocked/rewrite 决策**静默失效**）、PT-2（明文响应截断静默返回 Ok）、PT-3（抛弃窗口反向：丢合法文本留废弃文本）、SN-3（归因行可伪造）。

**建议**：凡「静默」处补一条 `tracing::warn` 或诊断事件；`shadow-memory` 的「严格解析 + 破坏性恢复」组合应改为「先诊断后处置」。

### E. 脱敏 / 清洗面不一致：同一份数据两面结论不同

AU-1（audit 值级漏 vs rollout 已修）、MEM-2（记忆通道完全不过 033 清洗/中性化，而 skills/agents 清单都过 `neutralize_angle_brackets`）、SN-3、IN-3（`prefix_inject` 直接拼 `<{tier}.md from {path}>`，正文里的 `</workspace.md>` 可提前闭合自己的块）、IN-7 + MEM-2（外部内容 → 落盘 → `read` → 以高于 `<external-data>` 的框架重新进入对话，形成跨会话洗白通道）。

**建议**：`sanitize_for_model_context` 的单源覆盖面需要重新盘点——目前它没有覆盖 memory 与 instructions 两条注入通道。

### F. 权限 / 隐私姿态不一致

AU-3（`shadow audit --out` 导出用 `fs::write` → 默认 0755/0644，而 serve 追加路径刻意 0700/0600）、AU-6（`mode(0o600)` 只对创建生效）。

### G. 解析方言三方分歧

AG-7（布尔解析三份：agents/skills 无 `on`/`off`，config 有）、SK-7 / IN-4（列表切分：skills 有空白回退，agents/instructions 只按逗号）、MEM-4（空行处理三方不一致：skills/agents 跳、memory 不跳即触发删除）、AG-8（spec 里的 `requiredMcpServers` 键根本不存在）。

## 修复优先级建议

1. **AU-1**：唯一的「明文红线」类 P1（密钥进审计文件），且修法与 rollout 侧 052 同源——顺手把值级脱敏提为单源，避免第三个面各写一份。
2. **FL-1 / SN-1 / SN-2 / SK-2**：四个「生产不可达但 REQ/spec 承诺」的 P1。它们共享一个决策：要么接线，要么修订 spec 并把死面按 025 退役——现状（文档承诺 + 死代码 + 只覆盖死代码的场景）是最坏组合。
3. **AG-1 / SK-1 / FM-1**：三个会**静默改变模型行为或丢内容**的 P1（子代理身份层缺正文、同名 skill 绕过项目禁用、CRLF frontmatter 吞正文）。
4. **PT-2 / PT-3**：`shadow-protocol` 的两个 P2 是当下就会踩到的运行时缺陷（明文截断静默、resume 前缀重建丢弃合法文本），修复量都很小。
5. **PT-1 / PT-4 / AU-2**：三处守卫/护栏修复，属于「修一次挡住一类」的投资。
6. 其余 P2/P3：按 crate 报告里的「建议优先级」逐条处理；其中涉及**文件形状变更**的（AU-5 审计时间戳、SC 的台账）须走 034 的版本化迁移纪律。

## 附注

- 本汇总只覆盖 11 个共享真源 crate。`shadow-core` / `shadow-tui` / `shadow-cli` 等消费面**未审**（本轮范围外），上述跨 crate 结论里凡涉及消费面行为的，均以「审核时点的调用点计数」为据。
- 各 crate 报告里的「通过的检查项」一节记录了该 crate 的真实强度（如 `shadow-protocol` 的版本链记账、`shadow-hooks` 的进程组超时 kill、`shadow-memory` 的信任门控、`shadow-flags` 的 buildtime 产物字节扫描），修复时不要误伤这些已守住的纪律。
