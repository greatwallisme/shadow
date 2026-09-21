# shadow-skills — Agent Skills（017）

## 模块

- `discovery.rs` — `SkillLoader`：发现（cwd→git root 项目层 + 全局层）、同名解析
  （keep-first，项目胜出含门控锁全局双胞胎，评审 SK-1）、条件激活（`paths` 非空时
  受信项目树一次 gitignore 语义走树，评审 SK-3 接线）、未受信跳过提示
  （`untrusted_project_skill_names`）、目录/manifest 级 IO 诊断（086）
- `skill.rs` — `Skill` / `parse_skill`：SKILL.md 解析（frontmatter 切分与列表值
  语法单源在 `shadow-frontmatter`）；`paths` 语义=gitignore 式子集（裸前缀任意深度
  + `**` 递归 glob + 前导 `/` 根相对归一；不支持 `!`、大小写敏感）

## 已知设计语义

- **无增量注入通道**：原 017「`skill_listing` 附件注入 user 轮 + `sentSkillNames`」
  设计被 171 静态快照层整体替代，增量注入类型已删除（2026-09-21 SK-2 定夺）。
  模型面清单由 `shadow-core::prompt::skill_listing_layer` 渲染，行带 when_to_use/
  version/load 路径；本 crate 只产出 resolved 列表，任何消费面不得绕过
  `discover()` 自行拼清单。
- **`allowed-tools` 解析未施加**：无 skill 激活运行时边界，强制收窄立项 spec 217
  （激活边界+编排过滤+wire+1）；施加前是咨询性文本非安全属性。

## 边界

- 清单是稳定前缀的一部分——快照纪律 171：会话中期磁盘变更不回灌，下会话生效
- 不做语义匹配 / 向量检索；激活只由 `paths` 与显式调用决定

## 验证

```bash
cargo test -p shadow-skills          # 含内联 tests
cargo clippy -p shadow-skills --all-targets
agent-spec lifecycle --code crates/shadow-skills specs/shadow-017-skills.spec.md
```
