spec: task
name: "shadow-019-config-hot-reload"
inherits: project
tags: [m2, config, hot-reload]
depends: [shadow-008-config-layer, shadow-017-skills, shadow-018-agents, shadow-013-hooks-system]
estimate: 5d
satisfies: [REQ-SHADOW-012]
---
## 意图

实现配置与扩展的热加载：watch 文件监听 + `/reload` 双触发，按作用域区分热加载 / 即时生效 / 重启，
进行中的工作不打断，变更触发缓存前缀重建。

## 已定决策

- 双触发：文件监听自动重载 + 手动 `/reload`
- 作用域：热加载（skills / agents / hooks / slash-commands / 插件）；即时生效（`shadow.toml` 权限类键、settings.env）；重启（provider key 等安全键、沙箱初始化）
- 进行中的子代理不打断，下次 spawn 用新定义；已注入 skill 下一轮生效
- 缓存联动：工具集/系统提示变化 → `prefix_rebuild`；仅 Anthropic 触发后台预热并提示
- 变更摘要：`/reload` 输出新增/修改/删除的 skill / agent / 插件数量
- watch 参数：settings `depth:0`、1s 稳定阈值；skills/agents `depth:2`、300ms 防抖；Rust 用 notify crate

## 边界

### 允许修改
- crates/shadow-config/src/reload/**

### 禁止做
- 不在进行中打断正在运行的子代理
- 不静默重建缓存而不提示归因
- 不把安全键变更列为即时生效

## 完成条件

### Rule: reload-trigger — 触发

场景: watch 自动重载（critical）
  标签: critical
  测试:
    过滤: test_watch_auto_reload
    层级: 集成
  假设 修改一个 skill 文件
  当 watch 监听到变更（稳定阈值后）
  那么 变更生效且无重复触发

场景: /reload 手动重载
  测试:
    过滤: test_manual_reload
    层级: 集成
  假设 运行中的会话
  当 执行 `/reload`
  那么 输出新增/修改/删除的变更摘要

### Rule: reload-scope — 作用域

场景: 权限键即时生效
  测试:
    过滤: test_permission_keys_apply_immediately
    层级: 集成
  假设 修改 `shadow.toml` 权限类键
  当 重载
  那么 下一项权限决策立即生效

场景: 进行中子代理不打断
  测试:
    过滤: test_running_subagent_not_interrupted
    层级: 集成
  假设 一个运行中的子代理
  当 重载 agent 定义
  那么 子代理按旧定义跑完，下次 spawn 用新定义

场景: 缓存前缀重建
  测试:
    过滤: test_cache_prefix_rebuild_on_reload
    层级: 单元
  假设 工具集或系统提示变更
  当 重载
  那么 下一轮请求 `prefix_rebuild` 且变更归因可诊断

### Rule: reload-report — 报告与安全

场景: 变更摘要输出
  测试:
    过滤: test_reload_change_summary
    层级: 单元
  假设 变更了 1 个 skill、删除 1 个 agent
  当 执行 `/reload`
  那么 摘要含 1 新增 1 删除

场景: 无效变更被拒绝
  测试:
    过滤: test_invalid_change_rejected
    层级: 单元
  假设 一个非法 skill frontmatter 变更
  当 重载
  那么 变更被拒绝且旧定义保持生效

## 排除范围

- Feature Flags（合约 024）
- 项目指令文件注入（合约 023）
