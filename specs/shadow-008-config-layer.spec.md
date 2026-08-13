spec: task
name: "shadow-008-config-layer"
inherits: project
tags: [m1, config, toml]
depends: [shadow-001-workspace]
estimate: 4d
satisfies: [REQ-SHADOW-010, REQ-SHADOW-018]
---
## 意图

实现配置层：主文件 `shadow.toml` + 多层合并 + 安全键白名单 + 信任门控。
配置合并与安全隔离决定「打开别人的仓库会不会泄露 key」这条底线。

## 已定决策

- 主文件 `shadow.toml`（TOML），可选拆分
- 合并优先级：默认 → 托管/策略 → 全局 → 项目 → 本地 → 环境变量（逐层覆盖）
- 安全敏感键白名单：provider API key / 遥测开关 / 审计开关 / 沙箱强制 / `autoMode` 分类器，禁止项目层覆盖
- 本地层 `.shadow.local/` 因 gitignored 视为可信，可覆盖安全键
- 信任门控：项目未信任前不读取敏感内容（`projectTrust`）
- 覆盖范围：权限规则、插件、skills、agents、provider 设置、hooks、模式、沙箱、遥测

## 边界

### 允许修改
- crates/shadow-config/**

### 禁止做
- 不引入 JSON / YAML 作为主配置格式
- 不把环境变量层权限降级到项目层之下
- 不在项目层接受安全敏感键的覆盖

## 完成条件

### Rule: config-merge — 层级合并

场景: 环境变量覆盖项目配置
  测试:
    过滤: test_env_overrides_project
    层级: 单元
  假设 项目层设置某键而环境变量设置同键
  当 合并配置
  那么 环境变量值优先于项目值

场景: 逐层覆盖链
  测试:
    过滤: test_layer_overwrite_chain
    层级: 单元
  假设 全局、项目、本地三层均设置同键
  当 合并配置
  那么 生效值来自本地层，其次项目、全局

场景: 非法配置被拒绝
  测试:
    过滤: test_invalid_toml_rejected
    层级: 单元
  假设 `shadow.toml` 含非法 TOML
  当 解析
  那么 返回解析错误且不加载任何部分配置

### Rule: config-security — 安全隔离

场景: 项目层无法覆盖安全键
  测试:
    过滤: test_project_cannot_override_security_key
    层级: 单元
  假设 项目层试图设置 provider API key
  当 合并配置
  那么 覆盖被拒绝且 key 仅来自全局/环境/本地

场景: 本地层可覆盖安全键
  测试:
    过滤: test_local_layer_trusted
    层级: 单元
  假设 `.shadow.local/` 设置安全键
  当 合并配置
  那么 本地层覆盖生效

场景: 未信任项目不读取敏感内容
  测试:
    过滤: test_untrusted_project_skips_sensitive
    层级: 单元
  假设 项目未被信任
  当 加载项目配置
  那么 不读取敏感内容且不注入项目指令（`projectTrust` 生效）

### Rule: config-privacy — 隐私与零遥测

场景: 默认零遥测无外发
  测试:
    过滤: test_zero_telemetry_no_outbound
    层级: 集成
  假设 新安装环境
  当 启动并完成一次本地会话
  那么 无任何网络外发请求（输出外发记录为空）

场景: 崩溃报告 opt-in
  测试:
    过滤: test_crash_report_opt_in
    层级: 单元
  假设 崩溃报告开关未开启
  当 进程崩溃
  那么 不发送崩溃数据（返回禁用状态）

场景: 凭据入 keyring 不落明文
  测试:
    过滤: test_credential_keyring_no_plaintext
    层级: 单元
  假设 已配置 provider key
  当 检查配置文件与会话日志
  那么 key 明文不存在且凭据经 keyring 存储

## 排除范围

- 热加载语义（合约 019）
- 项目指令文件注入（合约 023）
- Feature Flags（合约 024）
