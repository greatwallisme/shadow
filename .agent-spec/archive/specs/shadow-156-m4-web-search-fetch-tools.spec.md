spec: task
name: "shadow-156-m4-web-search-fetch-tools"
inherits: project
tags: [m4, feature, tools, config, sanitize, done]
depends:
  - shadow-006-tool-system
  - shadow-033-prompt-injection-defense
  - shadow-121-m4-ssh-production-wiring
estimate: 2d
---

## 意图

处置用户 finding（findings.md「相关工具」节）：web_search 与 web_fetch 尚未实现
（PRD §6.7.1 工具表在列、标注 M2 与「需显式反污染 §7.6」，属 PRD 内未兑现项）。
用户定夺技术路线：web_search 基于 Tavily 或博查（Bocha）开发，两者均需 API
key/token 认证，经 shadow.toml 配置——**配置了密钥才启用该工具，未配置就不启用**
（模型工具表不可见）；web_fetch 为无凭证直抓，恒启用。两家 API wire 形状已对
官方文档核实（2026-08-24）：Tavily POST /search + Bearer 头 + results[] 三字段；
博查 Bearer 头 + Bing 兼容 data.webPages.value[] 形状。

## 已定决策

- 注册面：两工具追加在内建表尾（任务工具族 TaskList 之后），既有 11 工具插入序零变动（006
  字节稳定纪律）；`is_concurrency_safe=true`、`external_output=true`（走既有
  spill/预算管线）、InterruptBehavior::Cancel、默认免审批（PRD 表列）
- 门控语义：shadow-config 新增单源解析器 `web_search_from_config ->
  Option<ResolvedSearchProvider>`；装配分三层——解析上移（run.rs / 
  interactive.rs / rpc.rs 三入口各自在装配 gated_context 之前调用单源
  解析：Err=启动失败终止入口、双配警告一次在入口发出）→ 注册表插行
  （三处 `builtin_registry()` 之后同型追加：Some 则 register(WebSearchTool)、
  None 则不进表，web_fetch 恒注册）→ context 挂 target（gated_context
  新增 `web_search: Option<WebSearchTarget>` 参数单点 `with_web_search`，
  只接收已解析结果不再读配置）；子代理经 child_context_for 逐字段克隆
  新增 web target 字段自然继承（[2026-09-25 评审修订 AG-1] 继承的成立面改为
  装配层整体副本：生产装配点原把 base 裁成 6 字段致 web_search 在子上下文恒
  None，base 改父上下文副本后克隆成立；生产装配守卫场景见 124
  `test_wire_assembly_child_context_carries_inherited_faces`）
<!-- lint-ack: observable-decision-coverage — 由门控规则四场景覆盖 -->
- 配置键形状：`[web.search.tavily]` 与 `[web.search.bocha]` 两段，各含
  `api_key`（明文，不推荐）/ `api_key_env`（环境变量名，优先）/ `base_url`
  （可覆盖端点）；安全分类经 shadow-execpolicy SecurityKeyPolicy 类级扩展：
  `web.search.*` 前缀的 api_key/api_key_env/base_url 叶名新增入分类器
  （api_key 叶名本就命中 SENSITIVE_KEYS 单源、api_key_env 与 base_url
  叶名不在单源内——与既有 provider.* 凭证叶名集合同型分支；base_url
  入分类的理由：项目层不得把携带真实 Bearer 密钥的请求导向任意端点，
  凭证外泄面与凭证键同级），项目层不可设置；`[web.search] 
  provider` 键：仅一家配置时可省，两家同配时必填且取值仅 tavily|bocha，
  缺失启动报错
- Tavily wire（官方文档实证）：POST https://api.tavily.com/search（base_url 可
  覆盖），Authorization: Bearer <key>，body query + max_results + search_depth=
  basic + topic=general + include_answer=false；解析 results[].title/url/content/
  score；count 钳制上限 20
- 博查 wire（官方文档实证）：POST https://api.bochaai.com/v1/web-search
  （base_url 可覆盖，api.bocha.cn 备选域写入样例注释），Authorization:
  Bearer <key>，body query + count + summary=true + freshness=noLimit；解析
  data.webPages.value[].name/url/snippet/summary；count 钳制上限 50；
  code!=200 或 HTTP 401/403/429 按错误码表分类
