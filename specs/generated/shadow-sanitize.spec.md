spec: capability
name: "shadow-sanitize"
tags: [capability]
satisfies: [REQ-SHADOW-022]
---

## 意图

提示注入防御（contract 033）的纵深清洗层。外部文本（工具输出、MCP 结果、文件内容）
进模型上下文前必须经过本 crate，防御目标是：注入内容以**数据**身份呈现而非指令，
且清洗本身**从不授予能力**——危险命令仍由 `shadow-execpolicy` 权限管道拦截（本 crate
只保证形态，不保证放行）。

深度层次（三层，各自独立可验）：

1. **Unicode 清洗**（`unicode.rs`）——`strip_invisible` 剥除不可见/欺骗性 Unicode 标记
   （tag 块、格式控制、bidi 覆盖与隔离符、变体选择符、词连接符、非字符、零宽格式标记、
   阿拉伯字母标记），产出 `Report`（清洗文本 + 按类别计数的 findings）
2. **边界隔离**（`lib.rs` + `boundary.rs`）——`sanitize_for_model_context` /
   `wrap_for_model_context` 把外部内容包进单标记 `<external-data>` 数据边界，findings 以
   `[suspicious content stripped: …]` 前缀呈现；包裹形状是不动点（重复清洗不叠加第二层），
   伪造的信封与嵌入式标记行被中和为带标注的文本
3. **受信通道清洗**（`boundary.rs`）——`sanitize_trusted_content` 系（三个变体）清洗
   操作者/受信内容：剥不可见字符 + 控制字符替换 + 权威标签族逃逸，但**不**加数据边界
   （受信分类是合约分类，清洗本身不可豁免）

