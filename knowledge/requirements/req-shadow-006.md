---
kind: requirement
id: REQ-SHADOW-006
title: "稳态缓存命中率"
liveness: auto
status: accepted
tags: [non_functional, cache]
---

## Problem

稳态缓存命中率 ≥ 99% 是 shadow 在「极速 + 低成本」上的硬性工程质量目标，必须可测可回归，而非信仰。

## Requirements

[REQ-SHADOW-006] 稳态 token 缓存命中率 MUST 大于等于 99%，剔除首次请求与压缩后首请求（口径见 PRD §7.0）。

[REQ-SHADOW-006] 缓存命中率 MUST 可按各 provider 的 usage 字段映射度量。

## Scenarios

Scenario: 稳态命中率达标
  Given 活动会话 + mock provider + 录制转录，无超时 idle 间隙
  When 按会话滚动窗口计算稳态命中率
  Then 返回命中率大于等于 0.99

Scenario: 压缩不引入额外缓存写入
  Given 一个触发压缩的会话
  When 检查压缩请求的缓存写标记
  Then 响应：压缩摘要请求复用父会话前缀且不写入独立缓存尾

## Dependencies

- REQ-SHADOW-008

## Source Trace

- doc/prd.md#section-7.0: 硬性验收目标
- api-docs.deepseek.com/guides/kv_cache
- platform.claude.com/docs/en/build-with-claude/prompt-caching

## Open Questions

None.
