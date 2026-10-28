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
MUST 具名报错。写面（write_file）MUST 按三分支定落点，依序为：①目标已存在且界内 → 就地写
（与读面同序）；②目标父目录已存在且为目录并界内 → 写在那个父目录下；③其余 → 落主根。

[REQ-SHADOW-037-FSROOTS] 分支② MUST 单独判定父目录的真实存在且为目录，不得仅依赖逐组件界内走查
（该走查对首个不存在的成分返回「已验证的界内前缀成立」，单靠它会让分支②吞掉分支③，使全部平坦
新路径误落父目录）。

[REQ-SHADOW-037-FSROOTS] 目录创建面 `shadow.fs.mkdir(path)` MUST 存在，且：
  - 形状校验与读/写面同一份（`..` 成分、绝对路径、盘符前缀一律具名拒绝，不得放宽）；
  - 可一次创建多级；
  - **锚点**：当路径中没有任何已存在的成分可供观察时，创建 MUST 锚定会话项目根（根序列第 1 位，
    即 `roots[1]`；根序列只有一项时退化为 `roots[0]`）。当某个根已持有该父目录时按读面根序取首个。
    原则——可观察的写沿用读面根序，不可观察的创建必须声明锚点，项目根即项目产物的声明锚点；
  - 先把**最深的已存在前缀**整体 canonicalize 并验证界内，再逐级 `create_dir` 创建，每建完一级
    MUST 重新 canonicalize 复验（`..`/逃逸/非目录即拒）；
  - 任一级失败或被拒时，MUST 回滚本次调用已创建的级（已存在的目录不得被删除）；
  - 已存在的目录 MUST 视为成功（幂等）；已存在的非目录 MUST 具名报错。

[REQ-SHADOW-037-FSROOTS] 写面（write_file）与目录创建面（mkdir）MUST 共用一份**敏感路径判定**，
命中即具名报错拒绝，覆盖三档：①执行面 `.git/hooks/**`、`.git/config`；②凭据 `vault.enc`
（任一层）、`.shadow.local/**`；③取证面 `.shadow/sessions/**`、`.shadow/audit/**`。判定 MUST 为
**路径成分级**（`my.git` 不得命中）、MUST 大小写不敏感（NTFS 语义，`.GIT` 同样命中）、MUST 在
canonicalize 之后进行（界内符号链接不得洗白路径）。读面不受此判定约束。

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

Scenario: 新文件写在已存在的父目录下
  Given 项目根下存在 .planning/probe/ 目录
  When 脚本 shadow.fs.write_file(".planning/probe/task_plan.md", 内容)
  Then 文件写在项目根下的该父目录内，脚本目录不产生 .planning/

Scenario: 父目录不存在时不隐式创建
  When 脚本 shadow.fs.write_file("no-such-parent/leaf.txt", 内容)
  Then 写面不创建父目录，路径仍按主根解析并失败

Scenario: mkdir 多级创建锚定项目根
  Given 根序列=[脚本目录, 项目根] 且路径任何成分都不存在
  When 脚本 shadow.fs.mkdir(".planning/2026-10-28-probe")
  Then 两级目录均建在项目根下，脚本目录不被触碰

Scenario: mkdir 幂等且拒绝非目录目标
  Given 项目根下已存在目录 exists 与文件 a-file
  When 脚本分别 shadow.fs.mkdir("exists") 与 shadow.fs.mkdir("a-file")
  Then 前者成功且后者具名报错「not a directory」

Scenario: mkdir 逃逸形状仍拒
  When 脚本 shadow.fs.mkdir("../escape") 或 shadow.fs.mkdir("/tmp/...")
  Then 具名拒绝（形状校验未因创建面放宽）

Scenario: mkdir 不创建受保护目录
  When 脚本 shadow.fs.mkdir(".git/hooks") 或 shadow.fs.mkdir(".shadow/sessions")
  Then 分别以 git-execution-surface / evidence-store 具名拒绝，目录未被创建

Scenario: mkdir 经界外符号链接的祖先被拒
  Given 项目根内 link 指向两根之外的目录
  When 脚本 shadow.fs.mkdir("link/deeper/still")
  Then 具名拒绝且界外未创建任何目录

Scenario: mkdir 中途被拒时回滚已建级
  When 脚本 shadow.fs.mkdir(".planning/probe/.git/hooks")
  Then 受保护成分被拒，且先前已建的 .planning 级被回滚移除

Scenario: 写面拒绝 git 执行面
  Given 项目根下存在 .git/config 与 .git/hooks/
  When 脚本 shadow.fs.write_file 写入 .git/config 或 .git/hooks/pre-commit
  Then 以 git-execution-surface 具名拒绝，且 my.git/config 一类同名子串仍可写

Scenario: 写面拒绝凭据与取证存储
  When 脚本 shadow.fs.write_file 写入 .shadow/vault.enc、.shadow.local/shadow.toml、
       .shadow/sessions/<id>.jsonl 或 .shadow/audit/<id>.jsonl
  Then 分别以 credential-store / evidence-store 具名拒绝

Scenario: 敏感路径判定大小写不敏感
  Given 项目根下存在 .GIT/hooks/
  When 脚本 shadow.fs.write_file(".GIT/hooks/pre-commit", 内容)
  Then 以 git-execution-surface 具名拒绝（NTFS 语义）

Scenario: 敏感路径判定不可经符号链接洗白
  Given 项目根内 g 链接指向同根的 .git 目录
  When 脚本 shadow.fs.write_file("g/config", 内容)
  Then 以 git-execution-surface 具名拒绝（判定在 canonicalize 之后）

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