- 错误分类：认证失败（Tavily 401 / 博查 Invalid API KEY）、限频（两家 429）、
  余额不足（博查 403 / Tavily 432 计划用量超限——2026-08-26 真网实证：
  dev plan 配额耗尽返回 432 与 JSON detail，非文档标注码）三类
  ToolError::Execution 消息前缀可辨，供应商名随行；
  网络错误与超时不伪装成空结果；错误 detail 一律有界——响应体先经
  1 MiB 读取帽再截断至 512 字符入错误消息（错误页与故障端点不能借错误
  路径注入超长文本）；分类前缀运行时构造（Cow<'static, str>），零
  Box::leak
- 启动错误语义（048 纪律）：解析错误（两家同配缺 provider 选择键、
  api_key_env 声明未设、非 http(s) base_url、键形状错误）是**启动失败**
  非警告——run/rpc 以 exit 2 终止、interactive 以错误退出，与会话继续的
  「未配置=不启用」正常态严格区分；解析上移至三入口（run/rpc/interactive
  各自在 gated_context 之前调用单源解析），gated_context 只接收已解析
  target，不再承担错误上报
- 错误路径反污染（033 红线的 Err 臂闭环）：orchestrator finish_outcome
  的 Err 臂对 external_output 工具的错误文本同样过
  sanitize_for_model_context 单源 chokepoint——外部端点的错误响应体与
  成功响应体同源不可信，chokepoint 不得只覆盖 Ok 臂
- 共享 HTTP client（provider 适配器同型先例）：web_search 与 web_fetch
  各持一个进程级 OnceLock<reqwest::Client>，超时以 per-request
  RequestBuilder::timeout 下发——并行批次复用连接池，不逐调用新建
  client/TLS 握手
<!-- lint-ack: decision-coverage — 由认证失败与限频余额两场景覆盖 -->
- 反污染边界（PRD §7.6/033）：搜索结果与抓取正文一律先经
  shadow-sanitize::sanitize_for_model_context 清洗并以 wrap_for_model_context
  加数据边界标注后进入 ToolOutput；可疑发现以 `[suspicious content stripped: …]`
  前缀呈现在包裹块上（2026-10-04 批1修订：SuspiciousContent 会话事件零生产者
  已退役，可观测面=前缀，033 同批）
