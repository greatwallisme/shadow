spec: task
name: "shadow-125-m4-ssh-config-endpoint-resolution"
inherits: project
tags: [m4, review-fix, core, cli, class-level, done]
depends: [shadow-121-m4-ssh-production-wiring]
estimate: 0.5d
---

## 意图

处置 M4 六轮评审对 `[ssh]` 配置端点解析的三类缺陷（配置面类级，纯函数化保证可测性）：

1. **相对路径基准错位**——`ssh.key_path` 相对路径按进程 CWD 解析（run.rs:507 `PathBuf::from`
   直接透传），与 config 体系既有惯例（include 路径按配置文件所在目录 `parent.join` 锚定）
   不一致：从非配置文件目录启动 `shadow` 时 `key_path = "keys/id_rsa"` 解析错位，静默连到
   错误文件或报文件不存在。
2. **port 类型静默回落**——`toml::Value::as_integer` 只接受整数：`port = "2222"`（字符串）或
   越界值（0、65536、负数）静默回落 22，用户连到错误端口无任何提示。
3. **错误消息误导**——端点解析失败（host 存在但 user 缺失、port 非法）时整段被忽略，工具报
   「no [ssh] section in shadow.toml」——段存在只是不完整，消息把用户引向错误方向。

**机制维度推演（强制前置③）**：配置解析正确性 = 单源纯函数（输入配置 → 输出
`Result<SshEndpoint, 分类错误>`，无 I/O 无全局态）+ 语义校验端点（非法值报错不回落，错误
文本点名缺失/非法键）+ 路径基准与 config 惯例同锚。三分缺一即半完成形态——尤其是「静默回落
默认值」是配置面最常见的半完成形态。

## 已定决策

- **单源纯函数**：`ssh_endpoint_from_config` 保持单源（run.rs），但改为返回
  `Result<SshEndpoint, SshConfigError>`（或等价的显式失败类型），三分类：
  `Unconfigured`（无 `[ssh]` 段）、`Incomplete`（缺 `host` 或 `user`，错误文本点名缺失键）、
  `Invalid`（`port` 非 1-65535 整数、`key_path` 非法形式，错误文本点名键与值）。
  （覆盖：`test_ssh_config_unconfigured_class` / `test_ssh_config_incomplete_missing_user` /
  `test_ssh_config_incomplete_missing_host` / `test_ssh_config_invalid_port_string`）
- **port 严格校验**：`port` 仅接受 TOML 整数且值域 1-65535；字符串、浮点、越界一律
  `Invalid` 错误——不允许任何静默回落 22。
- **key_path 路径基准（R7 修订）**（`test_ssh_config_key_path_no_main_dir_invalid` /
  `test_ssh_config_key_path_bare_tilde`）：相对路径按**主配置文件所在目录**锚定（与 include 的
  `parent.join` 惯例同锚）；~ 前缀展开为 home 目录、**裸 ~ 展开为 home 本身**、~user/ 前缀
  报 Invalid（点名不支持）；绝对路径原样；空串视为未设置（走 agent 认证）。
  **锚定存在性（R7 修订）**：`main_config_dir` 仅在项目主配置文件实际存在时返回 Some——无项目
  文件时（[ssh] 段来自全局/managed/env 层）锚为 None，相对 key_path 报 Invalid（明确失败），
  **不允许无主文件时锚退化为进程 CWD**（125 禁止做原文）。`home_dir()` 过滤空串（HOME="" 视为
  未设置 → 相对 `~` 展开报 Invalid）。
  （覆盖：`test_ssh_config_key_path_relative_to_config_dir` / `test_ssh_config_key_path_tilde_expansion`
  / `test_ssh_config_agent_flag_precedence` / `test_ssh_config_key_path_no_main_dir_invalid` /
  `test_ssh_config_key_path_bare_tilde`）
- **键类型语义校验（R7 修订）**：`host`/`user`/`key_path` 键存在但非字符串 → `Invalid`（点名键与
  值）；仅键缺失/空串 → `Incomplete`/未设置——类型错误与缺失必须可区分（不得把类型错报成
  「missing host」误导用户，也不得把类型错静默降级为 agent 认证）。
  （覆盖：`test_ssh_config_invalid_host_type` / `test_ssh_config_invalid_key_path_type`）
- **错误消息分类落地**：工具无配置错误消息按分类输出——`Unconfigured` 报「无 [ssh] 段 +
  配置指引」，`Incomplete` 点名缺失键（如「[ssh] 缺 user」），`Invalid` 点名非法键与值
  （如「[ssh] port 必须是 1-65535 整数，得到 "2222"」）。
- **零回归纪律**：121 既有场景原样通过——`test_ssh_tool_without_config_errors`（无配置时
  明确错误语义不变）、`test_ssh_tool_registered_in_registry`（工具表不变）。

## 边界

### 允许修改
- crates/shadow-cli/src/run.rs（`ssh_endpoint_from_config` 重构 + 分类错误 + 测试）
- crates/shadow-config/src/（暴露主配置文件目录访问器，仅当实现需要）
- crates/shadow-core/src/tooling/mod.rs（错误消息分类呈现 + 测试）

### 禁止做
- 不允许 port 静默回落默认值（字符串/越界必须显式错误）
- 不允许 key_path 相对路径按进程 CWD 解析（必须按配置目录锚定或报错）
- 不允许无主配置文件时 main_config_dir 返回 Some（锚退化 CWD 即违反本条）
- 不允许 host/user/key_path 键存在但类型错时静默降级或误报缺失（必须 Invalid 点名键与值）
- 不允许 `~user/` 前缀被当相对路径拼入配置目录（必须 Invalid 点名不支持）
- 不允许错误消息把 Incomplete/Invalid 混淆为 Unconfigured（分类必须可区分）
- 不允许在 121 之外改变 `[ssh]` 键集合或端点的默认值语义（port 默认 22 仅当键缺失）

