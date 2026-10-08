spec: task
name: "shadow-165-m4-audit-production-entry"
inherits: project
tags: [m4, review-fix, audit, server, cli, done]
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
  `<project_root>/.shadow/audit/<session_id>.jsonl`（审计随被审计项目走，
  用户定夺 2026-09-01 原地修订——原 `<base>/projects/<sanitized>/audit/`
  用户级聚合形状废除，`audit_log_path(project_root, session_id)` 两参单源；
  项目根由 CLI 装配传入 `ServeHarness::new`，server 内不再自行解析
  cwd——评审修复轮定案）；写入失败仅警告不中断会话；
  [serve] audit_enabled 默认 true
- 开关解析单点：`shadow-config` 新增 `serve_audit_enabled_from_config`
  （布尔/布尔串 crate 约定，非布尔分类报错）；`serve.*` 不是安全键——
  审计开关只影响可观测面写入，无执行语义，项目层可配（Audit 安全键族
  只覆盖既有 `audit.*` 键，本合约不改其分类）。非布尔值是**分类启动失败**
  （139 type-strict 纪律，评审修复轮定案）——默认开启的合规面不得因拼错
  值静默关闭；开关为 false 时降级为禁用（审计面落项目内，无目录解析臂，
  旧「无全局目录仅警告禁用」分支随路径修订删除）
- 入口二导出命令：shadow audit <session-id> [--out 路径]——读 rollout 会话
  经同一投影生成审计文件；缺参会话列表提示；目标不可写返回分类错误。
  存在性守卫用 `symlink_metadata`（139 同款：悬空符号链接也算存在，
  写绝不跟链——评审修复轮定案，与 `config --init` 同族守卫同源）
- 头行单源：头行（format/version/session_id/generated_at）由
  `shadow-audit` 新增 `AuditLog::header_line` 公开构造（format 字面量
  shadow-audit 单点），CLI 导出与 serve 落盘共用；生成时间用 chrono
  RFC 3339，shadow-audit 增 chrono 依赖。头行**归属审计日志自身**：
  `AuditLog::with_header` 预装头行、写入路径在当前文件首条记录前冲刷，
  文件被外部分删（轮转）后重开文件自动补回头行（评审修复轮定案，
  取代消费者侧逐回合 metadata 探测）
- 导出数据面：读会话用 `SessionStore::load`（无父链前缀，文件本身语义）
  而非 `resume`（fork 链拼接属会话语义，非导出语义）；行组装单面在
  `shadow_audit::AuditLog::export_bytes`——**每行换行终结**（与 serve 侧
  `writeln!` 字节形状一致，评审修复轮定案）；会话枚举单面
  `SessionStore::session_ids`（store 持有枚举规则，评审修复轮定案）
- CLI 表面版本化：`audit` 新子命令按合约 034 走版本化——冻结快照
  `cli_surface()` snapshot_version 2→3 且 commands 增 audit 条目（--out），
  `live_surface` 同步，`shipped_changelog()` 登记 Surface::Cli v3
  （additive 命令，无数据迁移）
- 投影单源：两入口只调 shadow-audit 公开投影 API，不复制脱敏规则
  （SENSITIVE_KEYS 单源纪律）；redaction 形状由 119 既有场景继续守护
- 审计文件含头行与逐事件记录，与库 AppendOutcome 语义一致。批次内单条
  失败只警告该条并**继续尝试余条**（评审修复轮定案：磁盘故障不得使投影
  超出已警告的一条之外再静默缩短）
- 审计文件私密性：目录 0700、文件 0600（unix），与会话存储 046 纪律同族
  （评审修复轮定案：审计面不得比它投影的数据面更可读）
- 全局信任旗标拒绝单点：`--resume`/`--no-approve` 的逐命令拒绝统一在
  `reject_unsupported_flags` 一个守卫函数（评审修复轮定案：消除第 7 份
  拷贝与 rpc/其余命令拒绝子集漂移）
<!-- lint-ack: decision-coverage — 由导出与落盘两场景的头行断言覆盖 -->

