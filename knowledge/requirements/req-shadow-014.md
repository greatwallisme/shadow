---
kind: requirement
id: REQ-SHADOW-014
title: "跨会话记忆"
liveness: auto
status: accepted
tags: [functional, memory]
---

## Problem

跨会话记忆以结构化 markdown 文件实现（MEMORY.md 索引 + 主题文件 + auto-dream 收敛），明确排除向量召回。

## Requirements

[REQ-SHADOW-014] shadow MUST 提供结构化 markdown 记忆：MEMORY.md 索引 + 主题文件 + type 分类。

[REQ-SHADOW-014] 会话 MUST 自动沉淀记忆（fork 受限子代理），且支持 /dream 手动与空闲自动双触发收敛。

[REQ-SHADOW-014] 记忆召回 MUST NOT 引入 embedding / 向量存储 / 语义检索。

## Scenarios

Scenario: 自动沉淀
  Given 一个结束的会话包含纠错与偏好
  When 会话查询循环结束
  Then 记忆目录出现新主题文件且 MEMORY.md 索引行数不超过上限

Scenario: dream 收敛
  Given 记忆目录存在冗余与矛盾条目
  When 触发 /dream
  Then 执行 Orient/Gather/Consolidate/Prune 四阶段且索引压回上限（输出收敛结果）

Scenario: 无向量依赖
  Given 依赖清单
  When 检索 embedding / 向量数据库依赖
  Then 依赖清单（文件）中不存在 embedding 依赖

## Dependencies

None.

## Source Trace

- doc/prd.md#section-8.5: 跨会话记忆
- /root/project/reference/claude-code/packages/memory (memdir / dream)
- doc/prd.md#section-1.3: 排除向量记忆

## Open Questions

None.
