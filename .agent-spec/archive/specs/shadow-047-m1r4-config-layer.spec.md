spec: task
name: "shadow-047-m1r4-config-layer"
inherits: project
tags: [m1, review-fix, security, config, done]
depends: [shadow-008-config-layer, shadow-041-m1r3-reuse-cleanup]
estimate: 1.5d
---
## 意图

处置 M1 第四轮评审发现的配置层缺陷（VER-21/G8/G9/G10，全部 CONFIRMED）。核心问题：`[include]` 解析用 `parent.join(include)`
无路径包含检查，且在任何信任检查之前无条件读取，不可信项目可 include `/home/user/.aws/credentials`；`env_layer` 把任意
`SHADOW_*` 单段变量当标量插入并整表替换（`SHADOW_PROVIDER=deepseek` 会清空整个 provider 表），且 env 迭代顺序不确定；
空 env 值被视为已设置（`SHADOW_PROVIDER__DEEPSEEK__API_KEY=` 产生空 `Bearer ` 401）；env 段小写而 TOML 文件保大小写，
`[Provider.DeepSeek]` 不可见；操作变量 `SHADOW_POLICY_FILE` 同时被当作配置键注入。修复后 include 受信任门控、env 合并
不破坏表结构、空值与大小写语义一致、配置树不注入无关键。

## 已定决策

- include 路径包含检查：拒绝绝对路径与 `..` 逃逸；不可信项目不解析 include 文件（先信任判定再读取）
- env 层合并语义修正：单段变量（无 `__`）映射到已知顶层键（如 `SHADOW_PROVIDER` → `provider.default`），
  不整表替换；`__` 分段键按确定顺序合并（先排序再插入），消除顺序依赖
- 空 env 值视为未设置（string 键同样），不插入 `Value::String("")`
- 访问器大小写对齐：TOML 层读取对大小写变体敏感时给出明确诊断，或 env 层保留大小写；`[Provider.DeepSeek]`
  不再静默不可见
- `env_layer` 增加已知键白名单：仅注入 `SHADOW_` 前缀下的受支持键集，操作变量（`SHADOW_POLICY_FILE`、
  `SHADOW_SERVE_TOKEN` 等）不进入配置树

## 边界

### 允许修改
- crates/shadow-config/src/lib.rs
- crates/shadow-config/src/layers.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/src/run.rs

### 禁止做
- 不改变 6 层合并优先级（default→managed→global→project→local→env）
- 不将安全键剥离降级（project 层剥离行为保持）
- 不读取任何绝对/逃逸 include 路径

## 完成条件

### Rule: include-trust-gated — include 受信任门控

场景: 不可信项目 include 被拒绝（critical）
  标签: critical
  测试:
    过滤: test_untrusted_project_include_rejected
    层级: 集成
  假设 不可信项目 shadow.toml 含 `[include] files = ["/home/user/.aws/credentials"]`
  当 加载配置
  那么 不读取该绝对路径且返回明确错误或被忽略，配置不泄露其内容

场景: include 拒绝 `..` 逃逸
  测试:
    过滤: test_include_traversal_rejected
    层级: 集成
  当 include 路径含 `../` 逃逸到配置根外
  那么 被拒绝

场景: 同目录 include 正常
  测试:
    过滤: test_include_same_dir_ok
    层级: 集成
  当 include 同目录下合法 TOML 文件
  那么 正常合并

### Rule: env-merge-structure-safe — env 合并不破坏表结构

场景: SHADOW_PROVIDER 不整表替换（critical）
  标签: critical
  测试:
    过滤: test_env_single_segment_does_not_clobber_table
    层级: 单元
  假设 已配置 `provider.default` 与 `provider.deepseek.api_key`
  当 设置 `SHADOW_PROVIDER=deepseek` 并加载
  那么 `provider` 表结构保持，`provider.default` 与 api_key 不被清空

场景: env 合并顺序确定
  测试:
    过滤: test_env_merge_deterministic_order
    层级: 单元
  当 设置 `SHADOW_PROVIDER` 与 `SHADOW_PROVIDER__DEFAULT` 两变量
  那么 结果与设置顺序无关（确定性）

### Rule: empty-env-unset — 空 env 视为未设置

场景: 空 API key env 不产生空 key（critical）
  标签: critical
  测试:
    过滤: test_empty_env_api_key_ignored
    层级: 单元
  假设 设置 `SHADOW_PROVIDER__DEEPSEEK__API_KEY=`（空值）
  当 查询 api_key
  那么 返回未设置（回退下一层），不返回空字符串

### Rule: case-consistency — 大小写变体可诊断

场景: 大小写变体配置不再静默失效
  测试:
    过滤: test_case_variant_config_visible_or_diagnosed
    层级: 单元
  假设 配置含 `[Provider.DeepSeek] api_key`
  当 查询 `provider.deepseek.api_key`
  那么 命中或产生明确诊断，不静默缺失

### Rule: env-allowlist — 配置树不注入无关键

场景: SHADOW_POLICY_FILE 不成为配置键（critical）
  标签: critical
  测试:
    过滤: test_operational_env_not_injected_as_config_key
    层级: 单元
  假设 设置 `SHADOW_POLICY_FILE=/etc/shadow/policy.toml`
  当 加载配置
  那么 配置树不含顶层 `policyfile` 键，且该变量仍被作为操作参数消费

## 排除范围

- 配置热加载/reload 监听（合约 019 覆盖）
- keyring 集成行为（[047 修订 2026-09-25 复审 F-16] keyring 腿已随评审 PR-1 退役，
  本排除项为空集说明）