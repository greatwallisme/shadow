spec: task
name: "shadow-179-m5-post-compact-file-restore"
inherits: project
tags: [m5, compaction, file-restore, done]
depends: [shadow-027-compaction]
estimate: 2d
satisfies: [REQ-SHADOW-008]
---
## 意图

post-compact 文件恢复（对照 CC 取证后的能力缺口 F2，用户定夺并入本轮）：
压缩重建上下文（全量 / session-memory 轮）完成后，会话近期读过 / 改过的
真实文件自动重新读回消息尾部，让模型无需依赖摘要转述即可续作。
codex 无此机制、以 keep_region 原文预算替代（shadow 已有同构替代），
故恢复面以 CC 为验收口径但预算从严。

## 已定决策

- 触发点：仅全量与 session-memory 策略重建轮（含 auto 与 manual）完成后，
  在重建消息尾部追加恢复内容；micro 轮不触发（tail 未被重建）
- 恢复对象：`FileState.read` 与 `FileState.modified` 的并集，按最近使用序
  （2026-10-05 批2修订：`FileState` 另存按事件序的去重副本承载「最近使用序」——
  `file_state_from_events` 的字典序 `sort()` 只作公告确定性面，不得作恢复顺序源
  （第三方复审 C-2：旧实现恢复序=字典序倒序，目录前缀深的路径恒优先于真正刚读的路径）；
  同批：live 期间 spill 产生点（`emit_outcome_results` 迭代 outcomes 处）O(1) 增量登记
  `Spilled { path }` 进 `self.file_state.read`（第三方复审 C-5，用户定夺=产生点顺手登记，
  非回合收尾刷新亦非 compact 前重建）——新会话自动压缩的 179 恢复从生产不可达变为即时正确）
  取最多 `POST_COMPACT_RESTORE_MAX_FILES = 5` 个
- 恢复形态：逐文件一条 user 消息，头部
  `Contents of <path> (restored after compaction):` 加文件正文，经
  shadow-sanitize 数据边界包裹（与 read 工具输出同面）
- 预算：总预算 `POST_COMPACT_RESTORE_TOKEN_BUDGET = 50_000` tokens，
  单文件帽 `POST_COMPACT_RESTORE_TOKENS_PER_FILE = 5_000`（超帽截断）；
  预算内贪心保留，超预算文件跳过不注入
- 恢复内容与摘要独立计费：恢复消息不占 `SUMMARY_CAP_TOKENS`，受独立预算
- 同一压缩轮内已恢复路径不重复注入
- 三平台同源：std::fs 读取，无平台分支
- 读取失败（文件已删 / 无权限）逐文件跳过不注入，不阻断压缩轮
- 恢复消息对 auto 阈值判定可见：计入 `used_tokens`（恢复推高下一轮触发点
  是预期行为——总帽保证推高量不超过 50k，且全量轮后 token 总量已大幅下降）
- [179 修订 2026-09-02 b5a00b6 评审] `Spilled` 路径读取走编码单源解码
  （b5a00b6 评审 C2）：`FileState.read` 的生产来源是溢出工具结果的
  `file://` 百分号编码 URL（`file_state_from_events`），恢复读取侧必须经
  `file_url_path` 解码（剥 scheme + %XX 解码 + Windows `/C:/` 折叠），
  禁止 `Path::new(url)` 直读 URL 字面串（后者读的永远是 `file:` 相对目录，
  恢复面在生产输入上恒空转）
- [179 修订 2026-09-02 b5a00b6 评审] manual /compact 与 auto 同权恢复
  （b5a00b6 评审 C5）：手动轮是同一重建策略，`compact_session` 应用同一
  `restore_messages`；CLI `/compact` 执行臂透传真 `file_state`
  （事件派生，与循环装配点同源），禁止传空 `FileState::default()` 令恢复
  无米下锅

## 边界

