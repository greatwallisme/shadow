spec: capability
name: "shadow-frontmatter"
tags: [capability]
satisfies: [REQ-SHADOW-012-FM]
---

## 意图

markdown frontmatter 切分单源的长寿命行为真相库（M2 建约；规则自 017 promote 累积）。

## 完成条件

<!-- 来源: shadow-017-skills -->
### Rule: frontmatter — 解析严格性

场景: 无效 frontmatter 被拒绝
  测试:
    过滤: test_invalid_frontmatter_rejected
    层级: 单元
  假设 SKILL.md 缺 `description` 或 frontmatter 非法
  当 解析
  那么 返回解析错误且 skill 不激活

场景: 无效 glob 拒绝于解析（2026-09-21 复审）
  测试:
    过滤: test_invalid_glob_pattern_rejected_at_parse
    层级: 单元
  假设 SKILL.md 的 `paths` 含 glob 编译器拒绝的 pattern
  当 解析
  那么 返回 InvalidValue 错误点名 pattern，不静默失活

场景: when-to-use 中横线别名识别（2026-09-22 修订）
  测试:
    过滤: test_when_to_use_kebab_alias
    层级: 单元
  假设 SKILL.md 以 `when-to-use` 拼写声明触发提示
  当 解析
  那么 该值进 `when_to_use` 字段，与下划线拼写等效

场景: when_to_use 双拼写并存首现胜出（2026-09-22 修订）
  测试:
    过滤: test_when_to_use_first_occurrence_wins
    层级: 单元
  假设 同一 SKILL.md 中 `when-to-use` 与 `when_to_use` 并存
  当 解析
  那么 按文档序首现胜出，两种先后方向皆然

场景: 单 `*` 锁单目录分量（2026-09-21 复审）
  测试:
    过滤: test_single_star_stays_within_one_component
    层级: 单元
  假设 skill 声明 `paths: [src/*.rs]`
  当 检查跨目录分量的候选匹配
  那么 不匹配且 `src/main.rs` 匹配（`**` 递归跨分量由
  test_recursive_glob_still_crosses_components 另行覆盖）

<!-- 来源: shadow-220-frontmatter-split-semantics -->
### Rule: shadow-220-frontmatter-split-semantics — 无归组场景收编（M3 全量搬定夺）


<!-- lint-ack: bdd-rule-grouping — 11 场景按容错面/基线/拒绝三族平铺直读，无 capability 提升计划 -->

场景: 混合行尾闭合按位置择先（critical）
  测试:
    过滤: test_split_close_earliest_across_line_endings
    层级: 单元
  当 `find_close` 面对闭合定界符之后正文另含 LF 形 `---` 行的混合行尾文件
  那么 最早出现的合法闭合行胜出，正文完整保留在 body 不被吞

场景: EOF 前尾随 CR 消费
  测试:
    过滤: test_split_close_cr_at_eof_consumed
    层级: 单元
  当 闭合行之后仅有孤 CR 且无尾换行
  那么 块正常闭合且 body 为空串

场景: BOM 文件正常解析
  测试:
    过滤: test_split_bom_tolerated
    层级: 单元
  当 `open_len` 遇到开头定界符前置 UTF-8 BOM 的 LF 与 CRLF 文件
  那么 剥离 BOM 后正常切分，frontmatter 与 body 均正确

场景: 定界符尾随空白忽略
  测试:
    过滤: test_split_delimiter_trailing_whitespace
    层级: 单元
  当 开/闭定界符行尾带空格或 tab（含 EOF 闭合形）
  那么 均识别为合法定界符并正确切分

场景: CRLF 文件解析基线
  测试:
    过滤: test_split_crlf
    层级: 单元
  当 CRLF 行尾文件的 frontmatter 块闭合
  那么 切分成功且 frontmatter 保留尾随 `CR`（消费方 trim 契约）

场景: LF 文件解析基线
  测试:
    过滤: test_split_unix
    层级: 单元
  当 LF 行尾文件的 frontmatter 块闭合
  那么 切分成功且 frontmatter 与 body 均正确

场景: 末行无尾换行闭合
  测试:
    过滤: test_split_close_at_eof
    层级: 单元
  当 闭合定界符位于文件末行且无尾换行
  那么 块正常闭合且 body 为空串

场景: 空 frontmatter 空行形态得空块
  测试:
    过滤: test_split_empty_frontmatter_blank_line_variant
    层级: 单元
  当 空块以 `---\n\n---` 空行形态书写
  那么 返回空 frontmatter 与空 body

场景: 空 frontmatter 相邻定界符形态拒绝
  测试:
    过滤: test_split_empty_frontmatter_rejected
    层级: 单元
  当 空块以 `---\n---` 相邻定界符形态书写
  那么 返回 None 维持历史行为

场景: 缺开头定界符拒绝
  测试:
    过滤: test_split_missing_open
    层级: 单元
  当 文件不以 `---` 行开头
  那么 返回 None

场景: 缺闭合定界符拒绝
  测试:
    过滤: test_split_missing_close
    层级: 单元
  当 frontmatter 块无闭合定界符
  那么 返回 None
