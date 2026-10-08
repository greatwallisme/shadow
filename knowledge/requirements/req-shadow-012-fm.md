---
kind: requirement
id: REQ-SHADOW-012-FM
title: "扩展体系 frontmatter 单源面"
liveness: auto
status: accepted
tags: [functional, extension]
---

## Problem

扩展体系（REQ-SHADOW-012）按 capability 归属拆分的 frontmatter 单源面：markdown
frontmatter 切分为 skills / agents / instructions 三家共用的单源机制，落在 shadow-frontmatter。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-012-FM] markdown frontmatter 切分 MUST 单源：解析严格性（非法 frontmatter 拒绝）与切分语义全库一致。

## Scenarios

Scenario: 非法 frontmatter 拒绝
  Given 一个 frontmatter 非法的 markdown 文件
  When 解析
  Then 返回解析错误且不静默失活（输出错误）

Scenario: 切分语义基线
  Given 混合行尾 / BOM / 无尾换行等边界形态
  When 切分
  Then 行为符合切分语义基线（输出切分结果）

## Dependencies

- REQ-SHADOW-012

## Source Trace

- REQ-SHADOW-012 分层拆分（2026-10-09 M4 需求治理，plan gate multiple-specs 治理）
- specs/capabilities/shadow-frontmatter.spec.md

## Open Questions

None.
