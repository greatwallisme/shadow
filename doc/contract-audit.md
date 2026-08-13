# shadow 全量合约审计报告

| 字段 | 内容 |
| --- | --- |
| 审计日期 | 2026-08-13 |
| 审计范围 | `specs/shadow-001..034.spec.md` + `specs/project.spec.md` + `knowledge/requirements/req-shadow-001..026.md` + `doc/dev-plan.md` |
| 审计方法 | 机械检查（脚本）+ 接口对齐比对 + REQ 验收标准覆盖核对 + 边界/排除范围一致性 |
| 结论 | **P0=0，P1=4（已修复），P2=6（4 修复 2 待 HLD），P3=2（1 已补 1 维持）** |

## 一、机械一致性（全部通过）

| 检查项 | 结果 |
| --- | --- |
| `depends` 引用有效性（34 合约） | 全部有效 |
| `satisfies` 引用有效性（→ knowledge/） | 全部有效 |
| 里程碑标签 vs 编号（001-011 M1 / 012-024 M2 / 025-028 M3 / 029-034 M4） | 一致 |
| `estimate` 格式 | 合法 |
| 依赖环检测（62 边，拓扑 DFS） | 无环 |
| `agent-spec lint --min-score 0.7`（34 合约） | 零警告零错误 |
| `lint-knowledge --gate` / `requirements graph --gate` / `requirements plan --gate` | exit 0 |

## 二、P1 缺口（REQ 验收覆盖 / 接口一致性，已修复）

| # | 缺口 | 涉及 | 修复 |
| --- | --- | --- | --- |
| 1 | REQ-020「hook 失败语义正确」要求 `FailedContinue` / `FailedAbort` 两者，但 013 仅 `FailedAbort 中止` 一个场景 | `shadow-013` | 补「FailedContinue 继续」场景（`test_failed_continue_proceeds`） |
| 2 | REQ-019「内建工具集可完成读→改→验证闭环」，闭环场景只在 002（core），006（工具系统）无 | `shadow-006` | 补「读改验证闭环」场景（`test_read_edit_verify_loop`） |
| 3 | REQ-021「OpenAI 兼容 API-key v1 可用」由 021 实现，但 021 未 `satisfies` REQ-021 | `shadow-021` | satisfies 增 `REQ-SHADOW-021`；补「OpenAI 兼容 API-key 认证」场景 |
| 4 | hooks 事件命名不一致：013 定义 `pre_compact`/`post_compact`（snake_case），027 用 `PreCompact`/`PostCompact`（PascalCase） | `shadow-013` ↔ `shadow-027` | 027 统一为 013 的 snake_case |

## 三、P2 缺口

### 3.1 已修复（REQ 验收深度）

| # | 缺口 | 涉及 | 修复 |
| --- | --- | --- | --- |
| 5 | REQ-001「无外部 agent 运行时依赖」无显式场景 | `shadow-002` | 补「无外部 agent 运行时依赖」场景 |
| 6 | REQ-003「三平台 CI 构建通过」无显式三平台场景 | `shadow-001` | 补「三平台构建」场景 |
| 7 | REQ-009「golden + PTY 三层测试」中 PTY 层无场景（010 排除范围委托 011，但 011 无 PTY） | `shadow-011` | 补「PTY 端到端渲染」场景 |
| 8 | REQ-011「会话事件可导出供审计」由 031 覆盖但 003 无导出场景，traceability 断链 | `shadow-003` | 补「事件导出供审计」场景 |
| 9 | 021/028 未填充能力模型字段（`controlMethod` / `warmUpSupported`），能力抽象不完整 | `shadow-021` / `shadow-028` | 各补能力模型决策 + 「能力模型填充」场景（021=automatic/false，028=explicit/true）；021 补 thinking 门闩场景（REQ-025） |

### 3.2 待 HLD 决策（整 crate 归属重叠，未改）

`Allowed Changes` 存在整 crate 级重叠，多个合约声明同一 crate 全路径。对机械 enforce 与并行实现有冲突风险，
但最终 crate 内部子模块布局属 HLD 范畴，故**列为建议**而非修改：

| 重叠 | 合约 | 建议 |
| --- | --- | --- |
| `crates/shadow-core/**` | 002（主循环）↔ 005（缓存纪律） | 005 收窄为 `shadow-core/cache/**` 或 `context/**` |
| `crates/shadow-tui/**` | 010（框架）↔ 011（环境适配） | 011 收窄为 `shadow-tui/env/**` |
| `crates/shadow-config/**` | 008（配置层）↔ 019（热加载） | 019 收窄为 `shadow-config/reload/**` |
| `crates/shadow-provider/**` | 004 / 021 / 028（三个 provider） | 按适配器细分 `provider/deepseek/**` 等 + 共享能力模型子模块 |

> 注：provider 三个合约共享同一 crate 属合理设计（能力模型共用），但实现排期上三个合约不应并行落地同一文件集。

## 四、P3（信息级）

| # | 项 | 处置 |
| --- | --- | --- |
| 11 | REQ-025「Thinking 变更遵循门闩」无显式场景（021 仅 fast 门闩） | 已补「thinking 门闩纪律」场景 |
| 12 | REQ-007「核心循环不感知 provider 差异」措辞"感知"未回显（语义已由 004「能力模型驱动核心」覆盖） | 维持，非缺陷 |

## 五、审计后复验

- 34 合约 `agent-spec lint --min-score 0.7`：零警告零错误
- `lint-knowledge --gate`：26 docs，0 findings
- `requirements graph --gate` / `requirements plan --gate`：exit 0
- REQ-001..026 全部被 ≥1 合约 satisfies，验收标准均落到具体场景

## 六、遗留事项

1. **HLD 待定**：§3.2 的 crate 子路径细分（P2）；会话 JSONL 与审计日志事件 schema 首版（PRD §17 O4）；`shadow.toml` 拆分策略（O2）；Lua stdlib 模块清单最终确认（O3）；Web UI 框架选型（O5）。
2. **实现阶段**：各合约 `测试:` 选择器目前为占位 test 名，待实现绑定真实测试后 `lifecycle`/`guard` 转 pass。
