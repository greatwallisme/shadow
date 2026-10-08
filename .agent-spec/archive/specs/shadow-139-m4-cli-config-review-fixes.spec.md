spec: task
name: "shadow-139-m4-cli-config-review-fixes"
inherits: project
tags: [m4, fix, cli, config, correctness, done]
depends:
  - shadow-134-m4-config-init-sample
  - shadow-135-m4-effort-default-wiring
estimate: 0.5d
---

## 意图

136 评审对 134/135 的五条中小发现批量闭环：`rules_files` 样例死键（load_rules 硬编码
cwd/shadow.rules 不读配置键）、`resolve_effort` 对非字符串值静默降级（违背自身启动报错契约）、
`config --init` 的 exists() 守卫可被悬空符号链接绕过、`--fixture` 早退先于 effort 校验导致
启动检查不一致、`Config::effort_default()` 访问器仍零生产消费者。

## 已定决策

- **rules_files 接线（HLD §3 schema 兑现）**：`load_rules` 改为接收配置解析出的文件列表——
  `permissions.rules_files`（字符串数组，缺省 `["shadow.rules"]`），相对路径锚定 cwd（与现状
  一致的信任层级：规则文件本就由项目目录承载）；多文件按序加载、规则条目按序拼接进同一
  RuleFile；单点解析函数供全部调用方使用
- **resolve_effort 类型严格**：`effort.default` 存在但非字符串（整数/布尔/数组）→ Err 且信息
  含 `effort`——与非法字符串同等待遇，启动失败不静默降级
- **符号链接守卫**：`config_init_cmd` 用 `std::fs::symlink_metadata(&path).is_ok()` 替代
  `path.exists()`——悬空链接也算「已存在」拒绝覆盖，写入永不穿透链接
- **fixture 顺序**：`resolve_effort` 提到 fixture 早退之前——同一配置的 effort 合法性与
  是否带 fixture 无关
- **删除 `Config::effort_default()`**（零生产消费者，NEVER 规则：删除无用代码）；消费方
  （config_init round-trip 测试）改用 `get_str("effort.default")` 断言同一事实，round-trip
  守卫语义不变
- **入口预解析家族扩展（2026-09-29 修订注，shadow-cli 审核 CLI-1）**：`checkpointing_from_config`
  加入「入口解析、工厂再武装」家族——四入口（run/rpc/serve/interactive）在 `gated_context`
  装配前预解析，`[features]` 误配为分类启动失败（run `--json` 出 `{"ok":false,...}` report，
  工厂内 panic 形态退役）；行为场景钉 009，本合约不改场景
<!-- lint-ack: decision-coverage — 跨合约 authoring 指令：行为覆盖在 009 的「[features] 误配出分类 report」场景（test_run_json_features_misconfig_reports），本条为纪律出处合约的修订注 -->

## 边界

### 允许修改
- crates/shadow-cli/src/lib.rs（load_rules 签名与解析、SAMPLE_CONFIG rules_files 注释、
  config_init_cmd symlink 守卫）
- crates/shadow-cli/src/run.rs（resolve_effort 类型严格 + fixture 顺序）
- crates/shadow-cli/src/interactive.rs、crates/shadow-cli/src/rpc.rs（load_rules 调用点
  签名跟随，机械必改）
- crates/shadow-config/src/lib.rs（删 effort_default 及其单测）
- crates/shadow-cli/tests/config_init.rs（round-trip 测试断言改 get_str + symlink 新测试）
- specs/shadow-139-*.spec.md（本合约自身）

### 禁止做
- 不允许改变规则文件的信任层级（相对路径仍锚 cwd，不引入项目层任意绝对路径执行面）
- 不允许让 rules_files 缺省行为变化（无配置时仍等价于 ["shadow.rules"]）
- 不允许恢复 effort_default 访问器或新增等价松散访问器
- 不允许动 134 的表面 v2 快照与 135 的 effort 接线语义
- 不允许用 unwrap()/todo!()

## 完成条件

### Rule: rules-files-wired — 配置键兑现
场景: 配置键指向的规则文件被加载
  测试:
    过滤: test_rules_files_config_key_wired
    层级: 单元
  假设 permissions.rules_files = ["custom.rules"] 且该文件含一条 deny 规则
  当 load_rules 以该配置解析
  那么 返回的 RuleFile 含该 deny 条目

场景: 缺省等价于 shadow.rules
  测试:
    过滤: test_rules_files_default_unchanged
    层级: 单元
  假设 配置不含 rules_files 且 cwd 有 shadow.rules
  当 load_rules 解析
  那么 加载该文件（现状行为不变）

### Rule: effort-strict — 类型严格与顺序
<!-- lint-ack: verification-metadata-suggestion — 场景绑定 build_provider 纯函数单测，无外部 I/O 替身可标注 -->
场景: fixture 路径同样校验
  测试:
    过滤: test_resolve_effort_rejects_non_string
    层级: 单元
  假设 effort.default 为 TOML 整数 3
  当 resolve_effort 解析
  那么 返回 Err 且信息含 "effort"

场景: fixture 路径同样校验
  测试:
    过滤: test_fixture_still_validates_effort
    层级: 单元
  假设 effort.default 非法且调用带 fixture 路径
  当 build_provider 构建
  那么 返回 Err（与无 fixture 行为一致）

### Rule: init-symlink-guard — 悬空链接拒绝
场景: 悬空符号链接被拒绝且目标不落盘
  测试:
    过滤: test_config_init_refuses_dangling_symlink
    层级: 集成
  假设 shadow.toml 是指向不存在目标的符号链接
  当 执行 shadow config --init
  那么 退出码 2 且链接目标未被创建

### Rule: accessor-removed — 死访问器删除
场景: 样例 round-trip 改用 get_str 断言默认档
  测试:
    过滤: test_config_init_sample_round_trips_through_loader
    层级: 集成
  假设 `Config::effort_default()` 访问器已删除
  当 round-trip 测试运行
  那么 以 get_str("effort.default") 断言 "medium" 原样通过
