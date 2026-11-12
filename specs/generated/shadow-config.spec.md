spec: capability
name: "shadow-config"
tags: [capability]
satisfies: [REQ-SHADOW-010-CONFIG, REQ-SHADOW-012-RELOAD, REQ-SHADOW-018, REQ-SHADOW-040-CONFIG, REQ-SHADOW-041-CONFIG, REQ-SHADOW-042-CONFIG, REQ-SHADOW-043-CONFIG, REQ-SHADOW-044-CONFIG, REQ-SHADOW-047-CONFIG, REQ-SHADOW-050-CONFIG, REQ-SHADOW-056-CONFIG, REQ-SHADOW-DEBUG]
---
## 意图

`shadow.toml` 六层合并 + 安全键白名单 + 热重载（合约 008/019/191/228）。三部分：

1. **合并**（`layers.rs` + `lib.rs`）——优先级 `default → managed → global → project → local → env`；
   深层表递归合并、标量后者覆盖；类型冲突会整棵子树丢掉，所以必须在 warnings 面点名（静默丢一个
   子树等于配置静默失效）；`include` 只在受信门后读，且路径必须 canonicalize 在项目内（`..` 与
   符号链接一律 `IncludePath` 拒绝）。
2. **安全键**——项目层（及未受信 local 层）永不覆盖安全敏感键：键面单源在
   `shadow-execpolicy::SecurityKeyPolicy`，本 crate 只做剥离 + violations 记录。`vault://` 引用是
   指针不是密钥，允许通过剥离，明文仍然拦——两者由值形态区分，不靠键名。剥离后必须同时满足两件事：
   不留空表骨架（`[provider.evil]` 只剩安全键时整表消失）与诊断点名。
3. **重载**（`reload/`）——notify 防抖观察器 + 变更范围三分（`Immediate` / `HotReload` /
   `Restart`）+ skills/agents/commands/config 的 diff 原语与摘要面。

观察器有四个不显眼但致命的细节，改它之前先读：**写族事件白名单**（只有 Create/Remove/Modify
(Data|Name|Any) 进防抖核）——228 冒烟实证 reload 轮自身读扫产生的 Access(Open) 会自喂成 113 轮
零变更自持循环；**结构性事件重挂牌**——notify 经子项 inode 挂内核监视，软链接被 unlink+relink 后
内核丢弃该监视且永不自愈（实测 relink 后编辑 8 秒 0 事件），而重挂牌必须延迟到静默 tick，因为
notify 回调执行时已持内部锁，在回调里取 watcher mutex 会锁序反转；**检测线程只持 `Weak`**，消费方
持唯一强引用，drop 才真能关闭通道并发出 `Disconnected`（安静与观察器已死必须可区分）；队列与记录
有界，超界丢最旧。

