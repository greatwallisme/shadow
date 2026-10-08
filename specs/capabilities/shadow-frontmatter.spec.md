spec: capability
name: "shadow-frontmatter"
tags: [capability]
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
