spec: task
name: "shadow-165-m4-audit-production-entry"
inherits: project
tags: [m4, review-fix, audit, server, cli]
depends:
  - shadow-031-m2-audit-projection
  - shadow-162-m4-serve-real-execution-chain
estimate: 1d
---

## 意图

排除暗坑台账 P-07：shadow-audit 库完整（会话 JSONL → 脱敏审计投影，
AuditLog/AuditRecord/AppendOutcome，119 轮曾修其库内脱敏泄漏）但生产零入口——
审计记录从未被任何模式产出、也无法被用户获取。远程访问是审计的经典合规场景：
本合约开两个入口，**serve 会话自动落盘**（162 执行链接线后的天然联动）+
**`shadow audit` 导出命令**（对既有本地会话按需生成），二者共用库内单源投影。

## 已定决策

- 入口一 serve 自动落盘：serve 模式每回合批次落盘后同步投影追加审计记录至
  `<base>/projects/<sanitized>/audit/<session_id>.jsonl`（base 与记忆目录
  同源 platform_global_dir）；写入失败仅警告不中断会话；[serve] audit_enabled
  默认 true
- 入口二导出命令：shadow audit <session-id> [--out 路径]——读 rollout 会话
  经同一投影生成审计文件；缺参会话列表提示；目标不可写返回分类错误
- 投影单源：两入口只调 shadow-audit 公开投影 API，不复制脱敏规则
  （SENSITIVE_KEYS 单源纪律）；redaction 形状由 119 既有场景继续守护
- 审计文件含头行（format/version/session_id/generated_at）与逐事件记录，
  与库 AppendOutcome 语义一致
<!-- lint-ack: decision-coverage — 由导出与落盘两场景的头行断言覆盖 -->

## 边界

### 允许修改
- crates/shadow-server/src/**
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/main.rs
- crates/shadow-config/src/lib.rs
- shadow.toml.example

### 禁止做
- 不在 shadow-audit 之外自建第二套脱敏清单或投影逻辑
- 不改既有审计记录 wire 形状（031 快照面）
- 审计失败不得反向影响会话执行路径

## 排除范围

- 审计查询/检索界面与轮转清理策略
- 远程审计上报
- WebUI 审计视图

## 完成条件

### Rule: serve-auto — 自动落盘入口

场景: serve 回合产生脱敏审计（critical）
  标签: critical
  测试:
    过滤: test_serve_turn_appends_audit_records
    层级: 集成
  当 serve 会话完成一个含工具调用的回合且 audit_enabled=true
  那么 审计文件新增记录、凭证形状字段为 redacted 标记而非原文

场景: 落盘失败不伤会话
  测试:
    过滤: test_audit_write_failure_warns_only
    层级: 集成
  当 审计目标目录被置为不可写后驱动回合
  那么 启动警告一条且回合与 WS 响应完全不受影响

场景: 开关关闭零写入
  测试:
    过滤: test_audit_disabled_zero_files
    层级: 集成
  当 audit_enabled=false 时驱动 serve 回合
  那么 审计目录零新增文件

### Rule: export-cli — 导出命令入口

场景: 导出既有会话（critical）
  标签: critical
  测试:
    过滤: test_audit_export_command_writes_file
    层级: 集成
  当 对一份预置会话执行 audit 导出命令并指定输出路径
  那么 文件生成、头行齐全、敏感形状全部脱敏（与 serve 路径同源投影）

场景: 导出文件模式显式校验
  测试:
    过滤: test_audit_export_file_output_shape
    层级: 单元
  当 分别指定 --out 路径与省略该参数执行导出
  那么 前者写指定文件后者落默认目录，两者均产生含头行的完整审计文件

场景: 缺参会话分类报错
  测试:
    过滤: test_audit_export_missing_session_classified
    层级: 单元
  当 导出不存在与会话 id
  那么 返回分类错误并列出可用会话提示，不产生空文件

### Rule: closure-guards — 暗坑排除守卫

场景: 投影消费孤儿归零守卫（critical）
  标签: critical
  测试:
    过滤: test_audit_log_has_production_consumer_structural
    层级: 守卫
  当 扫描 AuditLog/AuditRecord 外部生产引用
  那么 server/cli 生产段存在真实调用点（P-07 排除机械化）

场景: 双入口同源守卫
  测试:
    过滤: test_two_entries_share_single_projection_structural
    层级: 守卫
  当 对比两入口的投影调用形态
  那么 均经 shadow-audit 公开 API 单点，无第二套脱敏实现

## 排除范围

- 审计检索界面、轮转与保留策略
- 远程上报与多机汇聚