### Allowed Changes
- crates/shadow-core/src/compaction/**
- crates/shadow-core/src/agent/mod.rs（仅重建应用点调用恢复与恢复消息事件面）
- crates/shadow-cli/src/interactive.rs（/compact 执行臂透传）

### Forbidden
- 不恢复 FileState 之外的文件（禁止扫描磁盘补全清单）
- 不在 micro 轮注入恢复消息
- 恢复内容禁止绕过 shadow-sanitize 数据边界包裹
- 恢复面禁止实现为一次性内部请求（恢复消息随主会话请求正常收发）
- [2026-10-05 批2修订] 恢复顺序禁止以字典序为源（最近使用序=事件序副本；
  公告文本可另用排序副本保 118 确定性，两副本各归其位）
- [2026-10-05 批2修订] file_state 的 live 增量登记禁止在回合收尾整体刷新或
  compact 前全量重建（定夺=spill 产生点 O(1) 登记，零重建零扫描）

## 完成条件

### Rule: post-compact-restore — 压缩后文件恢复
<!-- lint-ack: decision-coverage — 恢复形态由 critical 场景的 `Contents of <path> (restored after compaction):` 头部断言覆盖；预算帽由「文件数帽与预算帽」场景逐常量断言覆盖；轮内去重由同场景至多 5 文件的并集去重语义覆盖；三平台同源（std::fs、无平台分支）为交付范围声明非行为契约（002/022 同例）；读取失败跳过由「读取失败跳过不阻断」场景覆盖 -->

场景: 压缩后自动恢复最近读过的文件（critical）
  标签: critical
  测试:
    过滤: test_post_compact_restores_recent_files
    层级: 单元
  假设 `FileState.read` 集合有 3 个现存文件
  当 全量压缩轮完成
  那么 重建消息尾部出现 3 条恢复消息且路径与顺序符合最近使用序
  并且 每条恢复消息头部为 `Contents of <path> (restored after compaction):` 形态

场景: 文件数帽与预算帽
  测试:
    过滤: test_post_compact_restore_budget_caps
    层级: 单元
  假设 `FileState.read` 集合有 6 个文件且其中一个内容超过
    `POST_COMPACT_RESTORE_TOKENS_PER_FILE`
  当 恢复执行
  那么 至多 `POST_COMPACT_RESTORE_MAX_FILES` 个文件注入、超帽文件截断、
    `POST_COMPACT_RESTORE_TOKEN_BUDGET` 预算外文件跳过

场景: 读取失败跳过不阻断
  测试:
    过滤: test_post_compact_restore_skips_missing_files
    层级: 单元
  假设 `FileState.read` 集合中一个文件已不存在（读取失败）
  当 恢复执行
  那么 该文件跳过、其余文件照常注入、压缩轮正常完成

场景: micro 轮不触发恢复
  测试:
    过滤: test_post_compact_restore_not_on_micro_round
    层级: 单元
  假设 时间基微压缩轮完成
  当 处理
  那么 无恢复消息注入

场景: 恢复内容过 sanitize 包裹
  测试:
    过滤: test_post_compact_restore_sanitized
    层级: 单元
  假设 恢复文件内容含注入模式文本
  当 注入重建上下文
  那么 内容经 shadow-sanitize 数据边界包裹后进入消息

场景: `file://` 溢出路径解码后读取（179 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_post_compact_restore_resolves_file_urls
    层级: 单元
  假设 `FileState.read` 集合为生产形状的 `file://` 百分号编码 URL（含空格路径）
  当 恢复读取执行
  那么 URL 解码回真实文件并成功读回正文（解码与 `file_url` 编码互逆）

场景: manual /compact 同权恢复（179 修订 2026-09-02 b5a00b6 评审）
  测试:
    过滤: test_manual_compact_restores_recent_files
    层级: 单元
  假设 `FileState.read` 集合有一个现存文件
  当 手动 `/compact` 轮完成
  那么 重建消息尾部出现恢复消息（与 auto 轮同一 `restore_messages` 应用）

场景: 恢复消息计入 auto 阈值判定
  测试:
    过滤: test_post_compact_restore_counts_toward_threshold
    层级: 单元
  假设 恢复注入了若干文件（不占 `SUMMARY_CAP_TOKENS`、独立计费）
  当 下回合 auto 阈值判定
  那么 used_tokens 含恢复消息估算值

## 排除范围

- 文件恢复的 timeline 卡片呈现（恢复消息走既有 user 消息渲染面）
- CC 的 skill 重注入与 transcript 路径指针（shadow 无对应机制面，另立项）
- 跨会话持久化的恢复状态（FileState 已由会话事件重建，无新增持久面）
