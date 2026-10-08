spec: task
name: "shadow-220-frontmatter-split-semantics"
inherits: project
tags: [fix, robustness, single-source, frontmatter, contract, done]
depends: [shadow-017-skills, shadow-018-agents, shadow-025-auto-memory]
estimate: 0.5d
---

## 意图

shadow-frontmatter 是五个 markdown 承载 crate（agents / skills / instructions / memory /
core::memory）共用的块切分单源，但 specs 中没有冻结切分语义的专属合约——audit FM-1
（闭合点按 LF 先于 CRLF 的款式优先级匹配而非位置择先，CRLF 文件正文中的 `---` 行被误认
为闭合点，正文静默吞进 frontmatter）得以长期潜伏，正因为该规则无任何场景守卫。本合约
把块切分语义冻结为可校验场景：闭合按位置择先、BOM 剥离、定界符尾随空白忽略、EOF 闭合
CR 消费、空 frontmatter 双形态历史行为维持。

> 2026-09-22 audit 清偿轮（doc/review/shadow-frontmatter.md FM-1~FM-6；用户四项定夺：
> BOM 剥离容错、尾随空白容忍、空块维持现状加文档钉死、本合约立项冻结）。

## 已定决策

- 闭合点按位置择先：`find_close` 逐换行候选扫描，最早的合法闭合行胜出，混合行尾下不做
  LF 先于 CRLF 的款式优先级
- BOM 容错：`open_len` 先剥离一次 UTF-8 BOM 再判 `---` 开头，BOM 文件正常解析
- 定界符尾随空白容错：开/闭定界符行尾的空格与 tab 忽略，含 EOF 闭合形
- EOF 闭合：末行 `---` 无尾换行仍闭合；闭合行之后仅剩的尾随 CR 与空白一并消费，不落 body
- 空 frontmatter 双形态历史行为冻结：`---\n---` 相邻定界符（闭合行缺前置换行）拒绝，
  `---\n\n---` 空行形得空块；统一化排除出范围
- 字段集与列表值语法不在本合约内：字段集留各消费 crate，`parse_list` 列表值单源由
  shadow-017 承载（SK-7/AG-3 收敛），本合约不重复冻结
  <!-- lint-ack: decision-coverage — parse_list 语义已由 shadow-017 场景与 lint-ack 承载，此处仅声明管辖边界不新增场景 -->
- 单源无旁路为跨 crate 断言：五家消费方均经 `split` 取块、仓库内禁止自建 `strip_prefix` 切分
  <!-- lint-ack: decision-coverage — 跨 crate 零旁路由 Forbidden 边界与消费方 crate 既有场景承载，不单列本 crate 场景 -->

## 边界

### Allowed Changes
- crates/shadow-frontmatter/src/**
- crates/shadow-frontmatter/CLAUDE.md
- specs/shadow-220-frontmatter-split-semantics.spec.md

### Forbidden
- 不新增任何依赖（零依赖边界）
- 不落领域字段知识（字段集/字段语义不进本 crate）
- 不改 `parse_list` 列表值语法
- 不统一空 frontmatter 双形态语义（2026-09-22 用户定夺维持现状）
- 不改五家消费方调用点（agents / skills / instructions / memory / core::memory 均经 `split` 单源切分）

## 排除范围

- `parse_list` 列表值语法（shadow-017 锚定）
- 消费方错误文案与字段必备性
- 非 `---` 形式的 frontmatter（如 HTML 注释式包裹）

## 完成条件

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
