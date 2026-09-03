spec: task
name: "shadow-023-project-instruction-files"
inherits: project
tags: [m2, instruction-files, agents-md]
depends: [shadow-005-cache-discipline, shadow-008-config-layer]
estimate: 4d
satisfies: [REQ-SHADOW-024]
---
## 意图

实现项目指令文件覆盖层：`.shadow/AGENTS.md` / `CLAUDE.md` 发现、优先级、传递包含、路径限定与信任门控。
用户指令覆盖模型默认行为，且作为稳定前缀注入系统提示（§7.1）。

## 已定决策

- 发现：项目级 `.shadow/AGENTS.md`（cwd 到 git root 逐级）+ 全局 `~/.shadow/AGENTS.md`；兼容 `CLAUDE.md` / `AGENTS.md` 既有约定
- git root 探测单源（2026-09-03 评审定夺）：`.git` 向上链探测统一经
  shadow-protocol 导出 `git_repository_root` 引用（158 环境块同源），
  本 crate 私有 walk-up 副本收敛删除
- 优先级：全局 < 项目 < 工作区（越靠近 cwd 越高）
- 传递包含：`@import` 引用文件递归展开；路径范围限定仅作用于匹配路径的工具调用
- 注入：作为稳定前缀注入系统提示（`prefix_inject`）；变更视为系统提示变化触发缓存重建
- 信任门控：项目未信任前不加载项目指令文件（`projectTrust`）

## 边界

### 允许修改
- crates/shadow-instructions/**
- crates/shadow-protocol/src/**（git root 探测单源 `git_repository_root`
  导出落点，158 同轮收敛）

### 禁止做
- 不加载未信任项目的指令文件
- 不把指令文件注入到非稳定前缀位置
- 不展开不存在的 `@import` 引用而不报错

## 完成条件

### Rule: discovery — 发现

场景: 逐级发现（critical）
  标签: critical
  测试:
    过滤: test_hierarchical_discovery
    层级: 集成
  假设 cwd 下有多级目录且逐级含 AGENTS.md
  当 会话启动
  那么 从 cwd 到 git root 逐级收集指令文件

场景: 全局与项目合并
  测试:
    过滤: test_global_and_project_merge
    层级: 集成
  假设 全局与项目均含指令文件
  当 构建系统提示前缀
  那么 两者均注入且全局内容在前

### Rule: precedence — 优先级

场景: 全局小于项目小于工作区
  测试:
    过滤: test_instruction_precedence
    层级: 集成
  假设 全局、项目、工作区均含同主题指令
  当 合并
  那么 工作区优先于项目优先于全局

场景: @import 传递包含
  测试:
    过滤: test_at_import_transitive
    层级: 单元
  假设 指令文件含 `@import` 引用另一文件
  当 解析
  那么 被引用内容被展开且多层递归展开

场景: 缺失引用报错
  测试:
    过滤: test_missing_import_errors
    层级: 单元
  假设 `@import` 指向不存在的文件
  当 解析
  那么 返回明确错误且不部分注入

### Rule: injection — 注入

场景: 稳定前缀注入
  测试:
    过滤: test_stable_prefix_injection
    层级: 单元
  假设 指令文件未变化
  当 跨轮构建系统提示
  那么 `prefix_inject` 前缀字节不变

场景: 变更触发缓存重建
  测试:
    过滤: test_change_triggers_cache_rebuild
    层级: 单元
  假设 指令文件内容变更
  当 下一轮请求
  那么 前缀重建且变更归因可诊断

### Rule: trust — 信任

场景: 未信任项目不加载
  测试:
    过滤: test_untrusted_project_not_loaded
    层级: 单元
  假设 项目未被信任
  当 会话启动
  那么 项目指令文件不注入且不读取（`projectTrust` 生效）
