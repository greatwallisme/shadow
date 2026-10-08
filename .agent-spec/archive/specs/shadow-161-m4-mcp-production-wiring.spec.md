spec: task
name: "shadow-161-m4-mcp-production-wiring"
inherits: project
tags: [m4, review-fix, mcp, tools, config, done]
depends:
  - shadow-006-tool-system
  - shadow-012-mcp-client
estimate: 2d
---

## 意图

排除暗坑台账 P-01（findings.md）：shadow-mcp 库完整（McpClient 三传输 +
register_mcp_tools(registry, server_name, client, tools, trusted) 签名就绪，
2026-08-25 实证）但在 core/cli 生产零调用者——**MCP 服务器从未接进工具注册表，
PRD §6.2 扩展生态整体缺失**。本合约把 MCP 客户端接入生产装配链：配置声明
服务器 → 启动连接枚举工具 → 经既有注册函数注入注册表 → 工具调用走既有审批
管线，失败单机降级不阻断主流程。

## 已定决策

- 配置键族：[mcp.servers.<name>] 两形二选一——stdio 形 command(+args 数组+
  env 数组)、remote 形 url（http/https 走 streamable HTTP，sse 走 SSE scheme
  自动选传输）；同段混写两类键启动报分类错误；未配置任何 server 时整面
  缺席零开销。[161 修订] env 为 "KEY=VALUE" 字符串数组而非表：合约 047
  冻结的全表键小写归一会把表形 env 的变量名（如 NODE_OPTIONS）破坏成小写，
  数组元素是值不受归一影响；解析产物 McpServerDeclaration 落 shadow-config
  （单源），shadow-mcp 侧 McpWiringServer 为最小消费面，转换函数落 cli
  （resolve_mcp_servers，依赖方向 config←mcp 禁止反向）
<!-- lint-ack: decision-coverage — 由双形态与降级场景覆盖 -->
- 装配点唯一：registry 构建助手（run/interactive/rpc 三入口共享的单点
  wire_mcp_into_registry，156 的 register_web_tools 同处扩展）在 builtin 与
  web 工具注册后逐 server 连接——initialize → tools/list →
  register_mcp_tools 注入，工具名沿用库内既定命名规则（返回值清单即注册
  结果），不自造第二套前缀；每 server 单连接：握手成功的 client 即工具
  共享连接，禁止二次 dial（会 spawn 重复 stdio 子进程并孤儿化握手连接）
- 失败语义：单 server 连接或枚举失败=启动警告一条（含 server 名与错误类
  transport/protocol/handshake）并跳过该 server，其余 server 与主流程照常；
  全部失败亦不阻断会话建立；配置解析错误（混写形/坏 scheme/坏超时）在装配
  点分类报告后同样不中断会话（降级非中止）
- 信任与安全分级：trusted=true 时工具输出直通；false（默认）时输出经
  shadow-sanitize 边界清洗（033 mcp-data 面，库内 sanitize_for_context 单源）；
  工具并发安全默认 false（串行）、审批随 permissions.mode 既有语义
  （012 McpTool 的 Ask 直拒为库内既有公开语义，接线不重构；153 的
  park-on-gate 升级属 McpTool 自身后续演进面）。
  [2026-09-27 审核修订 MC-5] 信任语义措辞归真：`trusted=true` 并不直通模型——
  它只跳过 MCP 本地清洗与归因前缀；MCP 工具恒声明 `external_output=true`，
  输出在 shadow-core 编排器 033 咽喉点仍被 `sanitize_for_model_context`
  幂等包裹（`<external-data>` 边界）。清洗单源 =
  `shadow_sanitize::sanitize_for_model_context`（`sanitize_for_context`
  wrapper 按 MC-12 退役，McpTool::run 与编排器咽喉点消费同一函数）；
  `McpServerReport.trusted` 文档与 `/mcp` 面板措辞同步为真实语义
  （trusted：跳过 MCP 归因前缀），`McpTrust` 死枚举退役（033 面随迁）
<!-- lint-ack: observable-decision-coverage — 由不可信输出边界清洗场景与 trusted 包裹场景覆盖 -->
- 连接超时 connect_timeout_secs（[mcp.servers.<name>] 段内）默认 10（严格
  正整数），同时封顶握手与后续工具调用；调用超时取 ToolContext.timeout
  既有链。
  [2026-09-27 审核修订 MC-11] HTTP 单请求超时参数化：`post_json` 的 30s
  硬编码退役，超时取该 server 的 `connect_timeout`（装配面
  `McpServerConfig.timeout` 同源传入）——`connect_timeout_secs` 真正同时
  封顶握手、HTTP 单请求与外层等待；`spawn_blocking` 阻塞线程不可取消属
  平台事实（外层超时后内层读至超时点自然收尾），文档注明残余