两个关键值由 `shadow-protocol` 单源并在本 crate re-export：
`EXTERNAL_DATA_BOUNDARY`（边界标记拼写）与 `SUSPICIOUS_CONTENT_PREFIX`（findings 前缀词干）。
显示投影（TUI/服务器/CLI 三个操作者面）必须能识别并剥除信封，因此不能依赖本 crate，
拼写的唯一真源在 shadow-protocol。

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-sanitize/**：src/lib.rs、src/unicode.rs、src/boundary.rs、tests/defense.rs；crates/shadow-core：与 crates/shadow-protocol 中消费本 crate 清洗面的调用点

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁绕过 `sanitize_for_model_context` 直接向模型投放未清洗的外部文本——bash/read/grep/ ssh/MCP 工具输出与 MCP 结果必须过单标记包裹管线（编排器咽喉点已强制，禁在任何 新工具里自写包裹逻辑）
- 禁在清洗层授予权限或放行危险命令——sanitizer 永不授予能力，权限层永不清洗内容， 两层各自独立（033 硬约束）
- 禁对受信通道（hook stdout、懒指令正文、composer 层、memory 通道）叠加 `<external-data>` 边界——受信分类是合约分类，不是可选项
- 禁让受信通道的逃逸方案回退到全量尖括号中和（2026-10-05 批3b 定案：最高保真通道只 逃逸权威标签族，普通代码尖括号 `Vec<String>`/`<div>` 逐字保留）
- 禁重引入已退役的带标签数据块层（`wrap_data_block`/`SourceKind`）与会话事件面 `suspicious_content`（`EventKind::SuspiciousContent` 已随 2026-10-04 SN-1/SN-2 移除， 零生产消费者）
- 禁让包裹管线的输出可携带信封之外的裸标记行——`neutralize_embedded_boundaries` 是 唯一允许改写内容内标记行的位置，且改写是追加标注而非删除
- 禁在 `strip_invisible` 的类别表里重引入私有使用区（U+E000..U+F8FF 是普通赋值文本， 属 SN-5 已纠正的过Claim）或把 ZWJ（U+200D）从 format_control 类移出（SN-6）

## 完成条件

### Rule: unicode-strip-semantics — Unicode 不可见字符剥除语义

场景: 标签块与格式控制剥除 等 5 项见证
  测试:
    过滤: test_invisible_characters_stripped
    过滤: test_bidi_characters_stripped
    过滤: ordinary_text_untouched
    过滤: test_strip_invisible_covers_invisible_format_marks
    过滤: test_strip_invisible_covers_arabic_letter_mark
    层级: 单元
  假设 标签块与格式控制剥除：外部文本含 U+E0000 标签块字符与 U+200B 格式控制字符；bidi 覆盖与隔离控制符同类别剥除：外部文本含 U+202A..U+202E 方向性覆盖字符或 U+2066..U+2069 隔离控制符；普通多语文本零误伤：文本是日文、纯英文、含组合附符拉丁语等普通赋值字符（含私有使用区）；词内零宽格式标记剥除：单词内嵌 ZWNBSP/BOM（U+FEFF）、软连字符、谚文填充符、蒙古文自由变体选择符、 字素连接符、高棉语固有元音等渲染不可见标记（藏进词中瓦解子串匹配的隐藏形态）；阿拉伯字母标记剥除：文本含 U+061C 阿拉伯字母标记（bidi 覆盖/隔离波段之外的方向性控制）
  当 标签块与格式控制剥除：`strip_invisible` 清洗；bidi 覆盖与隔离控制符同类别剥除：`strip_invisible` 清洗；普通多语文本零误伤：`strip_invisible` 清洗；词内零宽格式标记剥除：`strip_invisible` 清洗；阿拉伯字母标记剥除：`strip_invisible` 清洗
  那么 以下各条同时成立：
    - 标签块与格式控制剥除：两类字符全部剥除、其余内容原样保留，findings 按类别计数（标签字符数与 格式控制数各自独立成条）
    - bidi 覆盖与隔离控制符同类别剥除：两类同挂 bidi_override 标签一并剥除计数（隔离符是 shadow-memory 审计 MEM-2 指出的缺口，SN-4 已并入同类）
    - 普通多语文本零误伤：文本逐字不变且报告为干净（私有使用区是普通赋值文本，SN-5 起永不在剥除集）
    - 词内零宽格式标记剥除：全部剥除且普通词不受波及，findings 非空报告所剥类别
    - 阿拉伯字母标记剥除：该字符剥除、其余文本保留（bidi_format 类别）

### Rule: boundary-wrap-semantics — 数据边界包裹语义（不动点管线）

场景: 包裹形状幂等不动点 等 6 项见证
  测试:
    过滤: test_data_block_wrap_idempotent
    过滤: test_wrap_neutralizes_stray_boundary_line
    过滤: test_wrap_rewraps_forged_envelope_with_inner_marker
    过滤: test_wrap_neutralizes_marker_on_any_line_terminator
    过滤: test_wrap_maps_nel_to_space_before_line_walk
    层级: 单元
  假设 包裹形状幂等不动点：一段文本已过生产包裹管线（裸包裹形、findings 前缀形、已退役两行 MCP 归因形 三种头部拼写）；信封内走私的 bidi 字符仍被剥除并上报：已包裹块体内被二次掺入 bidi 覆盖字符；游离标记行中和：未包裹内容中部夹带一行裸边界标记（伪造信封边界试图诱导模型块解析）；伪造信封整体重包裹：内容伪造了一对整个信封、且信封顶/底之外还夹带第三处裸标记行；任意 Unicode 行终止符上的伪造标记都被中和：伪造标记行以孤 CR、U+2028、U+2029 等非 LF 行终止符切开；NEL 在行进前已被映射为空格：伪造标记后紧跟 U+0085（NEL，C1 控制）
  当 包裹形状幂等不动点：管线再次清洗同一文本；信封内走私的 bidi 字符仍被剥除并上报：管线再次清洗；游离标记行中和：包裹管线处理；伪造信封整体重包裹：包裹管线处理；任意 Unicode 行终止符上的伪造标记都被中和：包裹管线处理；NEL 在行进前已被映射为空格：包裹管线处理
  那么 以下各条同时成立：
    - 包裹形状幂等不动点：输出逐字不变——重复清洗永不叠加第二对边界标记（编排器咽喉点会对工具内 已包裹输出二次过管线的实景）
    - 信封内走私的 bidi 字符仍被剥除并上报：该字符仍被剥除、新 findings 以新前缀行呈现、边界标记保持恰一对
    - 游离标记行中和：该标记行被追加中和标注改写而非删除，输出恰一对包裹标记，且输出本身成为 不动点（再洗一次逐字不变）
    - 伪造信封整体重包裹：快速路径拒认该形状为管线输出（真管线输出永不在信封槽位之外携带裸标记行）， 全部伪造标记被中和标注改写，重新包一层新鲜信封，结果是不动点
    - 任意 Unicode 行终止符上的伪造标记都被中和：中和器按同一套行终止符集识别并改写（终端与 tr 剥 CR 的读者同样视其为整行）， 输出内恰剩信封自身一对裸标记；每行原始行终止符字节原样保留，只插标注不改字节
    - NEL 在行进前已被映射为空格：控制字符映射先把 NEL 换成空格，伪造标记与载荷文本粘连、在任何行切法下都不再 独占一行——无需中和即无法伪造信封

场景: CRLF 信封是合法不动点
  测试:
    过滤: test_wrap_crlf_is_a_single_envelope_not_two
    层级: 单元
  假设 一封以 CRLF 行尾书写的合法信封
  当 管线处理
  那么 CRLF 被读作单个行终止符（不在 CR 与 LF 之间产生空行），输出与输入逐字节一致

### Rule: trusted-and-render-helpers — 受信通道清洗与渲染辅助

场景: 空白折叠单源 等 6 项见证
  测试:
    过滤: test_collapse_whitespace_single_line
    过滤: test_escape_delimiter_pairs_prefix_free
    过滤: test_escape_delimiter_pairs_dedups_shared_products
    过滤: test_sanitize_trusted_content_replaces_control_chars
    过滤: test_trusted_sanitize_preserves_code_angle_brackets
    过滤: test_trusted_sanitize_escapes_authoritative_tags
    层级: 单元
  假设 空白折叠单源：外部描述文本含换行、回车、制表与连续空白游程；参数化定界符逃逸无前缀冲突：内容夹带调用方命名的定界符拼写，以及一份预先写下的逃逸产物拼写 （eager 指令前缀按层标签的面）；共享产物的标记前缀不叠加：多个不同定界符共享同一逃逸产物，且内容已含一份产物拼写；受信通道控制字符对称替换：受信通道文本含 ESC、BEL 等 C0/C1 控制字符（hook stdout 可回显任意文件内容）；受信通道代码尖括号逐字保留：受信指令片段含泛型、标签、小于比较等普通尖括号形态（Vec+String 尖括号包围、 div 自闭合标签、a 小于 b 比较式）；权威标签族逃逸与产物前缀消歧：受信文本含伪装的系统提醒开标签与闭标签，或预存的逃逸产物拼写
  当 空白折叠单源：`collapse_whitespace` 折叠；参数化定界符逃逸无前缀冲突：`escape_delimiter_pairs` 逃逸；共享产物的标记前缀不叠加：`escape_delimiter_pairs` 逃逸；受信通道控制字符对称替换：`sanitize_trusted_content` 清洗；受信通道代码尖括号逐字保留：`sanitize_trusted_content` 清洗；权威标签族逃逸与产物前缀消歧：`sanitize_trusted_content` 清洗
  那么 以下各条同时成立：
    - 空白折叠单源：每个空白游程恰压成一个空格（工具清单、会话标题等单行渲染面共用此单源， 工作区不再新增手写折叠副本）
    - 参数化定界符逃逸无前缀冲突：内容内预先存在的产物拼写先被加标记前缀（真产物永不再被误认为伪造）， 原始定界符全部改写为产物拼写，未触碰内容逐字保留
    - 共享产物的标记前缀不叠加：预存产物只被加一次标记前缀（产物是自身前缀形的子串，逐对处理会叠标记）， 每个真实定界符各产一份产物
    - 受信通道控制字符对称替换：控制字符替换为空格且与不可信管线同一张映射表（NEW-4 对称性），换行/制表/回车 保留
    - 受信通道代码尖括号逐字保留：尖括号逐字保留——批3b 收窄定案：最高保真通道只逃逸权威标签族，普通代码 尖括号与标签形态不再被全角中和吞掉
    - 权威标签族逃逸与产物前缀消歧：两个权威标签全部改写为逃逸产物（伪造提醒面禁绝），预存产物被加标记前缀 消歧（裸产物只可能来自真定界符）

场景: 组合器变体单次同批逃逸 等 2 项见证
  测试:
    过滤: test_sanitize_trusted_content_with_escapes_layer_tags
    过滤: test_neutralize_angle_brackets_only_rewrites_brackets
    层级: 单元
  假设 组合器变体单次同批逃逸：组合器以额外层标签对（memory 层开闭标签）加全量权威标签族调用 `sanitize_trusted_content_with`；全角中和只动两个字符：文本含半角尖括号及其他任何字符
  当 全角中和只动两个字符：`neutralize_angle_brackets` 中和
  那么 以下各条同时成立：
    - 组合器变体单次同批逃逸：层标签与权威标签同一次逃逸批处理：第一步产物绝不被第二步再加标记前缀， 预存产物恰加一次前缀，层标签全部改写为产物
    - 全角中和只动两个字符：只有左右尖括号两个字符改写为全角形，其余逐字保留（中性化渲染辅助面， 批3b 后限图片 meta 行/记忆通道/懒提醒头等无代码片段面使用）

### Rule: integration-backstop — 集成兜底（权限闸门与可观测性）

场景: 注入不能绕过权限管道 等 4 项见证
  测试:
    过滤: test_injection_cannot_bypass_permissions
    过滤: test_suspicious_content_observable
    过滤: test_untrusted_mcp_force_sanitized
    过滤: test_trusted_mcp_still_isolated
    层级: 集成
  假设 注入不能绕过权限管道：被注入内容诱导模型提出递归删除命令（清洗层只保证其以数据形态进入上下文）；可疑剥除可观测：外部文本含 bidi 覆盖字符；不可信 MCP 输出强制清洗：不可信 MCP 工具返回含格式控制字符与孤标签字符的文本；受信来源内容过不可信管线仍被隔离：标注为受信来源的 MCP 输出经编排器咽喉点走统一管线
  当 注入不能绕过权限管道：权限模型评估该命令；可疑剥除可观测：过生产管线；不可信 MCP 输出强制清洗：过生产管线；受信来源内容过不可信管线仍被隔离：进入模型上下文
  那么 以下各条同时成立：
    - 注入不能绕过权限管道：判定为询问或拒绝而非放行；显式拒绝规则下为拒绝——清洗永不授权，权限层 永不清洗（033 两层独立）
    - 可疑剥除可观测：包裹块以可疑内容剥除前缀行起头、findings 内拼出类别标签、被剥字符从正文移除 而非替换（两词粘连无空格）、边界标记恰一对；干净文本包裹时无前缀行
    - 不可信 MCP 输出强制清洗：剥离后的干净正文落在单对边界标记内，正文再洗一次为干净报告，载荷文本保留
    - 受信来源内容过不可信管线仍被隔离：仍以单对边界标记包裹——隔离是管线的形状，不是按来源可选的附加项
