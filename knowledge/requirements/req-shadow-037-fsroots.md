---
kind: requirement
id: REQ-SHADOW-037-FSROOTS
title: "lua shadow.fs/shadow.glob 多根访问面"
liveness: auto
status: accepted
tags: [functional, lua, sandbox, config]
---

## Problem

lua 工具面可用性再设计（REQ-SHADOW-037）按面拆分的文件访问根面：`shadow.fs`/`shadow.glob` 访问根=
脚本所在目录且拒绝 `..`，项目脚本读不到任何项目源码，主用例（工具处理项目代码）不成立。本面把单根
放宽为有序根序列（脚本目录 + 会话项目根 + 可配置追加根），保留逐组件 symlink 走查与路径形状校验。
父需求保留条款与溯源；满足面恰好一份 capability。

## Requirements

[REQ-SHADOW-037-FSROOTS] `shadow.fs` 与 `shadow.glob` MUST 以有序根序列解析路径：主根=脚本所在
目录（保持第一位），其后为会话项目根，`lua.fs_roots` 配置条目追加其后。

[REQ-SHADOW-037-FSROOTS] 读面（read_file/list_dir/glob）MUST 依序试根，首个存在且界内者胜，全不存在
MUST 具名报错；写面（write_file）对已存在文件 MUST 就地写（与读面同序），对全新路径 MUST 落主根。

[REQ-SHADOW-037-FSROOTS] 逐组件 symlink 走查 MUST 保留并作用于每一根（界内 link 链下探逃逸仍拒）；
路径形状校验（`..` 成分、绝对路径、盘符前缀具名拒绝）MUST 不回归。

[REQ-SHADOW-037-FSROOTS] `lua.fs_roots`（非空字符串数组）MUST 视为安全键：仅操作员层可设，project
层设置 MUST 被剥除并记 SecurityViolation；条目接受绝对路径或相对会话项目根的相对路径。

[REQ-SHADOW-037-FSROOTS] fs_roots 条目 MUST 在装配期解析为已存在的目录，否则具名错误使会话构建
失败（静默跳过 = 无诊断地收窄脚本文件视野，与限额的「不静默取缺省」同语义）。

[REQ-SHADOW-037-FSROOTS] 全部根不可读时，读面与 glob 面 MUST 出具名错误（根消失不得误报为
路径缺失，glob 不得降级为静默空结果）；部分根不可读时照常依序试其余根。

## Scenarios

Scenario: 跨根读项目文件
  Given 项目脚本位于 .shadow/lua/ 且项目根存在 src/lib.rs
  When 脚本 shadow.fs.read_file("src/lib.rs")
  Then 读到项目根下该文件内容

Scenario: 已有项目文件就地写
  Given 项目根存在 notes.txt
  When 项目脚本 shadow.fs.write_file("notes.txt", 新内容)
  Then 原位置文件被更新（不在脚本目录产生副本）

Scenario: 全新路径落主根
  When 项目脚本 shadow.fs.write_file("brand-new.txt", 内容)
  Then 文件落在脚本目录（主根）而非项目根

Scenario: symlink 逐根走查
  Given 脚本目录内 link 指向两根之外的文件、项目根内另有正常文件
  When 经 link 读外部文件与直接读项目根文件
  Then link 读取被拒且项目根文件读取成功

Scenario: fs_roots 追加根生效
  Given 配置 lua.fs_roots=["assets"]
  When 脚本读写 assets 目录下文件
  Then 追加根下读写成功

Scenario: fs_roots 安全键剥除
  Given project 层 shadow.toml 设置 lua.fs_roots
  When 配置合并
  Then 该键被剥除并记录 SecurityViolation

Scenario: glob 跨根展开
  Given 脚本目录与项目根各含匹配文件
  When shadow.glob.expand("*.lua")
  Then 两根下匹配结果均在列（根相对路径形态，跨根同名合并去重）

Scenario: 逃逸形状仍拒
  When read_file("../x")、read_file("/etc/passwd") 或盘符前缀路径
  Then 具名拒绝（既有语义不回归）

Scenario: fs_roots 不存在条目启动即拒
  Given 配置 lua.fs_roots=["no-such-root"]
  When 会话构建
  Then 具名错误（含键名与解析路径），会话构建失败

Scenario: 全根不可读具名报错
  Given 根序列全部不可读（目录被移除）
  When read_file 与 glob.expand
  Then 均出具名「根不可读」错误（非 not-found、非空结果）

## Dependencies

- REQ-SHADOW-037

## Source Trace

- 父需求 REQ-SHADOW-037 分面拆分（2026-10-10，033/036 先例）
- crates/shadow-lua/stdlib/fs.rs:149-211（resolve 单根实现与 canonical_within 走查，改造基础）
- crates/shadow-config/src/layers.rs（is_security_key / strip_security_keys 安全键机制）
- specs/capabilities/shadow-lua.spec.md: fs-roots
- crates/shadow-lua/README.md:93、97、120-121（文档面随迁）

## Open Questions

None.
