spec: capability
name: "shadow-frontmatter"
tags: [capability]
satisfies: [REQ-SHADOW-012-FM]
---

## 意图

markdown frontmatter 块切分与共享值语法的唯一实现点。agents / skills / instructions /
memory / commands 等一切承载 markdown 主题文件的 crate 都以 `---` 分界块开头，同一份文件
必须在所有消费方解析出相同结果，因此块切分规则（BOM 剥离、CRLF 容错、定界符尾随空白、
混合行尾按位置取最早闭合、末行无尾换行的闭合）只实现一次在本 crate。

除 `split` 外，本 crate 单源两种**值语法**，供所有消费方同一读法：

- `parse_list` —— 方括号列表值语法（skills `paths`/`allowed-tools`、agents `tools`、
  instructions `paths` 共用）：`[a, b]` 按逗号切、`[a b]` 按空白切、引号段为整体条目、
  双写引号是转义字面量、裸值与方括号包裹等价
- `parse_bool` —— 文本布尔值语法（agents/skills/config 共用）：`true/yes/on/1` 与
  `false/no/off/0`，大小写不敏感，是旧 shadow.toml 字面量集的超集

字段集（哪些键存在、必不必备、值域如何）**不属于**本 crate，留在各消费领域 crate。

两条字节级契约是所有消费方都必须知道的（本 crate 模块文档明示）：

1. CRLF 文件切分后 frontmatter 内容保留行尾 `\r`（`\r` 属于行不属于定界符）——字段解析方
   必须自行 trim 值尾部的 `\r`
2. 只有 LF 与 CRLF 算行尾；孤 `\r`（经典 Mac 换行）不是行尾，CR-only 文件没有 frontmatter 块

## 边界

### Allowed Changes

- 本能力契约的变更面：它自己的 crate 与其既有跨层接触点（见下方细化范围）、以及本契约文件本身