## 边界

### 允许修改
<!-- 路径必须为纯 glob（边界校验器逐行匹配）。范围说明：server 侧 driver.rs
   （ServeHarness 审计挂载）+ lib.rs（ServeState 携带审计句柄）+ serve.rs 新增；
   cli 侧 lib.rs（Command::Audit 分派）、serve.rs（装配挂载）、run.rs（共享
   辅助）、main.rs 不改（分派全在库内，009 既定）；config 侧新增 serve 开关
   解析；contract 侧冻结快照 v3 与 changelog 登记（134 先例）；测试文件为
   server/serve.rs 与 cli/cli.rs 扩展；Cargo.toml 两处依赖；shadow.toml.example
   增 [serve] 段；评审修复轮增补：shadow-audit/src/lib.rs（头行归属+私密
   创建+export_bytes）、shadow-rollout/src/store.rs（session_ids/root 单面）、
   shadow-server/Cargo.toml（移除 instructions 死边）、specs 末项为本合约
   自身修订 -->
- crates/shadow-server/src/**
- crates/shadow-server/tests/serve.rs
- crates/shadow-server/Cargo.toml
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/serve.rs
- crates/shadow-cli/tests/cli.rs
- crates/shadow-config/src/lib.rs
- crates/shadow-contract/src/cli.rs
- crates/shadow-contract/src/versioning.rs
- crates/shadow-cli/Cargo.toml
- crates/shadow-audit/src/lib.rs
- crates/shadow-audit/Cargo.toml
- crates/shadow-rollout/src/store.rs
- shadow.toml.example
- specs/shadow-165-*.spec.md

### 禁止做
- 不在 shadow-audit 之外自建第二套脱敏清单或投影逻辑
- 不改既有审计记录 wire 形状（031 快照面）
- 审计失败不得反向影响会话执行路径
- 不改其余 CLI 命令的 flags/语义（run/rpc/serve/config/doctor/reload 冻结不动）
- 不允许 audit 导出覆盖已存在文件（`symlink_metadata` 判存在即分类报错
  退出，写不跟链）
- 不允许把审计写入改为 fire-and-forget spawn（批次落盘同步投影，写入顺序
  必须与会话文件一致——审计文件是会话文件的投影，乱序即失真）
- 不允许审计文件/目录按默认 umask 落盘（评审修复轮新增：unix 0700/0600）
- 不允许消费者侧自判头行时机（评审修复轮新增：头行由 AuditLog 持有，
  禁止回到逐回合 metadata 探测形态）
- shadow-server 不得新增装配面依赖（评审修复轮新增：开关解析在 CLI，
  server 只接 `bool` 与项目根参数）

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
    （2026-10-05 批2修订：导出文件权限与 serve 面对齐——目录 0700、文件 0600
    （第三方复审 AU-3：旧实现 create_dir_all/fs::write 默认 0755/0644，审计导出
    经 umask 落成组可读，与 031 私密语义矛盾），配 mode 断言测试）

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

### Rule: review-hardening — 评审修复轮守卫（2026-08-29）

场景: 头行归属日志自身
  测试:
    过滤: test_with_header_writes_header_before_first_record
    层级: 单元
  当 with_header 预装头行后追加记录
  那么 头行先于记录落盘、全文件仅一处头行且逐行换行终结

场景: 外部删除后头行自愈
  测试:
    过滤: test_header_re_armed_after_external_removal
    层级: 单元
  当 审计文件在会话中被外部分删后继续追加
  那么 文件被重建且新文件以头行开头（记录不得落入无头文件）

场景: 导出字节面换行终结
  测试:
    过滤: test_export_bytes_newline_terminated
    层级: 单元
  当 export_bytes 组装导出行
  那么 输出以换行终结（与 serve writeln! 字节形状一致）

场景: 结构守卫钉头行单源词汇
  测试:
    过滤: test_audit_log_has_production_consumer_structural
    层级: 守卫
  当 扫描 driver 生产段
  那么 头行来自 AuditLog::with_header 且无 needs_header 逐回合探测
