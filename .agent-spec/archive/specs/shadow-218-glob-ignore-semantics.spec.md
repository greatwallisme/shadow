spec: task
name: "shadow-218-glob-ignore-semantics"
inherits: project
tags: [fix, core, tooling, glob, search, done]
depends: [shadow-157-m4-grep-ripgrep-kernel]
estimate: 0.5d
---

## 意图

处置 bug.md BUG-2：内置 `glob` 工具用 `glob` crate 直接展开模式，不读 ignore 规则、
不剪枝隐藏文件、不可取消，在含 `target/` 的仓库（51.7 万条目、219G）单次调用冷态
89 秒，表现为工具卡死；同 workspace 的 `grep` 走 ignore walker（合约 157）遍历面差
百倍以上，`.shadow` 等运行时目录也会被搜出。本合约把 `glob` 的遍历语义对齐 157：
walker 默认规则即产品语义，`globset` 只承担模式匹配。

> 2026-09-22 评审修订（9504392 清偿轮，原地）：四项落地面——①字面前缀不存在的
> 通配模式由 walker 深度 0 打开错误外溢的硬错改回空成功（存在的根打不开仍硬错，
> 157 语义不动）；②`split_glob_root` 按平台分隔符切分（Windows 原生反斜杠模式
> 解析出真实根而非空根，Unix 反斜杠保持字面字节），子模式与相对路径统一折入 `/`
> 字母表；③strip 基准随遍历根一并 canonicalize（符号链接 cwd 保持相对输出脸）；
> ④命中行一次字典序排序 + 无 `**` 子模式按分量数封顶 walker 深度。边际面变化
> 在案：输出序从目录序定为字典序；符号链接根打印解析后真实名（与 157 同脸）。

## 已定决策

- 内核替换：`glob` crate 退役出工具路径；遍历用 ignore walker（`ignore::WalkBuilder`
  默认语义：尊重 `.gitignore` / `.ignore` / `.git/info/exclude`、跳过 hidden、
  不跟随符号链接），与 `grep` 完全同款
- 匹配内核：`globset` 编译模式；`literal_separator` 显式开启——`*` 与 `?` 不跨
  分隔符，仅 `**` 跨层（`globset` 默认关闭会跨，语义失真禁入生产）
- 模式切分：首个含通配符分量之前的前缀为遍历根；首分量即含通配符时根为 cwd；
  子模式匹配相对根的路径
  <!-- lint-ack: decision-coverage — 切分行为由 通配符首分量根回 cwd 场景（首分量即含通配符臂）与 相对模式输出相对脸 场景（前缀根臂）共同承载，matcher 对跨行中文决策词切分不稳 -->
- 字面直查：pattern 不含通配符时跳过遍历，存在即返回该路径（含目录与被忽略路径），
  不存在返回空输出成功态——显式点名不被 ignore 语义吞
  <!-- lint-ack: decision-coverage — 由 字面点名直查含被忽略路径 与 字面路径不存在空成功 两场景逐字承载存在/缺席两臂，matcher 对跨行中文决策词切分不稳 -->
- 输出面保持：绝对 pattern 输出绝对路径，相对 pattern 输出相对路径，每路径一行，
  空匹配为空输出成功态；目录命中保持（walker 产出的目录条目同样参与匹配）
- 取消检查：遍历循环逐 entry 检查 `cancel` 旗，取消即中止返回
- 沙箱边界前置不变：`checked_path` 仍在 pattern 整体上先行判定（043 边界不动）
- 无 no-ignore 开关：v1 与 157 同口径，遍历语义不暴露任何参数
- 工具描述同步：description 明示尊重 gitignore 与跳过隐藏，模型侧不再预期全树语义
- 输出排序：命中行按 `字典序` 输出——walker 目录序随文件系统漂移，pre-218 逐目录
  排序的确定性面由一次排序保持
- 遍历深度上限：无 `**` 的子模式按分量数封顶 walker `深度`（含 `**` 不封顶）——
  首分量即通配的绝对根模式不再全盘下探
- 2026-09-22 评审增补面：缺失字面根通配空成功 / 平台分隔符切分 / 符号链接 cwd
  相对脸三项由 2026-09-22 评审修订注承载
  <!-- lint-ack: decision-coverage — 平台分隔符切分的 Windows 臂在 Linux 测试面不可达，缺失根臂由 通配模式缺失字面根空成功 场景逐字承载，符号链接 cwd 相对脸由同名场景逐字承载 -->

## 边界