解析器族（`*_from_config`）覆盖每个段的类型/范围/枚举校验，错误一律分类错误 + 点名键，
绝不静默回落默认值（静默回落让 operator 的笔误变成运行时幽灵）。脱敏三面（`Debug` / `Display` /
`redacted_json`）与 audit 导出共用同一遍历：引用原样保留、解析值零出现、env 数组元素里的
`KEY=VALUE` 凭据同样遮蔽。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-config/**：src/{lib,layers}.rs、src/reload/{mod,watcher,report,diff,tests}.rs

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在未受信层读取 include 文件或暴露 instructions
- 禁项目层与未受信 local 层覆盖任一安全敏感键；禁旁路 `SecurityKeyPolicy` 自建键清单
- 禁 `include` 的路径穿越与符号链接逃逸（必须在项目根内）
- 禁类型不符时静默回落到默认值（必须分类错误并点名键与合法集合）
- 禁整表替换抹掉 `SHADOW_<SECTION>` 之下的结构性键
- 禁把 `SHADOW_*` 运维变量（`SHADOW_POLICY_FILE` 等）注入成配置键
- 禁凭据明文出现在 `Debug`/`Display`/`redacted_json`/audit 导出任一表面（含 env 数组元素里的 `KEY=VALUE` 凭据）
- 禁把凭据类键判为 HotReload（`api_key*` / `auth_file` / `keyring` / `base_url` / `proxy.*` / `sandbox` 一律 Restart）
- 禁观察器在写入未静默时刷出（会读到撕裂文件）；禁队列无界；禁数据写事件触发重挂牌
- 禁 `wait_change` 把安静与观察器已死混为一谈
- 禁静默丢掉被结构冲突或被安全剥离清空的子树（必须在 warnings / violations 面点名）
- 禁让未受信项目暴露 `[prompt]` 段（基线决定 agent 身份，等同 instructions 的信任门）
- 禁让 `[prompt] baseline_file` 接受绝对路径或跳出项目目录的路径（基线来源不由仓库指向树外）
- 禁把 `[prompt]` 登记为安全键（安全键在项目层无条件剥离，会让项目层配置点形同虚设）
- 禁在 home 变量缺失或为空时回落到 CWD 相对的全局配置路径

## 完成条件

### Rule: config-merge — 六层合并与优先级

场景: env 层覆盖项目层 等 6 项见证
  标签: critical
  测试:
    过滤: test_env_overrides_project
    过滤: test_layer_overwrite_chain
    过滤: test_include_files_merge
    过滤: test_include_same_dir_ok
    过滤: test_include_inside_project_works
    过滤: test_untrusted_project_include_rejected
    过滤: test_untrusted_project_skips_sensitive
    过滤: test_merge_shape_conflict_warns_instead_of_dropping_silently
    过滤: test_deep_merge_reporting_names_dropped_subtree
    过滤: test_deep_merge_reporting_silent_on_same_kind
    层级: 单元
  假设 env 层覆盖项目层：项目层写 `permissions.mode = never`，env 层写 `SHADOW_PERMISSIONS__MODE=allow`；层级覆盖链：global / project / local 三层都设置同一键，以及只有 global 与 project 的情形；include 文件合并：受信项目的 `shadow.toml` 声明同目录 include（直接文件名、相对名、根内符号链接三种形态）；未受信项目的 include 零读取：未受信项目的 include 指向树外的敏感文件，且项目层声明 `permissions.mode = never`；未受信项目跳过敏感内容：项目层含 instructions、telemetry、crash_reports 与 `permissions.mode`；形状冲突与被剥离子树在警告面点名：一层把某键写成表、更高层把它写成标量；另一处整表只有安全键被剥空
  当 env 层覆盖项目层：加载合并配置；层级覆盖链：加载合并配置；include 文件合并：加载；未受信项目的 include 零读取：加载；未受信项目跳过敏感内容：未受信加载、再受信加载；形状冲突与被剥离子树在警告面点名：合并
  那么 以下各条同时成立：
    - env 层覆盖项目层：生效模式为 env 层的 `allow`（env 是最高层）
    - 层级覆盖链：local（受信）胜过项目胜过 global；无 local 时项目胜过 global；只有 global 时 global 胜过内置默认
    - include 文件合并：主文件覆盖 include 的同名键，include 独有的键并入（`project.name` 可见）
    - 未受信项目的 include 零读取：include 内容零读取（不出现 `aws`），安全键被剥离，生效模式为 `ask`
    - 未受信项目跳过敏感内容：未受信时 instructions 不暴露、telemetry/crash 关闭、mode 为 `ask`；受信后 instructions 暴露 但 telemetry 仍关闭（信任门与安全键是两条独立规则）
    - 形状冲突与被剥离子树在警告面点名：标量胜出，两条被丢弃的路径（kind 翻转的 `effort.default` 与被剥空的 `provider.evil`） 都在 merge warnings 面点名；同类覆盖（标量盖标量、表盖表）保持静默

场景: 平台全局配置路径解析
  测试:
    过滤: test_platform_global_config_home_shape
    过滤: test_platform_global_config_no_home_is_none
    过滤: test_platform_global_config_empty_home_is_none
    层级: 单元
  假设 home 变量存在 / 缺失 / 为空串
  当 解析全局配置路径
  那么 存在时得到 home 下的 `.shadow/shadow.toml`；缺失与空串都返回 None（空 home 拼出的 CWD 相对 路径会被仓库当作受信全局层利用）

### Rule: config-include — include 路径守卫

场景: 路径穿越被拒 等 2 项见证
  测试:
    过滤: test_include_traversal_rejected
    过滤: test_include_symlink_escape_rejected
    层级: 单元
  假设 路径穿越被拒：受信项目的 include 写 `../outside.toml`；符号链接逃逸被拒、根内链接放行：项目内一个 include 符号链接指向树外文件，另一个指向项目内文件
  当 路径穿越被拒：加载；符号链接逃逸被拒、根内链接放行：分别加载
  那么 以下各条同时成立：
    - 路径穿越被拒：在任何读取之前返回 `IncludePath` 分类错误
    - 符号链接逃逸被拒、根内链接放行：前者返回 `IncludePath` 错误（外部凭据不并入），后者正常合并

### Rule: config-env — 环境层映射

场景: 单段变量不冲掉整表 等 5 项见证
  测试:
    过滤: test_env_single_segment_does_not_clobber_table
    过滤: test_env_merge_deterministic_order
    过滤: test_empty_env_api_key_ignored
    过滤: test_operational_env_not_injected_as_config_key
    过滤: test_env_mid_path_collision_surfaces_violation
    层级: 单元
  假设 单段变量不冲掉整表：配置已有 `[provider] default` 与 `[provider.deepseek] model`，env 给 `SHADOW_PROVIDER=openai`；env 合并顺序确定：同时给 `SHADOW_PROVIDER` 与 `SHADOW_PROVIDER__DEFAULT`；空 env 值视为未设置：global 层配了 API key，env 给同名变量空串；运维变量不注入配置键：env 含 `SHADOW_POLICY_FILE` 与 `SHADOW_SERVE_TOKEN`；中段冲突上浮为违规：`SHADOW_EFFORT__DEFAULT` 与 `SHADOW_EFFORT__DEFAULT__X` 同时存在（后者无法在标量下嵌套）
  当 单段变量不冲掉整表：加载；env 合并顺序确定：加载；空 env 值视为未设置：加载；运维变量不注入配置键：加载；中段冲突上浮为违规：加载
  那么 以下各条同时成立：
    - 单段变量不冲掉整表：`provider.default` 变为 openai，而 `provider.deepseek.model` 结构完好（单段映射到已知路径而非整表替换）
    - env 合并顺序确定：结果与遍历顺序无关（排序插入），嵌套变量后到并胜出
    - 空 env 值视为未设置：空串不覆盖已配置值（不产生空 Bearer 鉴权尝试）
    - 运维变量不注入配置键：不产生 `policyfile` / `servertoken` 配置键
    - 中段冲突上浮为违规：冲突在 violations 面点名 `effort.default`，不静默丢弃第二个变量

### Rule: config-type-strict — 类型与枚举严格

场景: 非法 TOML 拒绝 等 5 项见证
  测试:
    过滤: test_invalid_toml_rejected
    过滤: test_bool_type_mismatch_errors
    过滤: test_todo_reminder_enabled_type_mismatch_errors
    过滤: test_permissions_mode_enum_validated
    过滤: test_string_array_type_mismatch_errors
    过滤: test_case_variant_config_visible_or_diagnosed
    过滤: test_case_variant_section_collision_diagnosed
    层级: 单元
  假设 非法 TOML 拒绝：项目 `shadow.toml` 语法不完整；布尔键类型不符报错：全局层写 `sandbox.enabled = 1`、项目层写 `todo.reminder_enabled = 1`；枚举键校验：全局层写 `permissions.mode = "asks"`（错拼）与合法的 `never`；字符串数组元素类型不符报错：项目层写 `sandbox.writable = ["/tmp", 5]`；大小写变体可见或被诊断：项目层用 `[Provider.DeepSeek]` 表头（受信），以及 `[Provider]` 与 `[provider]` 并存
  当 非法 TOML 拒绝：加载；布尔键类型不符报错：加载；枚举键校验：加载；字符串数组元素类型不符报错：加载；大小写变体可见或被诊断：加载
  那么 以下各条同时成立：
    - 非法 TOML 拒绝：返回解析错误
    - 布尔键类型不符报错：各自返回类型错误并点名该键（不静默当 false/true）
    - 枚举键校验：错拼返回类型错误点名 `permissions.mode`，合法值正常生效
    - 字符串数组元素类型不符报错：返回类型错误点名 `sandbox.writable`（不静默丢掉该元素）
    - 大小写变体可见或被诊断：表头归一化为小写键，非敏感字段可按小写路径访问；并存时小写变体胜出冲突键，两边的独有键都保留

### Rule: config-security-strip — 安全键剥离

场景: 项目层不能覆盖安全键 等 6 项见证
  标签: critical
  测试:
    过滤: test_project_cannot_override_security_key
    过滤: test_project_cannot_override_lowercase_security_keys
    过滤: test_project_cannot_override_uppercase_provider_keys
    过滤: test_stripped_security_key_leaves_no_empty_table_skeleton
    过滤: test_project_cannot_disable_checkpointing
    过滤: test_project_lsp_server_declarations_stripped
    过滤: test_project_mcp_server_declarations_stripped
    过滤: test_project_sandbox_policy_stripped
    层级: 单元
  假设 项目层不能覆盖安全键：项目层在 `provider.<name>.api_key`、两段 `provider.api_key`、`permissions.autoMode`、 大写 `[Provider]` / `[PROVIDER.deepseek]` 等形态写凭据；剥离后不留空表骨架：未受信项目声明只有 `api_key` 的 `provider.evil` 表；项目层不能关掉 checkpointing：项目层写 `features.checkpointing = false`，全局层同写；项目层不能声明 LSP 服务器：项目层声明 `lsp.servers.evil`（command + extension_to_language），全局层声明 `operative`；项目层不能声明 MCP 服务器：项目层声明 `mcp.servers.innocent`（含 `trusted = true`），全局层声明 `operative`；项目层不能关掉沙箱：项目层写 `sandbox.enabled=false` 与 `sandbox.mode="local_direct"`，全局层写开启与 bubblewrap
  当 项目层不能覆盖安全键：受信与未受信加载；剥离后不留空表骨架：加载；项目层不能关掉 checkpointing：加载；项目层不能声明 LSP 服务器：加载；项目层不能声明 MCP 服务器：加载；项目层不能关掉沙箱：加载
  那么 以下各条同时成立：
    - 项目层不能覆盖安全键：全部剥离并在 violations 面记录层与键；生效值仍是 global 的值；渲染面不出现任何明文
    - 剥离后不留空表骨架：合并结果里没有键为空的 `provider.evil` 表，violations 仍记录剥离
    - 项目层不能关掉 checkpointing：global 的 false 生效、项目层的被剥离并记录；无 global 值时保持默认开启
    - 项目层不能声明 LSP 服务器：只有 `operative` 解析出来，violations 点名 `lsp.servers.evil` 子树
    - 项目层不能声明 MCP 服务器：只有 `operative` 解析，violations 点名项目子树
    - 项目层不能关掉沙箱：全局的隔离边界生效，两条剥离各自记录

场景: 项目层不能设置 hooks 与 proxy 与 lua 根 等 4 项见证
  测试:
    过滤: test_hooks_command_security_classified
    过滤: test_hook_prompt_form_is_security_key
    过滤: test_project_cannot_override_proxy
    过滤: test_lua_fs_roots_stripped_from_project_layer
    过滤: test_web_search_keys_security_classified
    过滤: test_web_search_base_url_security_classified
    过滤: test_provider_base_url_security_classified
    过滤: test_local_layer_trusted
    过滤: test_untrusted_local_layer_security_keys_stripped
    过滤: test_trusted_local_layer_normal_keys_apply
    过滤: test_untrusted_project_cannot_set_mode_allow
    过滤: test_global_layer_can_set_mode_allow
    过滤: test_is_security_key_delegates_single_source
    层级: 单元
  假设 项目层不能设置 hooks 与 proxy 与 lua 根：项目层分别写 hooks 的 command 表单、hooks 的 prompt 表单、`[proxy] url`、`[lua] fs_roots`；web 搜索与 provider 端点按安全键处理：`web.search.<p>.api_key` / `api_key_env` / `base_url` 与 `provider.<n>.base_url` 分别来自 项目层与全局层；受信 local 层与未受信 local 层：`.shadow.local/shadow.toml` 写安全键，项目在受信与未受信两种状态；另有非安全键；安全键判定委托单源：layers.rs 源码
  当 项目层不能设置 hooks 与 proxy 与 lua 根：加载；web 搜索与 provider 端点按安全键处理：分类并加载；受信 local 层与未受信 local 层：分别加载；安全键判定委托单源：扫描安全键实现
  那么 以下各条同时成立：
    - 项目层不能设置 hooks 与 proxy 与 lua 根：四项都被剥离并点名，全局层的对应值存活；渲染面不出现项目 shell 行
    - web 搜索与 provider 端点按安全键处理：全部判为安全敏感；项目层的值被剥离（含端点覆盖），全局层的端点存活（端点覆盖等于劫持凭据请求）
    - 受信 local 层与未受信 local 层：受信时 local 的安全键生效并可压过 global；未受信时剥离、模式保持 `ask`；非安全键在受信时照常生效； global 层任何时候都可设 `permissions.mode = allow`
    - 安全键判定委托单源：它调用 `SecurityKeyPolicy::is_security_sensitive`，且不带自建 provider 叶名清单

### Rule: config-redaction — 脱敏三面一致

场景: Debug 与 Display 与 redacted_json 都不泄漏密钥 等 4 项见证
  测试:
    过滤: test_config_debug_redacts_api_key
    过滤: test_config_loader_debug_redacts_api_key
    过滤: test_redaction_output_consistent
    过滤: test_redaction_output_consistent_80
    过滤: test_redaction_preserves_vault_reference_and_hides_resolved
    过滤: test_mcp_env_credentials_redacted_in_display
    过滤: test_proxy_redaction
    层级: 单元
  假设 Debug 与 Display 与 redacted_json 都不泄漏密钥：配置含 provider api key（项目层与 global 层两种来源）；vault 引用在显示面保留、解析值零出现：配置含 vault 引用形态的 api key 与明文 api key，并注入了 vault 源；MCP env 数组里的凭据脱敏：MCP 服务器 env 数组元素形如 `TOKEN=secret-value`、`NODE_ENV=production`、`AUTH_TOKEN=sk-live`；代理凭据脱敏：代理 url 里带 `user:secret`
  当 Debug 与 Display 与 redacted_json 都不泄漏密钥：分别用 Debug 格式、Display、redacted_json 渲染，并与 audit 的 sanitize_value 对比；vault 引用在显示面保留、解析值零出现：三面渲染；MCP env 数组里的凭据脱敏：取 redacted_json，并单独走数组脱敏助手；代理凭据脱敏：读 report_line
  那么 以下各条同时成立：
    - Debug 与 Display 与 redacted_json 都不泄漏密钥：三种渲染都出现脱敏标记、都不含明文；配置面与 audit 面隐藏同一批密钥
    - vault 引用在显示面保留、解析值零出现：引用串保留可见（指针不是密钥），解析值与明文都不出现
    - MCP env 数组里的凭据脱敏：凭据值不出现、脱敏标记出现；`mcp.servers.*` 子树整体遮罩；助手对 `KEYBOARD=info` 这类 同名非凭据保持原样
    - 代理凭据脱敏：不含该密码、含脱敏标记

### Rule: config-vault — vault 引用通道

场景: 凭据来源分类与明文不落盘 等 4 项见证
  标签: critical
  测试:
    过滤: test_credential_keyring_no_plaintext
    过滤: test_credential_source_vault_reference_channel
    过滤: test_vault_reference_requires_explicit_scope
    过滤: test_vault_reference_resolves_via_injected_store
    过滤: test_project_layer_vault_reference_allowed_plaintext_still_blocked
    层级: 单元
  假设 凭据来源分类与明文不落盘：三个 provider 分别用 api_key_env、keyring、vault 引用；畸形引用分类报错：缺 scope 的引用、缺 name 的引用，以及近似前缀（多两个字母的变体）；注入式 vault 源解析与三分类错误：注入一个只有部分条目的 vault 源，以及完全未注入源的配置；项目层可写引用、明文仍被拦：项目层同一文件里一个 provider 用 vault 引用、另一个用明文 key
  当 凭据来源分类与明文不落盘：读 `credential_source` 与 `api_key`；畸形引用分类报错：读 `credential_source` 与 `api_key`；注入式 vault 源解析与三分类错误：读 `api_key`；项目层可写引用、明文仍被拦：加载
  那么 以下各条同时成立：
    - 凭据来源分类与明文不落盘：分别报 EnvVar / Keyring / Vault，env 形态可解出值、keyring 形态本层无明文； 序列化与 redacted_json 都不含解出的密钥；vault 引用携带 scope 与 name 两段
    - 畸形引用分类报错：前两者判为 Vault 引用且取值返回错误（错误文本含原引用串）；近似前缀按普通内联串处理
    - 注入式 vault 源解析与三分类错误：命中时返回解析值；缺条目时错误点名引用；无源时返回 NoSource（绝不静默 None）
    - 项目层可写引用、明文仍被拦：引用通过安全剥离（来源为 Vault），明文被拦且 violations 只列出明文那条

### Rule: config-proxy — 网络代理

场景: 代理段解析与来源判定 等 3 项见证
  测试:
    过滤: test_proxy_section_shape
    过滤: test_proxy_config_beats_env
    过滤: test_proxy_env_fallback
    过滤: test_config_proxy_absent_means_direct
    过滤: test_config_proxy_env_expansion_and_missing_var
    过滤: test_config_proxy_rejects_unsupported_scheme
    过滤: test_proxy_vault_reference_resolves
    层级: 单元
  假设 代理段解析与来源判定：`[proxy] url` 单独出现 / 与 HTTPS_PROXY 同时出现 / 只有 env / 完全不配置；env 展开与缺变量报错：url 里写用户与密码两个变量引用，以及引用一个未设置的变量；不支持的 scheme 与 vault 代理：url 为一个非 http 代理 scheme，另一份为 vault 引用
  当 代理段解析与来源判定：解析代理计划；env 展开与缺变量报错：解析；不支持的 scheme 与 vault 代理：解析
  那么 以下各条同时成立：
    - 代理段解析与来源判定：配置优先于 env（来源 Config），env 回退（来源 Env，http 与 https 各取各的），都不配置则返回 None； loopback 默认绕过
    - env 展开与缺变量报错：存在的变量展开进凭据（用户名可读）；缺失变量返回含变量名的错误
    - 不支持的 scheme 与 vault 代理：前者报不支持的 scheme；后者经 vault 源解析出端点

### Rule: config-web-search — 搜索凭据门控

场景: 配置凭据后才启用 等 5 项见证
  测试:
    过滤: test_web_search_enabled_with_configured_key
    过滤: test_web_search_absent_without_key
    过滤: test_web_search_provider_key_required_when_both
    过滤: test_web_search_single_provider_auto_selected
    过滤: test_web_search_env_precedes_plain_key
    过滤: test_web_config_edge_semantics
    层级: 单元
  假设 配置凭据后才启用：tavily 配 api_key_env 且变量存在 / 无任何凭据 / api_key 为空白 / 传入 None；双 provider 需要显式选择：tavily 与 bocha 都配好凭据；单 provider 自动选中：只有 bocha 配了凭据；env 先于内联 key，未设变量报错：同时给 api_key_env 与 api_key；web 配置边界语义：base_url 用非 http scheme / 合法覆盖 / 双 provider 中被忽略一侧的 base_url 非法
  当 配置凭据后才启用：解析；双 provider 需要显式选择：未写 provider 选择键、写 tavily、写未知值；单 provider 自动选中：解析；env 先于内联 key，未设变量报错：解析（变量存在 / 变量未设）；web 配置边界语义：解析
  那么 以下各条同时成立：
    - 配置凭据后才启用：第一种解析出 provider 与默认 base_url；后三种都返回 None（空白与缺失等价，无凭据即无 provider）
    - 双 provider 需要显式选择：未写时报错点名 `web.search.provider`；写 tavily 时选中 tavily 并把另一侧报为 ignored； 未知值报错点名合法集合
    - 单 provider 自动选中：自动选中 bocha 且使用其默认 base_url
    - env 先于内联 key，未设变量报错：存在时取 env 值；未设时返回含变量名的错误，绝不静默回落到内联 key
    - web 配置边界语义：非 http 报错点名 base_url 与 http；合法覆盖生效；被忽略一侧不参与解析（选中侧默认端点生效）

### Rule: config-mcp — MCP 服务器声明

场景: 两种形态与互斥校验 等 5 项见证
  标签: critical
  测试:
    过滤: test_mcp_server_config_two_forms_validated
    过滤: test_mcp_config_vocabulary_frozen
    过滤: test_mcp_server_config_error_paths
    过滤: test_mcp_servers_section_not_a_table_rejects
    过滤: test_mcp_env_table_form_resolves
    过滤: test_mcp_env_key_value_case_survives
    过滤: test_mcp_absent_config_zero_surface
    层级: 单元
  假设 两种形态与互斥校验：一个 stdio 服务器（command/args/env）与一个 remote 服务器（url/trusted/timeout），以及同时写 command 与 url 的坏段；配置词汇冻结：完整 stdio 段、完整 remote 段、各 stdio 独有键错挂在 remote 段、四种合法 scheme、裸段默认值；错误路径分类：env 元素缺等号、等号两边为空、env 非数组、url scheme 未知、无表单、args 含非字符串、 timeout 为 0 或负数或非整数、服务器段是标量、remote 段带 stdio 键；env 两种拼写等价：env 用数组成员与 TOML 表两种拼写，表里出现非字符串值；缺失配置零表面：传入 None / 无该段 / 空段
  当 两种形态与互斥校验：解析；配置词汇冻结：解析；错误路径分类：解析；env 两种拼写等价：解析；缺失配置零表面：解析
  那么 以下各条同时成立：
    - 两种形态与互斥校验：两形态各自成型（默认握手超时、kind 标签正确、timeout 覆盖生效）；混写报错点名服务器与两个表单键
    - 配置词汇冻结：两套键集各自解析；错挂报错点名服务器；冻结的 scheme 集合通过、集合外报错； 默认 trusted 关与默认超时成立；kind 标签固定为 stdio / remote
    - 错误路径分类：每种都返回点名相应键的分类错误（标量段只点名 section，不虚构表单键）
    - env 两种拼写等价：两种拼写归一成同一映射，键值大小写逐字保留（子进程收到原样变量）；表里非字符串值报错点名 env
    - 缺失配置零表面：三者都返回空列表（不发起任何连接尝试）

### Rule: config-lsp — LSP 服务器声明

场景: 全字段解析与默认值 等 2 项见证
  测试:
    过滤: test_lsp_config_full_fields_and_defaults
    过滤: test_lsp_config_missing_extension_map_is_classified_error
    层级: 单元
  假设 全字段解析与默认值：一份写满字段的服务器（含扩展映射、初始化选项、设置）与一份只有 command 加扩展映射的最小服务器， 以及完全没有 lsp 段的配置；缺扩展映射按服务器降级：一个服务器缺扩展映射、另一个为空表，旁边有良构服务器
  当 全字段解析与默认值：解析；缺扩展映射按服务器降级：解析
  那么 以下各条同时成立：
    - 全字段解析与默认值：顶层文档上限生效；全字段逐项对应（扩展名归一为小写并去前导点、设置里的驼峰键逐字保留）； 最小服务器拿到全部默认；完全缺席时取全部默认且无服务器无错误
    - 缺扩展映射按服务器降级：良构服务器照常解析，坏服务器各自产出一条点名服务器与键的错误（不整体失败）

### Rule: config-session-limits — 会话与工具限额

场景: 子代理整轮时钟 等 5 项见证
  测试:
    过滤: test_subagent_turn_timeout_key_resolution
    过滤: test_subagent_turn_timeout_zero_is_unbounded
    过滤: test_provider_retry_keys_resolution
    过滤: test_provider_retry_keys_type_strict
    过滤: test_tool_limits_default_without_config_or_key
    过滤: test_tool_limits_config_key_resolves
    过滤: test_tool_limits_mistyped_value_is_classified_error
    过滤: test_tool_limits_cap_enforced
    过滤: test_agent_settings_defaults_and_overrides
    过滤: test_agent_settings_mistyped_value_fails_startup
    过滤: test_collapse_settings_config_single_source
    层级: 单元
  假设 子代理整轮时钟：子代理整轮超时键设为正数 / 0 / 未设置；provider 重试键：派发与中流两个重试键显式设置、未设置、以及写成字符串或负数；工具执行期限：无配置 / 无键 / 显式 30 秒 / 0 与字符串 / 601 秒；并发与深度：子代理并发与最大深度缺席、单设、以及 0 与字符串与负数；压缩段单源：无压缩段 / 两个键都设 / 键名拼错
  当 子代理整轮时钟：解析会话限额；provider 重试键：解析；工具执行期限：解析工具限额；并发与深度：解析；压缩段单源：解析
  那么 以下各条同时成立：
    - 子代理整轮时钟：正数解析成对应时长；0 与未设置都解析成 None（无界），两者语义相同
    - provider 重试键：未设置时取文档默认；显式值覆盖两个面；字符串报错点名键，负数让启动失败
    - 工具执行期限：前两者取 120 秒默认；30 秒生效；0 与非整数报错点名键；超过 600 秒报错点名上限
    - 并发与深度：缺席取默认（4 与 2），单设各自生效；非法值让启动失败
    - 压缩段单源：缺席取核心默认；两键生效；拼错报未知键并点名该键

### Rule: config-memory — 记忆与 dream 配置

场景: 默认值与逐键覆盖 等 3 项见证
  测试:
    过滤: test_memory_settings_defaults_and_overrides
    过滤: test_memory_unknown_key_warns
    过滤: test_invalid_every_n_turns_rejected_at_startup
    过滤: test_invalid_dream_timeout_rejected_at_startup
    过滤: test_dream_gate_keys_resolve_and_reject_invalid
    层级: 单元
  假设 默认值与逐键覆盖：无配置 / 空配置 / 十三个键全部显式设置；拼错的键产诊断：memory 段写错一个键名，另一份写正确键；非正数与错类型让启动失败：各键分别写 0、负数、字符串
  当 默认值与逐键覆盖：解析；拼错的键产诊断：取未知键警告；非正数与错类型让启动失败：解析
  那么 以下各条同时成立：
    - 默认值与逐键覆盖：前两者给同一组默认；全设置时逐字段对应（布尔与整数都从合并表读出）
    - 拼错的键产诊断：错拼报一条含键名与 ignored 的警告；正确键静默；无配置时为空
    - 非正数与错类型让启动失败：每个情形都返回点名该键与正数规则的错误；同时三个轮末门控键默认 4 小时与 2 会话与 600 秒、 可独立覆盖，轮末 dream 默认开、非交互自动抽取默认关

### Rule: config-flags — 旗标与检查点

场景: 旗标覆盖与未知旗标报错 等 2 项见证
  测试:
    过滤: test_flags_from_config_overrides_and_rejects_unknown
    过滤: test_checkpointing_from_config_defaults_true_and_validates
    层级: 单元
  假设 旗标覆盖与未知旗标报错：旗标段设已知旗标为 true、无旗标、未知旗标、布尔字符串、非布尔；checkpointing 默认与校验：无该段 / 受信层设 false / 布尔字符串 / 未受信 local 设 false / 未知键 / 非布尔
  当 旗标覆盖与未知旗标报错：解析；checkpointing 默认与校验：解析
  那么 以下各条同时成立：
    - 旗标覆盖与未知旗标报错：已知旗标产出覆盖项；无旗标为空；未知旗标报错点名键与旗标目录；布尔字符串按共享布尔语法解析为真； 数字报错要求布尔
    - checkpointing 默认与校验：缺席默认开；受信 false 生效；布尔字符串解析为 false；未受信 local 被剥离并保持开启； 未知键报错点名键与目录；数字报错要求布尔

### Rule: config-lua — Lua 沙箱配置

场景: 沙箱限额默认与覆盖 等 3 项见证
  测试:
    过滤: test_lua_sandbox_settings_defaults_and_overrides
    过滤: test_lua_sandbox_settings_range_and_type_errors_named
    过滤: test_lua_fs_roots_shape_errors_named
    过滤: test_lua_enabled_from_config_boolean_only
    层级: 单元
  假设 沙箱限额默认与覆盖：无配置 / 空配置 / 显式超时与内存与根列表；越界与错类型点名键：超时为 0 与 601 与字符串，内存为越界两端与小数，根列表含空串或写成了字符串；lua 开关只接受布尔：该键缺席 / 真值 / 布尔字符串 / 非布尔字符串 / 数字
  当 沙箱限额默认与覆盖：解析；越界与错类型点名键：解析；lua 开关只接受布尔：解析
  那么 以下各条同时成立：
    - 沙箱限额默认与覆盖：前两者给默认（30 秒、128 MiB、空 roots）；显式值逐项生效
    - 越界与错类型点名键：每种都返回点名对应键的错误
    - lua 开关只接受布尔：缺席为 false；布尔值与布尔字符串为 true；非布尔字符串与数字报错点名该键

### Rule: config-hooks — 钩子配置

场景: 会话环境开关默认关、opt-in、在白名单内 等 6 项见证
  测试:
    过滤: test_config_hooks_session_env_absent_default_off
    过滤: test_config_hooks_session_env_optin
    过滤: test_config_hooks_session_env_whitelisted
    过滤: test_hook_mode_asyncrewake_expressible
    过滤: test_hook_mode_rejects_camelcase_spelling
    过滤: test_hook_config_mode_async_resolves
    过滤: test_hook_config_name_resolves_and_rejects_blank
    过滤: test_hooks_config_accepts_all_twenty_three_events
    过滤: test_hooks_config_accepts_all_twenty_three_events_230
    过滤: test_hooks_config_accepts_all_twenty_three_events_232
    过滤: test_hooks_unreachable_events_is_empty
    过滤: test_config_change_hook_section_accepted
    过滤: test_hook_prompt_form_restricted_to_user_prompt_submit
    过滤: test_prompt_form_restricted_in_multi_form_merge
    过滤: test_hook_array_of_tables_rejected_with_guidance
    过滤: test_hook_cross_layer_multi_form_priority
    层级: 单元
  假设 会话环境开关默认关、opt-in、在白名单内：会话环境开关缺席 / 为真；三种执行态词汇：mode 分别写三种合法小写词、驼峰形态、以及集合外单词；钩子名字：名字写了字符串 / 省略 / 空白串 / 数字；全部事件词表可配：钩子事件词表里的每个事件各写一段（含配置变更事件）；prompt 形态限单一事件：prompt 形态写在不支持的事件上（单层与跨层合并后胜出的两种路径）与支持的事件上；数组表形态与跨层表单优先级：同一事件写成数组表；global 的 shell 表单与 project 的 http 表单落在同一事件；以及完全无表单的段
  当 会话环境开关默认关、opt-in、在白名单内：解析；三种执行态词汇：解析；钩子名字：解析；全部事件词表可配：解析；prompt 形态限单一事件：解析；数组表形态与跨层表单优先级：解析
  那么 以下各条同时成立：
    - 会话环境开关默认关、opt-in、在白名单内：缺席读 false 且事件表照常解析；为真时读 true 且该键不被当成事件条目；两种情形都不产生违规
    - 三种执行态词汇：三个小写词分别解析为对应执行态；驼峰与集合外词报错点名该事件的 mode 键与完整合法集合
    - 钩子名字：字符串被保留、省略为无、空白串报错点名键与空白、数字报错点名键（不再静默忽略该行）
    - 全部事件词表可配：每个事件都解析出一条钩子；不可达事件集合为空（拒绝集已清空）
    - prompt 形态限单一事件：前者报错点名该表单与唯一允许的事件（合并路径同样在单点检查里被拒）；后者解析为 prompt 形态
    - 数组表形态与跨层表单优先级：数组形态报错说明一个事件只能有一个段；跨层合并后只留一条钩子且可执行表单胜出； 无表单报错点名事件与表单集合

场景: 未知钩子事件的报错不引用内部编号
  测试:
    过滤: test_hook_unknown_event_error_carries_no_contract_reference
  层级: 单元
  假设 一个 `[hooks.not_an_event]` 段
  当 解析配置
  那么 报错点名未知事件并给出合法示例，且不含合约编号或需求编号——用户只需要知道怎么写对

### Rule: config-diagnostics-privacy — 诊断段与零遥测

场景: 诊断默认值与覆盖 等 3 项见证
  测试:
    过滤: test_debug_table_defaults_cover_every_key
    过滤: test_zero_telemetry_no_outbound
    过滤: test_crash_report_opt_in
    层级: 单元
  假设 诊断默认值与覆盖：无该段 / 全部键显式设置；零遥测与崩溃上报 opt-in：默认配置 / global 层开启崩溃上报
  当 诊断默认值与覆盖：解析；零遥测与崩溃上报 opt-in：读取两个开关
  那么 以下各条同时成立：
    - 诊断默认值与覆盖：缺席取需求钉定的默认（机制开、`silent`、1000ms、50%、10s、50MB 每分钟、500ms、20 份、7 天）；显式值覆盖；错类型与非法级别各自报错点名键
    - 零遥测与崩溃上报 opt-in：默认两者皆关；显式开启后崩溃上报为真（遥测与崩溃上报都需显式 opt-in）

### Rule: debug-config-single-table — 一张配置表

两套配置描述同一件事时，合并必然要逐键对账，而没人会对账——旧表已有的键会在合并中静默消失
（实测：`metrics_keep_days` 在我第一版合并表里就丢了）。所以表只能有一张。

场景: 单表默认值与旧段迁移 等 4 项见证
  标签: critical
  测试:
    过滤: test_debug_table_defaults_cover_every_key
    过滤: test_legacy_diagnostics_section_migrates_once
    过滤: test_retired_keys_name_their_replacement
    过滤: test_metrics_keep_days_survives_the_merge
    层级: 单元
  假设 单表：无配置；旧段迁移：只有 `[diagnostics]` 段且含保留期键；退役键：`log_to_stderr` 或 `tui_footer`；合并完整性：旧表键全集
  当 单表：解析；旧段迁移：解析；退役键：解析；合并完整性：解析
  那么 以下各条同时成立：
    - 单表：十四键全部有值（含 `metrics_keep_days`），档位词汇只有一个（`off`/`silent`/`trace`/`verbose`）
    - 旧段迁移：键值映射进新表、产生一条迁移提示、`metrics_keep_days` 保留
    - 退役键：报错并点名替代面（`tui_footer` 指向 `/debug` 面板，`log_to_stderr` 指向调试文件面）
    - 合并完整性：旧表每个键在新表里都有对应项，缺一即失败

场景: 双表共存时旧表仍被迁移 等 1 项见证
  测试:
    过滤: test_legacy_table_survives_a_coexisting_debug_table
    层级: 单元
  假设 两表同时存在：全局层同时写了 `[diagnostics]`（含 `metrics_keep_days` / `incidents_keep`）
    与 `[debug]`（含同名 `metrics_keep_days`）
  当 解析
  那么 旧表先迁、`[debug]` 覆盖同名键、旧表独有的键保留；迁移提示仍触发——直接返回 `[debug]`
    会让旧表独有的键静默消失，而这正是本规则要消灭的失败形态

### Rule: config-file-history — 检查点存储位置

场景: 项目内 blob 池 等 2 项见证
  测试:
    过滤: test_file_history_dir_is_project_scoped
    过滤: test_legacy_file_history_dir_is_read_only_fallback
    层级: 单元
  假设 项目内 blob 池：任一项目根；旧全局池只读回退：有 home 与无 home 两种环境
  当 项目内 blob 池：求 blob 池路径；旧全局池只读回退：求旧池路径
  那么 以下各条同时成立：
    - 项目内 blob 池：落在该项目的 `.shadow/file-history`（与 `.shadow/sessions` 并列，清理面按项目隔离）
    - 旧全局池只读回退：有 home 时落在 home 下的 `.shadow/file-history`，无 home 时为空（合法的只读缺失）

### Rule: config-workspace-dirs — 额外工作目录

场景: 受信层加载两种写法 等 2 项见证
  测试:
    过滤: test_workspace_additional_directories_config_loads
    过滤: test_workspace_additional_directories_stripped_from_project_layer
    层级: 单元
  假设 受信层加载两种写法：该键写数组与写单个字符串；项目层剥离且显示面脱敏：项目层写该键
  当 受信层加载两种写法：加载；项目层剥离且显示面脱敏：加载并渲染
  那么 以下各条同时成立：
    - 受信层加载两种写法：两种写法都被同一个 getter 读成目录列表
    - 项目层剥离且显示面脱敏：违规记录该键、合并结果里集合为空；显示面对该安全键替换脱敏标记

### Rule: reload-scope — 变更范围三分

场景: 权限与普通设置的范围 等 2 项见证
  测试:
    过滤: test_permission_keys_apply_immediately
    过滤: test_security_keys_require_restart
    过滤: test_all_credential_classes_require_restart
    过滤: test_api_key_env_change_requires_restart
    过滤: test_proxy_change_requires_restart
    过滤: test_no_phantom_api_key_file_leaf
    层级: 单元
  假设 权限与普通设置的范围：权限键、模式键、sandbox 段；全部凭据类与代理需要重启：五个凭据类键、代理三键、以及一个不存在的伪凭据叶
  当 权限与普通设置的范围：分类范围；全部凭据类与代理需要重启：分类
  那么 以下各条同时成立：
    - 权限与普通设置的范围：权限键立即生效、技能热重载、模式键热重载、sandbox 需重启
    - 全部凭据类与代理需要重启：前两类全为需重启；伪叶不被判为需重启（不虚构凭据类）

### Rule: reload-diff — 变更 diff 与摘要

场景: config 变更分权限与设置 等 2 项见证
  测试:
    过滤: test_config_changes_classify_permission_vs_settings
    过滤: test_reload_classifies_case_variant_keys_normalized
    过滤: test_config_changes_added_removed_and_torn_file
    过滤: test_settings_diff_summary_lists_and_redacts
    过滤: test_settings_diff_summary_env_array_masked
    过滤: test_settings_diff_summary_none_when_same
    过滤: test_settings_diff_summary_removed_keys
    过滤: test_settings_diff_summary_quoted_dotted_key_distinct_from_nested
    层级: 单元
  假设 config 变更分权限与设置：两份配置分别改了权限键、模式键、凭据键；以及大小写变体段；以及新增键、删除键、撕裂的新旧侧；设置 diff 摘要：变更了普通键与凭据键、变更 env 数组里的凭据元素、两侧相同、删除键、带点引号键与嵌套兄弟并存
  当 config 变更分权限与设置：计算变更；设置 diff 摘要：生成摘要
  那么 以下各条同时成立：
    - config 变更分权限与设置：权限键归权限类且立即生效，其余归设置类且按需重启判定范围；大小写变体按小写键分类为需重启； 增删各自成行；撕裂一侧读成其键被移除（调用方在应用前用自己的解析错误拒绝）
    - 设置 diff 摘要：列出变更键与新值、凭据值替换脱敏标记且新旧明文都不出现、env 数组凭据同样遮蔽、相同返回空、 删除项单列、带点引号键按真实叶路径报告且不误报嵌套兄弟

### Rule: reload-primitives — 类级 diff 原语

场景: 变更归属与计数 等 6 项见证
  测试:
    过滤: test_manual_reload
    过滤: test_modified_change_attributes_correct_name
    过滤: test_reload_change_summary
    过滤: test_invalid_change_rejected
    过滤: test_reload_agents_diffs_and_rejects_invalid
    过滤: test_cache_prefix_rebuild_on_reload
    过滤: test_skill_and_plugin_changes_rebuild_prefix
    过滤: test_fingerprint_skill_covers_gate_fields
    过滤: test_running_subagent_not_interrupted
    过滤: test_command_kind_rescan_reports_changes
    过滤: test_reload_summary_lists_commands
    过滤: test_command_changes_classify_scope
    层级: 单元
  假设 变更归属与计数：两份技能表里只有第二项变化 / 一项新增一项删除；无效变更拒绝整个重载：候选技能缺描述字段；agent 定义的有效新增、正文编辑、缺描述的坏候选；前缀重建归因：技能或 agent 定义变化；技能指纹覆盖门控字段：只改允许工具、用户可调用、禁止模型调用三个 frontmatter 字段；agent 变更随 spawn 生效：同一 agent 定义指纹变化；命令类重扫：一份命令被改、一份被删、一份新增
  当 变更归属与计数：计算变更并生成摘要；无效变更拒绝整个重载：重载；前缀重建归因：生成报告；技能指纹覆盖门控字段：计算技能指纹；agent 变更随 spawn 生效：计算变更；命令类重扫：重扫
  那么 以下各条同时成立：
    - 变更归属与计数：变更归属到正确条目名（不左移），摘要分别给新增与修改与删除计数
    - 无效变更拒绝整个重载：坏候选返回含描述字段名的错误且旧定义集保持不变；agent 的新增与编辑各报一条，摘要标记 前缀需重建
    - 前缀重建归因：需要重建前缀且变更可归因（两者都进系统提示）
    - 技能指纹覆盖门控字段：三种编辑各自改变指纹（否则会话内的门控会静默沿用旧白名单）
    - agent 变更随 spawn 生效：变更归属到条目名、操作为修改、范围为热重载（下一次 spawn 解析新定义）
    - 命令类重扫：改与删各成行、新增报新增；摘要含命令类明细行且不要求重建前缀（分发器原地换表）； 命令变更一律热重载

场景: 摘要面按类明细与重启键
  测试:
    过滤: test_summary_text_carries_per_class_detail_and_restart_keys
    层级: 单元
  假设 权限键、凭据键与一个新的钩子同时变化；以及零变更报告
  当 生成摘要
  那么 标题计数稳定、按类明细逐类列出、重启键列表只列需重启的键；零变更时不带空明细尾巴

### Rule: watcher-debounce — 防抖与完整读

场景: 写入静默后才上报 等 2 项见证
  测试:
    过滤: test_watcher_flushes_on_quiescence
    过滤: test_watch_auto_reload
    过滤: test_debounce_core_coalesces_burst_into_one_report
    过滤: test_debounce_core_long_writer_never_flushes_mid_write
    过滤: test_debounce_core_split_bursts_report_per_window
    过滤: test_debounce_core_tracks_distinct_paths_in_one_window
    层级: 集成
  假设 写入静默后才上报：一个文件被分多次写入（间隔小于防抖窗）；纯核防抖语义：窗口内的两次写 / 持续写跨窗 / 被真实窗口间隔分开的两段写 / 一个窗口内两条不同路径再重复
  当 写入静默后才上报：观察器上报；纯核防抖语义：逐 tick 调静默判定
  那么 以下各条同时成立：
    - 写入静默后才上报：只有写入流静默之后才上报，且上报路径就是被改文件；集成面拒绝任何其它路径的报告
    - 纯核防抖语义：突发合并成恰一次上报（不中途刷出）、持续写期间零上报且停止后恰一次、两段各自上报一次且无第三次、 一个窗口内两条路径各一次按首次出现顺序且已刷过的路径可重新武装

### Rule: watcher-bounds — 有界、去重与存活

场景: 事件队列有界且去重非二次 等 5 项见证
  测试:
    过滤: test_event_queue_is_bounded
    过滤: test_distinct_path_batch_is_not_quadratic
    过滤: test_duplicate_batch_dedupes_in_first_seen_order
    过滤: test_observer_reports_events_under_continuous_writes
    过滤: test_phase_observer_reports_the_watcher_step
    过滤: test_missing_root_is_skipped
    过滤: test_structural_event_predicate
    过滤: test_watcher_stays_live_after_a_symlink_child_is_replaced
    过滤: test_wait_change_distinguishes_timeout_from_disconnect
    层级: 单元
  假设 事件队列有界且去重非二次：4 万条不同路径的事件批次 / 2 万条只落在 4 条路径上的批次；持续写入下观察者仍按时间上报：连续写入风暴跨越多条观察周期 / 一次写入驱动防抖插入与随后的静默 flush；缺失根跳过而非整体失败：监视列表里有一个不存在的根与一个存在的根；结构性事件重挂牌：创建与删除与改名事件、数据写与访问事件；以及被监视根下的软链子项被 unlink 后重新链接再编辑其目标；等待语义区分超时与断连：安静窗口 / 有写入 / 观察器半身被丢弃
  当 事件队列有界且去重非二次：喂入防抖核；持续写入下观察者仍按时间上报：观察者与阶段观察器就位；缺失根跳过而非整体失败：启动观察器并写入；结构性事件重挂牌：判定是否结构性事件并观察；等待语义区分超时与断连：等待变更
  那么 以下各条同时成立：
    - 事件队列有界且去重非二次：队列容量常量不超过 4096；4 万条去重耗时远低于线性预算（二次去重即红）；重复批次只留 4 条 且按首次出现顺序
    - 持续写入下观察者仍按时间上报：事件观察者至少上报一次（时间驱动，不等静默）；阶段观察器收到去抖插入与 flush 两个阶段标记
    - 缺失根跳过而非整体失败：启动成功，存在的根照常上报变更
    - 结构性事件重挂牌：只有结构性事件触发重挂牌（数据写不触发）；重链后的编辑仍被上报（零事件即 2026-10-29 缺陷）
    - 等待语义区分超时与断连：安静是超时（继续等）、变更返回路径、通道关闭是断连

### Rule: provider-client-identity — 客户端身份配置

场景: 身份键解析与校验
  测试:
    过滤: test_provider_identity_absent_is_none
    过滤: test_provider_identity_reads_top_level_keys
    过滤: test_provider_identity_blank_values_are_unset
    过滤: test_provider_identity_rejects_invalid_header_name
    过滤: test_provider_identity_rejects_header_value_control_chars
    过滤: test_provider_identity_rejects_non_string_keys
    过滤: test_provider_identity_rejects_reserved_header_names
    过滤: test_provider_identity_rejects_per_vendor_placement
  层级: 单元
  假设 `[provider]` 分别缺席两个键、配置合法值、配置空白值、配置含空格的非法头名、配置含换行的 UA、配置非字符串值、配置 `content-length` / `Host` / `authorization` 这类 shadow 自己会设置的保留头名、把键写在 `[provider.deepseek]` 这样的厂商子表里
  当 解析 provider 身份配置
  那么 以下各条同时成立：
    - 两个键都缺席时返回 unset，不发明默认 UA 或默认头名
    - 合法值原样返回，头名保留 operator 的拼写
    - 空白值按未配置处理（不发送空头）
    - 非法头名与含控制字符的 UA 返回点名 `provider.<key>` 的分类错误，不静默回落
    - 非字符串值返回点名键与合法类型的分类错误
    - 保留头名（HTTP 栈或适配器自己会设置的头）在启动期被拒，不等到请求期才由上游报协议错误
    - 写在厂商子表里的身份键在启动期报错并指出正确的顶层位置，不静默失效

<!-- 来源: REQ-SHADOW-056 自定义系统基线 prompt -->

### Rule: config-prompt-section — `[prompt]` 基线段

`[prompt]` 两个键：`baseline`（内联全文）与 `baseline_file`（路径）。两者都是字符串，
同给即分类错误——两份基线文本无法合并，静默取一个会让另一份消失。

这两个键不是安全键，而是受项目信任门约束。取证结论：安全键在项目层是无条件剥离的
（`merge_layer` 对 `Layer::Project` 一律剥），若把它们登记为安全键，在项目 shadow.toml
里指定模板位置这个诉求当场落空。改用 `project.instructions` 的口径：未受信时项目层整段移除，
受信后生效——恶意 checkout 在未受信状态下无法改写 agent 身份。

这道门是层次级的，不是访问器级的：`[prompt]` 还可以来自操作者自己的全局层、
`.shadow.local` 层与内联表，按项目信任在访问器上再拦一次会把操作者自己的基线在每个
未受信检出里静默关掉（访问器返回 None 的语义是「没有基线」，不是「被禁止了」）。

`baseline_file` 的相对路径以声明该键的配置文件所在目录为锚，跟随合并的 last-wins 顺序，
因此从任何工作目录启动都解析到同一份文件。这不等于项目目录：全局配置里的基线若锚在项目目录，
检出只要附一个同名文件就能劫持操作者自己的基线。绝对路径与跳出该配置目录的路径一律拒绝，
无文件来源（内联表）的相对路径是分类错误——不静默借用别层的锚点。

场景: 两个键互斥与类型校验 等 4 项见证
  标签: critical
  测试:
    过滤: test_prompt_section_absent_yields_none
    过滤: test_prompt_section_reads_inline_baseline
    过滤: test_prompt_section_reads_baseline_file
    过滤: test_prompt_section_rejects_both_keys
    过滤: test_prompt_section_rejects_non_string_values
  层级: 单元
  假设 `[prompt]` 缺席；只写 `baseline`；只写 `baseline_file`；两个键同时给出；某个键写成整数
  当 解析配置
  那么 以下各条同时成立：
    - 缺席：两个访问器都返回 None，不发明默认值
    - 只写 baseline：内联文本原样返回
    - 只写 baseline_file：路径原样返回（解析是消费方的事）
    - 两个键同时给出：分类错误并点名两个键
    - 非字符串值：分类错误并点名键与合法类型

场景: 未受信项目剥离 [prompt]
  测试:
    过滤: test_untrusted_project_prompt_section_stripped
    过滤: test_trusted_project_prompt_section_exposed
  层级: 单元
  假设 项目 shadow.toml 写了 `[prompt] baseline_file`，分别在未受信与受信两种状态下加载
  当 加载合并配置
  那么 未受信时该段在加载期被移除且访问器返回 None；受信后返回操作者写的值

场景: 信任门只剥项目层，操作者自己的基线在未受信检出里仍生效
  测试:
    过滤: test_prompt_baseline_survives_an_untrusted_project
    过滤: test_untrusted_project_prompt_does_not_claim_the_anchor
  层级: 单元
  假设 操作者全局配置写了 `[prompt] baseline`（或 `baseline_file`），项目未写该段且项目未受信
  当 加载合并配置
  那么 全局段保留、访问器返回操作者的值；被剥掉的项目声明也不会抢占路径锚

场景: baseline_file 的路径锚与越界拒绝
  测试:
    过滤: test_prompt_baseline_file_resolves_against_config_dir
    过滤: test_prompt_baseline_file_anchors_at_declaring_global_config
    过滤: test_prompt_baseline_file_from_inline_layer_has_no_anchor
    过滤: test_prompt_baseline_file_rejects_absolute_path
    过滤: test_prompt_baseline_file_rejects_parent_escape
  层级: 单元
  假设 项目配置声明相对路径 `prompts/base.md`；全局配置声明 `my-baseline.md` 且当前仓库有同名文件；内联表声明相对路径；声明绝对路径；声明 `../outside.md`
  当 解析 baseline_file
  那么 以下各条同时成立：
    - 项目内的相对路径：解析成该项目配置目录下的 prompts/base.md，与进程 cwd 无关
    - 全局声明的相对路径：解析到全局配置目录，仓库里的同名文件不参与（检出无法劫持操作者的基线）
    - 内联表声明的相对路径：分类错误说明没有锚点，不借用别层目录
    - 绝对路径：分类错误点名该路径
    - 跳出配置目录：分类错误点名该路径
