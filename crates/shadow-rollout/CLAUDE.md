# shadow-rollout — 会话持久化（003）

- `store.rs` — append-only JSONL 事件日志，位于 `<project>/.shadow/sessions/`（HLD §2）。首行 `shadow_protocol::SessionHeader`，其后每行一个 `shadow_protocol::Event`。**文件即状态，零数据库依赖（禁 SQLite/嵌入式库）**。含会话树与 resume
- 旧 `version` → 当前的迁移在 `shadow-contract` `migration` 模块：加载时迁移（事件保全，事件行借入零拷贝），未知未来版本拒绝；`read_session` 与列表事实扫描 `read_list_facts` 双面全行过同一单变换（034 纪律，两个事件行消费者仅此二者）

## 边界

- resume 必须走迁移路径（M4 评审教训：曾有 resume 绕过迁移的断层）
- 会话导出必须过敏感键 redaction（清单单源 `shadow-protocol`）
- 格式受 shadow-034 契约冻结；`CURRENT_SESSION_VERSION` bump 必须伴随 `shadow-contract` 迁移步骤

## 验证

```bash
cargo test -p shadow-rollout
cargo clippy -p shadow-rollout --all-targets
agent-spec lifecycle --code crates/shadow-rollout specs/shadow-003-session-persistence.spec.md
```