### Allowed Changes
- crates/shadow-core/src/tooling/mod.rs
- crates/shadow-core/src/tooling/**
- specs/shadow-218-glob-ignore-semantics.spec.md

### Forbidden
- 不改 `grep` 的遍历语义与输出格式
- 不引入 no-ignore 参数或第二套遍历实现
- 不动 `glob` 工具 schema 语义（pattern 必填，不新增参数）
- 不以子进程形式调用系统 glob / fd / rg
- 不引入 `glob` crate 之外的通配语法解释器

## 完成条件

<!-- lint-ack: bdd-rule-grouping — 单工具行为族采用平铺结构，无 capability 提升计划，Rule 分组暂不引入 -->

场景: gitignored 目录不进结果
  测试:
    过滤: test_glob_respects_gitignore
    层级: 单元
  假设 树带 .git 且 .gitignore 排除 build 目录
  当 以 `**/needle.txt` 搜索
  那么 build 目录内的命中不出现且 src 目录内的命中出现

场景: hidden 目录不进结果
  测试:
    过滤: test_glob_skips_hidden
    层级: 单元
  假设 树含 .shadow 与 .hidden 两个隐藏目录且各含 needle.txt
  当 以 `**/needle.txt` 搜索
  那么 两个隐藏目录内的命中均不出现

场景: 仓库外 hidden 剪枝仍生效
  测试:
    过滤: test_glob_hidden_pruned_without_git
    层级: 单元
  假设 树不含 .git 目录
  当 以 `**/needle.txt` 搜索
  那么 .hidden 目录内的命中不出现

场景: 星号不跨分隔符
  测试:
    过滤: test_glob_star_not_crossing_separator
    层级: 单元
  假设 树含 src/a.rs 与 src/sub/b.rs
  当 以 `src/*.rs` 搜索且 `literal_separator` 生效
  那么 仅 a.rs 命中且 `src/**/*.rs` 时两者均命中

场景: 字面点名直查含被忽略路径
  测试:
    过滤: test_glob_literal_path_passthrough
    层级: 单元
  假设 build 目录被 .gitignore 排除
  当 以被排除文件的无通配符路径字面点名
  那么 该路径原样返回

场景: 字面路径不存在空成功
  测试:
    过滤: test_glob_literal_missing_empty_ok
    层级: 单元
  当 以不存在的无通配符路径调用
  那么 输出为空且为成功态

场景: 绝对模式输出绝对脸
  测试:
    过滤: test_glob_absolute_pattern_output
    层级: 单元
  当 以绝对 pattern 搜索
  那么 结果行全部为绝对路径

场景: 相对模式输出相对脸
  测试:
    过滤: test_glob_relative_pattern_output
    层级: 单元
  当 以相对 pattern 搜索
  那么 结果行保持相对形态且与 pattern 同根

场景: 通配符首分量根回 cwd
  测试:
    过滤: test_glob_leading_meta_root_cwd
    层级: 单元
  当 pattern 首分量即含通配符
  那么 遍历根为 cwd 且命中正常

场景: 目录命中保持
  测试:
    过滤: test_glob_matches_directory
    层级: 单元
  当 pattern 指向目录名的通配形态
  那么 目录本身出现在结果中

场景: cancel 旗中止遍历
  测试:
    过滤: test_glob_cancel_flag_aborts
    层级: 单元
  假设 遍历开始前 `cancel` 旗已置位
  当 以 `**/needle.txt` 搜索
  那么 遍历立即中止且不产出命中

场景: 非法模式参数错
  测试:
    过滤: test_glob_invalid_pattern_error
    层级: 单元
  当 以未闭合字符类的非法 pattern 调用
  那么 `globset` 解析失败且返回参数错误

场景: pattern 缺失参数错
  测试:
    过滤: test_glob_pattern_missing_error
    层级: 单元
  当 调用缺 pattern 参数
  那么 返回参数错误

场景: 沙箱外 pattern 被拒
  测试:
    过滤: test_glob_outside_workspace_rejected
    层级: 单元
  假设 沙箱开启
  当 pattern 指向工作区之外
  那么 `checked_path` 判定拒绝且不发生遍历

场景: 通配模式缺失字面根空成功
  测试:
    过滤: test_glob_missing_literal_root_wildcard_empty_ok
    层级: 单元
  当 以字面前缀不存在的通配模式调用
  那么 输出为空且为成功态而非硬错

场景: 输出按字典序
  测试:
    过滤: test_glob_output_sorted
    层级: 单元
  当 多个命中以目录序产出
  那么 结果行按 `字典序` 排列

场景: 遍历深度封顶
  测试:
    过滤: test_glob_max_depth_from_sub
    层级: 单元
  当 子模式不含 `**` 时取其分量数且含 `**` 时不封顶
  那么 walker `深度` 上限随之确定

场景: 符号链接 cwd 相对脸
  测试:
    过滤: test_glob_relative_face_through_symlinked_cwd
    层级: 单元
  假设 cwd 经符号链接到达
  当 以相对 pattern 搜索
  那么 结果行保持相对形态
