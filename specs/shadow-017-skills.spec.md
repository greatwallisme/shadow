spec: task
name: "shadow-017-skills"
inherits: project
tags: [m2, skills, agent-skills]
depends: [shadow-002-core-loop, shadow-015-lua-runtime]
estimate: 4d
satisfies: [REQ-SHADOW-012]
---
## 意图

实现 Agent Skills 规范：SKILL.md + frontmatter + 发现 + `skill_listing` 增量注入 + 条件 skill + 双门控。
skill 描述以附件注入 user 轮而非静态 system prompt，保证前缀稳定（§7.1）。

## 已定决策

- 格式：`.shadow/skills/<name>/SKILL.md`，frontmatter 含 `name` / `description` / `when_to_use` / `version` / `allowed-tools` / `paths` 等字段
- 发现：项目级 `.shadow/skills/`（cwd 到 git root）+ 全局 `~/.shadow/skills/` + 插件提供
- git root 探测单源（2026-09-03 评审定夺）：`.git` 向上链探测统一经
  shadow-protocol 导出 `git_repository_root` 引用（158 环境块同源），
  本 crate 私有 walk-up 副本收敛删除
- 注入：skill 描述以 `skill_listing` 附件注入 user 轮，`sentSkillNames` 去重防重发
- 变更后 `resetSentSkillNames()` 让下一轮增量宣告新增/变更
- 条件 skill：`paths`（gitignore 式）文件匹配才激活
- 双门控：`user-invocable` 与 `disable-model-invocation`
- 附带脚本可为 Lua（贯通 015/016）
<!-- lint-ack: decision-coverage — skill 附带 Lua 脚本经 015/016 运行时执行，本合约仅声明能力存在 -->

## 边界

### 允许修改
- crates/shadow-skills/**
- crates/shadow-protocol/src/**（git root 探测单源 `git_repository_root`
  导出落点，158 同轮收敛）

### 禁止做
- 不把 skill 描述写入静态 system prompt
- 不绕过 `sentSkillNames` 去重重发已注入描述
- 不把不可信 skill 脚本直呼系统 API

## 完成条件

### Rule: discovery — 发现

场景: 项目级 skill 发现（critical）
  标签: critical
  测试:
    过滤: test_project_skill_discovery
    层级: 集成
  假设 项目含 `.shadow/skills/<name>/SKILL.md`
  当 会话启动
  那么 skill 被发现且可被注入

场景: 条件 skill 按 paths 激活
  测试:
    过滤: test_conditional_skill_paths
    层级: 单元
  假设 skill 声明 `paths` 匹配某文件
  当 检查该文件匹配
  那么 skill 激活；不匹配文件则不激活

### Rule: injection — 注入

场景: skill_listing 增量注入
  测试:
    过滤: test_skill_listing_incremental_inject
    层级: 单元
  假设 会话进行中
  当 注入 skill 描述
  那么 以 `skill_listing` 附件进 user 轮且经 `sentSkillNames` 去重

场景: 变更后增量宣告
  测试:
    过滤: test_skill_change_incremental_announce
    层级: 单元
  假设 一个已注入的 skill 内容变更
  当 触发热加载
  那么 下一轮仅宣告变更项，不重发未变 skill

### Rule: gating — 门控

场景: 双门控生效
  测试:
    过滤: test_dual_invocation_gate
    层级: 单元
  假设 skill 设置 `disable-model-invocation`
  当 模型尝试自动调用
  那么 仅 `/skill-name` 显式调用可触发

场景: 无效 frontmatter 被拒绝
  测试:
    过滤: test_invalid_frontmatter_rejected
    层级: 单元
  假设 SKILL.md 缺 `description` 或 frontmatter 非法
  当 解析
  那么 返回解析错误且 skill 不激活