<!-- lint-ack: observable-decision-coverage — 由反污染边界场景覆盖 -->
- web_fetch 行为：GET 仅接受 http/https scheme；重定向上限 5；**HTTP status
  先行**——非 2xx 立即返回 http error 分类（不读响应体，错误页不占带宽、
  代理 502+二进制 Content-Type 不再误分类为 content-type 错）；响应体抓取
  上限 2MiB、超限截断带 truncated 标记（052 输出预算家族语义）；响应体按
  Content-Type 分派——text/html 经 html2text（纯 Rust crate，三平台同源）提取
  正文（script/style 内容不出现），text/* 与 application/json 直通，其余类型
  （二进制/未知）返回分类错误不产出乱码；**缺失 Content-Type 头为一类独立
  分类错误**（missing content type，报错点名缺头，不落入空反引号费解形态）；
  超时取 ToolContext.timeout（per-request 下发）；取消旗响应——dispatch 前
  检查一次、流读循环逐 chunk 检查（慢速大响应可即时中止）；UA 标识
  shadow-web-fetch/<pkg_version>
- 结果输出格式（送模型的精确形状，sanitize 包裹前）：每条结果三行——
  序号行 `N. {title}`、URL 行（两个空格缩进）、摘要行（两个空格缩进）；
  条目间单空行；默认条数 8（tavily max_results 与 bocha count 同值下发，
  各自上限钳制不变）；**结果条目以 url 字段为有效性键——缺 url 或非对象
  条目过滤丢弃，不渲染空三行组**（上游形状漂移时要么有效行要么
  invalid response 分类错误，不产生无信息空行）；web_fetch 正文首行为
  来源行 `URL: {url}`，其后为提取正文
- 两工具 schema description 定稿（模型行为关键面）：web_search=发现未知信息
  源并返回标题/链接/摘要；web_fetch=读取已知 URL 的网页正文；描述明确二者
  分工避免误用
- 完整配置样例定稿资产：specs/assets/shadow-156-web-config-example.toml
  （内容并入 SAMPLE_CONFIG（crates/shadow-cli/src/lib.rs 单源）注释段，
  shadow.toml.example 字节镜像与 tests/config_init.rs round-trip 随迁绿；
  两家段各三键注释形态：api_key_env / api_key / base_url——凭证键是安全
  键，样例只以注释指向 .shadow.local/全局层，与 provider 密钥注释同型）
- 边界语义补钉：api_key/api_key_env 解析为空白串视为未配置；两家同配且
  provider 指定时另一家忽略并启动警告一次；base_url 非 http/https 方案时
  返回分类错误；代理沿用 reqwest 环境代理探测（HTTP_PROXY/HTTPS_PROXY/
  NO_PROXY），不新增代理配置键；两工具超时一律取 ToolContext.timeout
  （默认 30s），不另设 web 专有时长
<!-- lint-ack: decision-coverage — 由边界语义场景与样例模板守卫覆盖 -->

## 边界

### 允许修改
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/tools/mod.rs
- crates/shadow-core/src/tools/orchestrator.rs
- crates/shadow-core/src/subagent/mod.rs
- crates/shadow-core/src/lib.rs
- crates/shadow-core/Cargo.toml
- crates/shadow-config/src/lib.rs
- crates/shadow-execpolicy/src/security.rs
- crates/shadow-cli/src/run.rs
- crates/shadow-cli/src/interactive.rs
- crates/shadow-cli/src/rpc.rs
- crates/shadow-cli/src/lib.rs
- crates/shadow-cli/tests/config_init.rs
- Cargo.toml
- shadow.toml.example
- specs/shadow-006-tool-system.spec.md
- specs/shadow-134-m4-config-init-sample.spec.md

### 禁止做
- 不改变既有 11 工具的注册顺序与 schema（追加式扩展）
- 未配置密钥时不得让 web_search 出现在模型可见工具表中（用户门控指令为绝对
  规则，禁止「注册但报配置错」的 ssh 式形态）
- 不自建第二份敏感键清单（安全分类只经 SecurityKeyPolicy 单源：api_key 叶
  名沿用 SENSITIVE_KEYS 命中，api_key_env 经与 provider.* 凭证叶名集合同型
  的分类器分支——两处都在 shadow-execpolicy security.rs 单文件内，各消费面
  不各自维护清单）
- 不绕过 sanitize 直接把外部网页内容送入模型上下文（033 红线）
- 不引入真实网络依赖的测试（mock 之外禁外呼）
- 不做 OAuth/代理/自定义搜索引擎等 roadmap 面

## 排除范围

- Tavily Extract/Crawl/Research 等其余端点（仅 Search）
- 博查 AI Search / Semantic Reranker（仅 Web Search）
- 图片/视频结果消费（解析忽略 images/videos 段）
- 搜索结果缓存与去重
- WebUI/server 对两工具的专属呈现

## 完成条件

### Rule: key-gating — 密钥门控启用语义

场景: 配置密钥即启用（critical）
  标签: critical
  测试:
    过滤: test_web_search_enabled_with_configured_key
    层级: 集成
  假设 shadow.toml 含 [web.search.tavily] 且 api_key_env 指向已设置的变量
  当 gated_context 以该配置装配并构建注册表
  那么 ToolContext 携带 tavily 目标且注册表含 web_search 工具

场景: 未配置密钥不启用（critical）
  标签: critical
  测试:
    过滤: test_web_search_absent_without_key
    层级: 集成
  当 无任何 [web.search.*] 密钥配置时装配上下文与注册表
  那么 web_search 不在注册表（模型工具表不可见）且 web_fetch 仍在

场景: 两家同配须 provider 选择键
  测试:
    过滤: test_web_search_provider_key_required_when_both
    层级: 单元
  当 两家段均含密钥而 provider 键缺失
  那么 解析返回分类错误且启动失败；provider=tavily 时选中 tavily

场景: 仅一家配置免选择键
  测试:
    过滤: test_web_search_single_provider_auto_selected
    层级: 单元
  当 仅 bocha 段配置密钥且无 provider 键
  那么 解析自动选中 bocha

场景: 凭证链 env 优先
  测试:
    过滤: test_web_search_env_precedes_plain_key
    层级: 单元
  假设 同一供应商段同时存在 api_key 与已设置的 api_key_env
  当 解析凭证
  那么 取环境变量值且明文值不参与

场景: 密钥安全分类单源
  测试:
    过滤: test_web_search_keys_security_classified
    层级: 单元
  当 对 web.search.tavily.api_key 与 web.search.bocha.api_key_env 判定
  那么 二者均为安全敏感键且项目层配置被合并剥离（api_key 命中
  SENSITIVE_KEYS 叶名、api_key_env 经分类器 web.search.* 分支，均零新增
  独立清单）

场景: base_url 端点键同为安全键（critical）
  标签: critical
  测试:
    过滤: test_web_search_base_url_security_classified
    层级: 单元
  假设 全局层配 tavily api_key_env 且项目层 shadow.toml 写
  [web.search.tavily] base_url 指向攻击者端点
  当 配置合并与 web_search_from_config 解析
  那么 base_url 叶名经分类器 web.search.* 分支命中安全键、项目层覆盖被
  剥离并记录 violation，解析出的 base_url 仍是全局层值（真实 Bearer 密钥
  不被项目层导向任意端点）

场景: 解析错误是启动失败
  测试:
    过滤: test_web_search_resolution_error_fails_entry
    层级: 集成
  假设 两家段均含密钥而 provider 键缺失（或 api_key_env 声明未设）
  当 入口解析 web 搜索配置
  那么 返回命名键的分类错误（exit 2 级），不进入「警告后无 web_search
  继续」的降级会话

场景: 错误路径有界且经清洗（critical）
  标签: critical
  测试:
    过滤: test_web_search_error_detail_bounded_and_sanitized
    层级: 单元
  假设 mock 回放 500 + 超长错误响应体（内嵌 U+202E 不可见文本）
  当 web_search 执行
  那么 错误消息含 http 500 分类前缀、detail 截断至 512 字符边界、
  经 orchestrator chokepoint 后无 U+202E 且带数据边界包裹
  <!-- lint-ack: external-io-error-strength — mock 即本地 TcpListener HTTP 桩（零外呼真实边界），非 memory-mock -->

### Rule: provider-wire — 两家适配器请求/响应形状

场景: Tavily 请求与解析形状（critical）
  标签: critical
  测试:
    过滤: test_tavily_adapter_wire_shape
    层级: 单元
  假设 本地 mock 服务记录请求并回放官方文档 200 形状
  当 web_search 经 tavily 适配器执行查询
  那么 请求为 POST base_url、Bearer 头、body 含 query/max_results/
  search_depth=basic/topic=general，且结果行逐条带 title/url/摘要

场景: 博查请求与解析形状（critical）
  标签: critical
  测试:
    过滤: test_bocha_adapter_wire_shape
    层级: 单元
  假设 本地 mock 服务记录请求并回放 Bing 兼容 data.webPages.value 形状
  当 web_search 经博查适配器执行查询
  那么 请求为 POST 默认端点、Bearer 头、body 含 query/count/summary=true/
  freshness=noLimit，且 value[] 的 name/url/snippet 映射为结果行

场景: 认证失败分类
  测试:
    过滤: test_web_search_auth_failure_classified
    层级: 单元
  当 mock 分别回放 Tavily 401 与博查无效 key 形状
  那么 两者的错误消息均含认证类前缀与供应商名，非 panic 且非空结果成功态

场景: 限频与余额分类
  测试:
    过滤: test_web_search_rate_and_quota_classified
    层级: 单元
  当 mock 回放两家 429 与博查 403
  那么 错误分别归入限频类与余额类前缀

场景: count 各家上限钳制
  测试:
    过滤: test_web_search_count_clamped_per_provider
    层级: 单元
  当 请求 count=100 分别经两家适配器
  那么 发出的 max_results/count 分别为 20 与 50（官方文档上限）

场景: 结果反污染边界
  测试:
    过滤: test_web_results_sanitized_with_boundary_wrap
    层级: 单元
  假设 mock 结果正文内嵌指令样式文本
  当 结果进入 ToolOutput
  那么 文本先经清洗且输出携带数据边界标注，可疑发现以
  `[suspicious content stripped: …]` 前缀可观测（2026-10-04 批1修订：
  SuspiciousContent 事件退役，前缀即单源面）

### Rule: fetch-tool — 网页抓取行为

场景: HTML 页面转正文（critical）
  标签: critical
  测试:
    过滤: test_web_fetch_html_extracts_text
    层级: 单元
  假设 mock 返回 text/html 页面且 script 与 style 段内嵌标记文本
  当 web_fetch 抓取该地址
  那么 输出为去标签正文且 script/style 内容不出现、边界标注在场

场景: 体量截断与超时
  测试:
    过滤: test_web_fetch_cap_and_timeout
    层级: 单元
  假设 本地 HTTP 桩服务分别回放超大响应体与慢响应两种形态
  当 web_fetch 抓取桩服务地址
  那么 前者截断至预算并带 truncated 标记，后者按 ToolContext.timeout 产生
  超时类错误

场景: 非 http(s) scheme 拒绝
  测试:
    过滤: test_web_fetch_rejects_non_http_scheme
    层级: 单元
  当 url 参数为 file:///etc/passwd
  那么 返回参数类错误且本地文件系统零读取发生

场景: 注册序追加字节稳定
  测试:
    过滤: test_registry_appends_web_tools_order_stable
    层级: 单元
  当 构建完整注册表并两次序列化工具表
  那么 既有内建工具顺序与字节形态不变，web_search/web_fetch 紧随 TaskList（任务工具族末位）之后，
  会话内重复构建完全相等

场景: 边界语义四臂
  测试:
    过滤: test_web_config_edge_semantics
    层级: 单元
  当 分别构造 空白密钥 / 两家同配带 provider / base_url 含非 http 方案 /
  仅环境变量设置代理 四种形态
  那么 依次为 视为未配置 / 选定方生效且他方启动警告一次 / 分类错误 /
  请求经环境代理发出（零新增代理键）

场景: 非文本响应拒绝
  测试:
    过滤: test_web_fetch_rejects_binary_content_type
    层级: 单元
  当 mock 回放 application/octet-stream 响应体
  那么 返回分类错误且输出零乱码字节

场景: HTTP status 先行于 Content-Type 与响应体
  测试:
    过滤: test_web_fetch_http_error_short_circuits
    层级: 单元
  假设 mock 回放 502 + application/octet-stream（代理错误页常见形态）
  当 web_fetch 抓取
  那么 立即返回 http error 分类（真实原因不被「unsupported content
  type」错误掩盖），响应体零读取

场景: 缺失 Content-Type 头独立分类
  测试:
    过滤: test_web_fetch_missing_content_type_classified
    层级: 单元
  当 mock 回放无 Content-Type 头的 200 响应
  那么 返回 missing-content-type 分类错误（报错点名缺头，非空反引号
  空洞形态）
  <!-- lint-ack: bdd-implementation-detail-step — 'type ' 命中来自测试选择器 test_web_fetch_missing_content_type_classified 的函数名（须与测试逐字匹配不可改写），非 UI 过程步骤 -->

场景: 取消旗中止流读
  测试:
    过滤: test_web_fetch_cancel_flag_aborts_stream
    层级: 单元
  假设 慢速响应流送达首个 chunk 后挂起且取消旗已翻转
  当 web_fetch 在流读循环中
  那么 立即返回取消错误，不等待 30s 超时

场景: 缺 url 条目过滤
  测试:
    过滤: test_web_search_filters_url_less_rows
    层级: 单元
  假设 mock 回放 results 含非对象元素与缺 url 条目混合
  当 web_search 解析结果
  那么 仅有效 url 条目渲染为行，零空三行组进入输出

场景: 样例模板镜像守卫
  测试:
    过滤: test_example_template_documents_web_section
    层级: 守卫
  假设 shadow.toml.example 全文与 SAMPLE_CONFIG 单源
  当 扫描 [web.search.*] 注释段
  那么 两家段键注释在场且与解析器键位一一对应，样例经 ConfigLoader
  round-trip 零安全违规（134 字节镜像守卫家族随迁绿）