细化范围（说明性，不参与边界匹配）：crates/shadow-frontmatter/**：src/lib.rs 为唯一源文件，含其内联测试模块

能力契约不列路径 glob：guard 把同一份变更集套给目录内全部契约，per-crate 的 glob 会让任一单 crate
提交把其余契约判 not covered；对显式 change set 的机械执法属 task 层契约（agent-spec 项目规则）。

### Forbidden
- 禁在本 crate 之外自写 frontmatter 切分逻辑——`split` 是块切分唯一合法实现
- 禁往本 crate 加任何领域字段知识（字段集/字段语义留在消费 crate），保持零依赖极小面
- 禁统一 `---\n---`（拒）与 `---\n\n---`（空块）两个空块形态的不对称——shadow-220 冻结两侧原样
- 禁让孤 `\r` 成为合法行尾；禁把 `\n` 加进 EOF 闭合臂的全匹配集（会把多行正文整个吞进 frontmatter）
- 禁让引号在词中（非段首）开启引用段——`don't.md` 必须保持一条目
- 禁在本 crate 重引入 `wrap_data_block`/`SourceKind`/`suspicious_content` 等已退役面

## 完成条件

### Rule: split-block-semantics — 块切分语义（shadow-220 冻结）

场景: LF 文件解析基线 等 6 项见证
  标签: critical
  测试:
    过滤: test_split_unix
    过滤: test_split_crlf
    过滤: test_split_close_earliest_across_line_endings
    过滤: test_split_crlf_close_followed_by_content_keeps_body
    过滤: test_split_close_at_eof
    过滤: test_split_close_cr_at_eof_consumed
    层级: 单元
  假设 LF 文件解析基线：一个 LF 行尾、frontmatter 与正文齐全的文档；CRLF 文件解析基线：一个 CRLF 行尾的文档；混合行尾闭合按位置择先：CRLF 闭合之后的正文里另含 LF 形 `---` 行（或反之）；CRLF 闭合后正文不被 EOF 臂吞并：合法闭合行之后仍有正文；末行无尾换行闭合：闭合 `---` 位于文件末行且之后没有换行；EOF 前尾随 CR 消费：闭合行之后仅剩一个孤 `\r` 且无尾换行
  当 LF 文件解析基线：`split` 切分；CRLF 文件解析基线：`split` 切分；混合行尾闭合按位置择先：`find_close` 找闭合行；CRLF 闭合后正文不被 EOF 臂吞并：`split` 切分；末行无尾换行闭合：`split` 切分；EOF 前尾随 CR 消费：`split` 切分
  那么 以下各条同时成立：
    - LF 文件解析基线：frontmatter 为 `name: x`、body 为 `body text`
    - CRLF 文件解析基线：切分成功且 frontmatter 保留尾随 `\r`（`name: x\r`）——`\r` 属于行不属于定界符， 消费方字段解析必须 trim 值尾部 `\r`
    - 混合行尾闭合按位置择先：最早出现的合法闭合行按位置胜出（绝不按 LF 先于 CRLF 的形态优先级），正文完整 保留在 body 不被吞进 frontmatter
    - CRLF 闭合后正文不被 EOF 臂吞并：闭合行之后的正文完整留在 body——`\n` 被刻意排除在 EOF 臂的全匹配集之外， 未来任何把 `\n` 加进该集合的兼容性放宽修改必须让本测试变红而非静默吞文
    - 末行无尾换行闭合：块正常闭合且 body 为空串（EOF 闭合消费掉剩余的全部 CR/空白，不落入 body）
    - EOF 前尾随 CR 消费：该 CR 随闭合行一起被消费，body 为空串

场景: BOM 文件正常解析 等 6 项见证
  测试:
    过滤: test_split_bom_tolerated
    过滤: test_split_delimiter_trailing_whitespace
    过滤: test_split_empty_frontmatter_rejected
    过滤: test_split_empty_frontmatter_blank_line_variant
    过滤: test_split_missing_open
    过滤: test_split_missing_close
    层级: 单元
  假设 BOM 文件正常解析：开头定界符前置 UTF-8 BOM 的 LF 或 CRLF 文件；定界符尾随空白忽略：开/闭定界符行尾带空格或 tab（含 EOF 闭合形）；空 frontmatter 相邻定界符形态拒绝：空块以 `---\n---` 相邻定界符形态书写；空 frontmatter 空行形态得空块：空块以 `---\n\n---` 空行形态书写；缺开头定界符拒绝：文件不以 `---` 行开头；缺闭合定界符拒绝：frontmatter 块无闭合定界符
  当 BOM 文件正常解析：`split` 切分；定界符尾随空白忽略：`split` 切分；空 frontmatter 相邻定界符形态拒绝：`split` 切分；空 frontmatter 空行形态得空块：`split` 切分；缺开头定界符拒绝：`split` 切分；缺闭合定界符拒绝：`split` 切分
  那么 以下各条同时成立：
    - BOM 文件正常解析：BOM 被剥离后正常切分，frontmatter 与 body 均正确
    - 定界符尾随空白忽略：均识别为合法定界符并正确切分，尾随空白被忽略
    - 空 frontmatter 相邻定界符形态拒绝：返回 None——闭合行前必须有换行，该历史行为被 shadow-220 冻结
    - 空 frontmatter 空行形态得空块：返回空 frontmatter 与空 body——与相邻定界符形态的拒绝不对称是历史行为，同样被 shadow-220 冻结，统一化不在范围
    - 缺开头定界符拒绝：返回 None
    - 缺闭合定界符拒绝：返回 None

场景: CR-only 文件拒绝
  测试:
    过滤: test_split_cr_only_rejected
    层级: 单元
  假设 全文件以孤 `\r` 作为唯一换行符（经典 Mac 形态）
  当 `split` 切分
  那么 返回 None——孤 `\r` 不是行尾，该负例钉死以防未来兼容性放宽修改让 CR-only 正文被误切

### Rule: parse-list-semantics — 列表值语法

场景: 逗号优先于空白分隔 等 6 项见证
  测试:
    过滤: test_parse_list_comma_wins_over_whitespace
    过滤: test_parse_list_whitespace_without_comma
    过滤: test_parse_list_whitespace_delimiter_is_any_whitespace
    过滤: test_parse_list_quotes_group_entries
    过滤: test_parse_list_doubled_quote_is_escaped_literal
    过滤: test_parse_list_strips_quotes_and_wrapping
    层级: 单元
  假设 逗号优先于空白分隔：值内含非引号内逗号；无逗号按空白分隔：值内无逗号；空白分隔符是任意空白：分隔符是 tab 或换行而非字面空格；引号段为整体条目：值内引号段含空白或逗号（`["a b"]`、`["a,b", c]`、`[a "b c" d]`），或引号仅活在 引号内（`[it's, "b"]` 的逗号仍是分隔符）；双写引号是转义字面量：值内引用段含双写引号（`['it''s']`、`["a""b"]`、`['it''s, x']`）；剥引号与包裹规范：值是 `["a", 'b']`、裸值 ` docs `、空值 `[]`/`''`、或含空条目 `[a,,b]`
  当 逗号优先于空白分隔：`parse_list` 解析；无逗号按空白分隔：`parse_list` 解析；空白分隔符是任意空白：`parse_list` 解析；引号段为整体条目：`parse_list` 解析；双写引号是转义字面量：`parse_list` 解析；剥引号与包裹规范：`parse_list` 解析
  那么 以下各条同时成立：
    - 逗号优先于空白分隔：只按逗号切分，条目内空格保留（`[a b, c]` 得 `a b` 与 `c` 两条）
    - 无逗号按空白分隔：按空白切分（`[src lib]` 得两条）——skills `paths` 形状，agents `tools` 同源同读
    - 空白分隔符是任意空白：同样切分（`[src\tlib]`、`[a\nb]` 各得两条）——编辑器把空格换成 tab 不能让 skills `paths` 收到一条永不匹配的含 tab glob
    - 引号段为整体条目：引号内空白/逗号不切分、引号段为一条；词中引号是字面字符（`[don't.md]` 保持一条）， 词中撇号不得开段吞掉值余部
    - 双写引号是转义字面量：双写引号产出一个字面引号字符且仍留在段内（shell 风格转义），整个值是一条
    - 剥引号与包裹规范：引号剥掉、首尾空白 trim、空值得空表、空条目丢弃

场景: 至多剥一对配对括号
  测试:
    过滤: test_parse_list_strips_exactly_one_paired_bracket
    层级: 单元
  假设 值是 `[[a]]`、`a]`、`[a` 等畸形括号形态
  当 `parse_list` 解析
  那么 至多剥一对配对 `[]`，其余括号保持字面（`[[a]]` 得 `[a]`）——畸形值必须暴露而非 顺手修好（NF-2 回归守卫）

### Rule: parse-bool-semantics — 布尔值语法

场景: 超集字面量集 等 3 项见证
  测试:
    过滤: test_parse_bool_superset_literal_set
    过滤: test_parse_bool_accepts_without_allocating_shape
    过滤: test_parse_bool_whitespace_and_junk
    层级: 单元
  假设 超集字面量集：值是 `true/yes/on/1` 或 `false/no/off/0` 的任意大小写形态；接受集字节不变：真值集与假值集的代表大小写形态及大小写混合形态；空白容忍与非法值拒绝：值带首尾空白（` on `、`\toff\n`），或值为空串、纯空白、数字 `2`、 不定词、enabled、trueish 等任何不在接受集内的字面词
  当 超集字面量集：`parse_bool` 解析；接受集字节不变：`parse_bool` 解析；空白容忍与非法值拒绝：`parse_bool` 解析
  那么 以下各条同时成立：
    - 超集字面量集：命中对应布尔值——`on`/`off` 曾只在 shadow.toml 合法、在 agent/skill 文件报错， 本单源集合是旧 toml 超集（AG-7）
    - 接受集字节不变：接受集与旧 to_ascii_lowercase 实现逐字节一致（`eq_ignore_ascii_case` 重写的回归守卫）
    - 空白容忍与非法值拒绝：前者 trim 后命中，非法值一律返回 None