- [161 修订] 安全键面：mcp.servers.<name>.env 的凭证形叶名（token/api_key
  等 SENSITIVE_KEYS 单源）随既有 SecurityKeyPolicy 在项目层自动剥离并记
  violation（数组整体存续、元素键名不参与分类——数组元素是值）；command/
  args/url 非安全键，项目层可声明
- [161 评审修订] env 传播闭环：McpServerDeclaration 解析出的 env 必须抵达
  stdio 子进程——to_server_config 的 stdio 臂经 McpServerConfig::with_env
  携带全部变量，禁止在装配面截留（首版实测断点：声明解析全绿而子进程零变
  量）；以 mock --echo-env 回显子进程自身环境实证传播
- [161 评审修订] 展示面脱敏：数组元素是值，SENSITIVE_KEYS 叶名谓词按点路径
  匹配不到 "KEY=VALUE" 形元素，凭证明文会直达 shadow config / Debug /
  Display（052/080 三面共用 redact_security）——展示边界增加值形态二次过：
  数组字符串元素按 `KEY=` 前缀取变量名，命中 SENSITIVE_KEYS 单源（全词相等，
  不做包含匹配防过度）整个元素替换为 REDACTED 标记；解析产物（喂子进程的
  值）永不脱敏
- [161 评审修订] 混形零静默：remote 形段出现 stdio 专属键（args/env）与
  command+url 混写同类，分类错误点名 server；非表 section 的错误消息点名
  section 本身（mcp.servers.<name>），不虚构不存在的 form 键
- [161 评审修订] 警告面完备：077 名字冲突被跳过的工具（register_mcp_tools
  返回的跳过清单）不得静默——每个被跳过工具计入一条 protocol 类警告列名；
  警告错误类取 McpError::kind() 单源映射，不自建第二套分类
- 测试纪律：stdio 形以仓库自带 shadow-mcp-mock 演示二进制为真实子进程夹具，
  remote 形以本地 TcpListener mock 回放握手与工具响应；CI 零外网

## 边界

