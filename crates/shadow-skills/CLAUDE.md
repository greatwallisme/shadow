# shadow-skills — Agent Skills（017）

## 模块

- `discovery.rs` — `SkillLoader`：发现（cwd→git root 项目层 + 全局层）、条件激活
  （`paths` 非空时受信项目树一次走树：hidden 点路径不作证据盲区、`.git` 剪枝、
  gitignore 忽略文件不作证据——`require_git(false)` 使非仓库 cwd 子树同样尊重
  `.gitignore`、证据仅文件条目（空目录不作裸 scope 证据）、上限命名常量，
  评审 SK-3 接线 + 1c1f8d7 复审修复 + 2026-09-23 评审修订）、
  同名解析（keep-first，在激活过滤之后——未激活条件影子不锁全局同名；项目胜出
  含门控锁全局双胞胎，评审 SK-1）、未受信双观测（`untrusted_skip_diagnostic`
  项目层跳过提示单源 + scoped skill 未激活逐个点名诊断，086）、目录/manifest 级
  IO 诊断（086）
- `skill.rs` — `Skill` / `parse_skill`：SKILL.md 解析（frontmatter 切分与列表值
  语法单源在 `shadow-frontmatter`）；`paths` 语义=gitignore 式子集（裸前缀任意深度
  + `**` 递归跨分量 + 单 `*` 锁单目录分量 + 前导 `/` 根相对归一 + 平台分隔符归一；
  无效 glob 与 `!` 取反 pattern 均拒绝于解析（`!` 是字面量永不命中，
  2026-10-05 批3c 修订起解析期报 InvalidValue）、大小写敏感；
  激活证据排除技能自身路径子树（自证激活面封死）+受信无证据丢弃携诊断+
  证据树 IO 错误/扫描帽命中可观测）

## 已知设计语义

- **无增量注入通道**：原 017「`skill_listing` 附件注入 user 轮 + `sentSkillNames`」
  设计被 171 静态快照层整体替代，增量注入类型已删除（2026-09-21 SK-2 定夺）。
  模型面清单由 `shadow-core::prompt::skill_listing_layer` 渲染，行带 when_to_use/
  version/load 路径；本 crate 只产出 resolved 列表，任何消费面不得绕过
  `discover()` 自行拼清单。
- **`allowed-tools` 仅解析、声明性**（contract 234 撤回 217 的执行期强制）：本 crate
  负责解析与 resolved 列表携带；**任何工具准入都不得读它**。217 曾把激活期白名单接线到
  `shadow-core/src/toolkit/orchestrator.rs` 单点过滤，已因「执行期收窄而可见面不收窄、
  无解除路径、空白名单=放开全部、单槽覆盖」四条实测缺陷整体撤除，见
  `.agent-spec/archive/specs/shadow-234-retire-skill-allowed-tools-enforcement.spec.md`。子代理工具面
  （`SubagentSpec.allowed_tools`/`disallowed_tools`，018）是独立机制，**仍然强制**。

## 边界

- 清单是稳定前缀的一部分——快照纪律 171：会话中期磁盘变更不回灌，下会话生效
- 不做语义匹配 / 向量检索；激活只由 `paths` 与显式调用决定

## 模板变量面（REQ-SHADOW-042-SKILLS）

SKILL.md 的**正文**与 **allowed-tools 字段**在发现时经 `shadow-protocol::template_render`
单源渲染（REQ-SHADOW-042 分组条款，本 crate 不自写替换逻辑）：

| 变量 | 渲染为 | 本面行为 |
| --- | --- | --- |
| `${SHADOW_SKILL_DIR}` | SKILL.md 所在目录绝对路径 | 渲染（引用捆绑脚本用它，勿再猜 cwd） |
| `${SHADOW_PROJECT_DIR}` | 项目 cwd | 渲染 |
| `${SHADOW_SESSION_ID}` | 会话 id | 发现期无会话，**恒保留原文** |
| `${SHADOW_EFFORT}` | effort 档 | 同上 |

语义：有来源才替换，缺失形式逐字保留（永不置空、不报错）；替换值不再二次扫描。
未定义的 `${...}` 形式（非上表四名）一律不动。

```markdown
<!-- SKILL.md 正文示例 -->
运行 `${SHADOW_SKILL_DIR}/scripts/validate.sh` 校验 `${SHADOW_PROJECT_DIR}/config`。
```

## 验证

```bash
cargo test -p shadow-skills          # 含内联 tests
cargo clippy -p shadow-skills --all-targets
# 改本 crate 任何行为前：先在 specs/generated/shadow-skills.spec.md 补场景，再改代码。
# 七步法见仓库根 AGENTS.md（合同先于代码；第 4 步失败只许修码，不许改场景）。
agent-spec lifecycle --code . specs/generated/shadow-skills.spec.md   # 跨 crate 一律 --code .
```
