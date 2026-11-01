# shadow-rollout — 会话持久化（003）

- `store.rs` — append-only JSONL 事件日志，位于 `<project>/.shadow/sessions/`（HLD §2）。首行 `shadow_protocol::SessionHeader`，其后每行一个 `shadow_protocol::Event`。**文件即状态，零数据库依赖（禁 SQLite/嵌入式库）**。含会话树与 resume
- 旧 `version` → 当前的迁移在 `shadow-contract` `migration` 模块：加载时迁移（事件保全，事件行借入零拷贝），未知未来版本拒绝；`read_session` 与列表事实扫描 `read_list_facts`、清理 mark 的逐行扫描（`collect_own_checkpoint_hashes`，2026-10-03 评审 F-2/F-6）为事件行消费者仅此三者——前两面对照全行过单变换，第三面常规文件过单变换、超限文件按内存界哈希 raw 行（事件级迁移步落地时须对账该分支，见 store.rs 绊线钉）

## 边界

- resume 必须走迁移路径（M4 评审教训：曾有 resume 绕过迁移的断层）
- 会话导出必须过敏感键 redaction（清单单源 `shadow-protocol`）；`redact_event` 的
  match **编译期穷尽**（无 `other` 兜底，2026-09-28 RO-1：新增变体漏臂=编译错误）；
  审计族覆盖由**行为见证守卫**钉定（2026-09-28 bff91a2 复审 F-2：源扫描只枚举
  `is_audit_event` 族集合并断言 ⊆ 行为覆盖集 `audit_family_cases`，每个审计族
  构造代表事件跑真 export——名称对照守卫在编译期穷尽下恒真，已退役）
- 格式受 shadow-034 契约冻结；`CURRENT_SESSION_VERSION` bump 必须伴随 `shadow-contract` 迁移步骤

## 验证

```bash
cargo test -p shadow-rollout
cargo clippy -p shadow-rollout --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-rollout.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-rollout.spec.md   # 跨 crate 一律 --code .
```