### 允许修改
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/lib.rs（SAMPLE_CONFIG 样例段，字节镜像守卫同步）
- crates/shadow-cli/Cargo.toml（新增 shadow-mcp 依赖，156 先例）
- crates/shadow-config/src/lib.rs
- crates/shadow-mcp/src/**
- crates/shadow-mcp/tests/transports.rs（[2026-09-27 修订 MC-5] trusted 包裹场景测试）
- shadow.toml.example
- specs/assets/shadow-156-web-config-example.toml

### 禁止做
- 不改 McpClient/三传输/register_mcp_tools 的既有公开语义（接线是消费不是重构）
- 不自建第二套 MCP 工具命名或审批通道（走既有注册函数与 PermissionGate）
- 未声明的 server 不得发起任何连接（无扫描自动发现）
- 不做 OAuth/resource 提示等 roadmap 面
- env 声明不得在装配面截留：to_server_config 后子进程环境必须含全部声明
  变量（161 评审修订的传播红线）
- 脱敏只发生在展示边界（redact_security 面）：禁止在解析/装配链上改写
  env 值（子进程拿到的是原文）

## 排除范围

- SSE 流式推送型 server 能力协商之外的 resource/prompt 面（仅 tools）
- 多 server 拓扑依赖与启动顺序编排
- WebUI/server(029) 侧 MCP 管理（162 面）

## 完成条件

### Rule: config-wiring — 配置与装配

场景: stdio server 配置进注册表（critical）
  标签: critical
  测试:
    过滤: test_mcp_stdio_server_tools_registered
    层级: 集成
  假设 配置一个指向 shadow-mcp-mock 的 stdio server 且 mock 提供 demo 工具
  当 三入口任一完成 registry 组装
  那么 mock 的工具以库内既定命名出现在注册表且 definitions 可枚举

场景: 双形态配置校验
  测试:
    过滤: test_mcp_server_config_two_forms_validated
    层级: 单元
  当 分别构造 command 形 / url 形 / 两类混写形
  那么 前两者解析为对应传输目标，混写形返回分类错误

场景: env 抵达子进程（critical）
  标签: critical
  测试:
    过滤: test_mcp_stdio_env_reaches_child_process
    层级: 集成
  假设 stdio server 声明 env 数组且 mock 以 --echo-env 回显自身环境
  当 装配后通过注册表调用该工具
  那么 工具输出含声明的 NAME=VALUE 对（传播断点=161 评审排除的 P-01 同形态）

场景: 名字冲突跳过留警告
  测试:
    过滤: test_mcp_name_collision_surfaces_warning
    层级: 集成
  当 server 广播与在册工具同名的工具（077 守卫拒替换）
  那么 注册表保持在册工具不动、装配返回一条 protocol 类警告列名被跳过工具

场景: 展示面凭证脱敏
  测试:
    过滤: test_mcp_env_credentials_redacted_in_display
    层级: 单元
  当 env 数组携带 SENSITIVE_KEYS 全词命中的 KEY=VALUE 元素且用户查看生效配置
  那么 展示输出中该元素整体替换为 redaction 标记、非敏感元素原样、
  解析产物（子进程取值）不脱敏、清单外名字（含敏感词但非全词）不过度匹配

场景: 单 server 失败降级
  测试:
    过滤: test_mcp_single_server_failure_degrades
    层级: 集成
  当 配置两个 server 且其一命令不存在
  那么 该 server 启动警告含名称与错误类、另一 server 工具照常注册、
  会话正常建立

场景: 未配置零开销
  测试:
    过滤: test_mcp_absent_config_zero_surface
    层级: 单元
  当 无任何 [mcp.servers] 配置时组装
  那么 零连接零注册且注册表与现状逐字节一致

场景: 形态诊断精确点名
  测试:
    过滤: test_mcp_servers_section_not_a_table_rejects
    层级: 单元
  当 section 为标量 / remote 形段携带 args 或 env 键 / remote 形段携带 command 键
  那么 三者均为分类错误：标量错误点名 section 不虚构 form 键、
  args/env 错误点名 server 与 stdio 形冲突、command 错误点名 command 与 url 两形

### Rule: call-path — 调用与安全分级

场景: 不可信 server 输出边界清洗（critical）
  标签: critical
  测试:
    过滤: test_mcp_untrusted_output_sanitized_boundary
    层级: 集成
  假设 trusted=false 的 mock 工具回显指令样式文本
  当 通过注册表调用该工具
  那么 输出经数据边界标注进入 ToolOutput（033 单源）

场景: trusted 输出在编排器边界仍被包裹（2026-09-27 新增）
  测试:
    包: shadow-mcp
    过滤: test_trusted_mcp_output_still_boundary_wrapped
    层级: 集成
  假设 trusted=true 的 MCP 工具返回任意文本
  当 该结果经编排器 external_output 咽喉点
  那么 进入模型上下文的形态仍以数据边界包裹开头（无归因前缀）

场景: connect_timeout 封顶 HTTP 单请求（2026-09-27 新增）
  测试:
    过滤: test_post_json_timeout_follows_connect_timeout
    层级: 集成
  假设 一个对 POST 只收不回的本地 server 且 connect_timeout 配置为亚秒值
  当 该 server 的工具被调用
  那么 请求在 connect_timeout 量级内失败（非 30s 固定上限）
  并且 错误文本含超时描述

场景: 调用走既有审批管线
  测试:
    过滤: test_mcp_tool_call_permission_gated
    层级: 集成
  当 permissions.mode 为 ask 时模型调用 MCP 工具
  那么 该调用进入既有审批门而非旁路直执

场景: 连接超时分类
  测试:
    过滤: test_mcp_connect_timeout_classified
    层级: 单元
  当 连接等待超过 connect_timeout_secs 仍无握手响应
  那么 按超时类降级路径处理、启动警告留诊断且会话照常建立
<!-- lint-ack: external-io-error-strength — 已用本地 TcpListener 桩回放真实边界，非 mock-only -->

### Rule: orphan-closure — 暗坑排除守卫

场景: 孤儿复扫归零守卫（critical）
  标签: critical
  测试:
    过滤: test_mcp_register_has_production_caller_structural
    层级: 守卫
  假设 全 workspace 非 tests 文件源码
  当 扫描 register_mcp_tools 与 McpClient 的生产引用
  那么 在 cli/core 生产段存在真实调用点（P-01 排除标准第二条机械化）

场景: 真机端到端
  测试:
    过滤: test_mcp_end_to_end_tool_invocation
    层级: 集成
  当 会话中模型调用已注册的 mock 工具
  那么 mock 收到调用并返回结果、结果进入会话事件流（tools/list 与 call 全链）

## 排除范围

- resources/prompts 能力面、OAuth 授权流
- server 动态热插拔与运行期重连退避策略
- serve/WebUI 的 MCP 管理界面