## 完成条件

### Rule: typed-config-errors — 配置错误分类可区分
场景: 无 [ssh] 段 → Unconfigured
  测试:
    过滤: test_ssh_config_unconfigured_class
    层级: 单元
  假设 配置不含 [ssh] 段
  当 经 `ssh_endpoint_from_config` 解析 ssh 端点
  那么 返回 `Unconfigured` 分类错误（`test_ssh_config_unconfigured_class` 断言）
  并且 错误文本含 "shadow.toml" 配置指引

场景: 缺 user → Incomplete 点名缺失键
  测试:
    过滤: test_ssh_config_incomplete_missing_user
    层级: 单元
  假设 配置含 [ssh] 且仅 host 字段
  当 解析 ssh 端点
  那么 返回 Incomplete 分类错误
  并且 错误文本点名缺失键 "user"

场景: 缺 host → Incomplete 点名缺失键
  测试:
    过滤: test_ssh_config_incomplete_missing_host
    层级: 单元
  假设 配置含 [ssh] 且仅 user 字段
  当 解析 ssh 端点
  那么 返回 Incomplete 分类错误
  并且 错误文本点名缺失键 "host"

### Rule: strict-port — port 严格校验无回落
场景: 字符串 port 报 Invalid
  测试:
    过滤: test_ssh_config_invalid_port_string
    层级: 单元
  假设 配置 [ssh] port = "2222"（字符串）
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误
  并且 错误文本点名键 "port" 与非法值

场景: 越界 port 报 Invalid
  测试:
    过滤: test_ssh_config_invalid_port_out_of_range
    层级: 单元
  假设 配置 [ssh] port = 0 或 65536
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（不回落 22）

场景: port 边界合法
  测试:
    过滤: test_ssh_config_port_bounds_valid
    层级: 单元
  假设 配置 [ssh] port = 1 与 port = 65535
  当 解析 ssh 端点
  那么 解析成功且端口分别为 1 与 65535

### Rule: key-path-base — key_path 路径基准与惯例同锚
场景: 相对 key_path 按配置目录解析
  测试:
    过滤: test_ssh_config_key_path_relative_to_config_dir
    层级: 单元
  假设 主配置文件位于 /etc/shadow/shadow.toml 且 key_path = "keys/id_rsa"
  当 解析 ssh 端点
  那么 key_path 为 /etc/shadow/keys/id_rsa（`parent.join` 惯例同锚，
      `test_ssh_config_key_path_relative_to_config_dir` 断言主配置文件目录锚定）

场景: ~ 展开 key_path
  测试:
    过滤: test_ssh_config_key_path_tilde_expansion
    层级: 单元
  假设 配置 key_path = "~/.ssh/id_rsa"
  当 解析 ssh 端点
  那么 key_path 展开为 home 目录下 .ssh/id_rsa（`test_ssh_config_key_path_tilde_expansion` 断言）

场景: agent 优先于 key_path
  测试:
    过滤: test_ssh_config_agent_flag_precedence
    层级: 单元
  假设 配置 agent = true 且同时存在 key_path
  当 解析 ssh 端点
  那么 key_path 为 None（走 SSH-agent 认证，`test_ssh_config_agent_flag_precedence` 断言）

场景: 无主配置文件时相对 key_path 报 Invalid
  测试:
    过滤: test_ssh_config_key_path_no_main_dir_invalid
    层级: 单元
  假设 项目目录无 shadow.toml（[ssh] 段来自全局层）且 key_path 为相对路径
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（`test_ssh_config_key_path_no_main_dir_invalid` 断言锚不为 CWD）

场景: 裸 ~ 展开为 home
  测试:
    过滤: test_ssh_config_key_path_bare_tilde
    层级: 单元
  假设 配置 key_path = "~"
  当 解析 ssh 端点
  那么 key_path 展开为 home 目录本身（`test_ssh_config_key_path_bare_tilde` 断言）

场景: ~user/ 前缀报 Invalid
  测试:
    过滤: test_ssh_config_key_path_user_prefix_invalid
    层级: 单元
  假设 配置 key_path = "~alice/keys"
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（点名不支持 `~user/` 形态，`test_ssh_config_key_path_user_prefix_invalid` 断言）

场景: host 类型错误报 Invalid
  测试:
    过滤: test_ssh_config_invalid_host_type
    层级: 单元
  假设 配置 [ssh] host = 123（整数）
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误并点名键 "host"（`test_ssh_config_invalid_host_type` 断言类型与缺失可区分）

场景: key_path 类型错误报 Invalid
  测试:
    过滤: test_ssh_config_invalid_key_path_type
    层级: 单元
  假设 配置 [ssh] key_path = 123（整数）
  当 解析 ssh 端点
  那么 返回 Invalid 分类错误（`test_ssh_config_invalid_key_path_type` 断言不静默降级 agent 认证）

### Rule: zero-regression — 121 行为不变
场景: 无配置明确错误语义不变
  测试:
    过滤: test_ssh_tool_without_config_errors
    层级: 单元
  当 运行 121 的 `test_ssh_tool_without_config_errors` 场景
  那么 原样通过（工具仍报明确配置错误且不静默不可达）

<!-- lint-ack: bdd-rule-grouping — 场景按机制规则（分类/端口/路径/回归）分组 -->
<!-- lint-ack: verification-metadata-suggestion — 解析结果与错误分类由纯函数单元测试计算验证 -->
