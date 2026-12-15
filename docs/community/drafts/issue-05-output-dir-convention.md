# agent 产出落点约定：bundled skill 约定 output/scripts 与 output/logs

## 动机与场景

shadow 自身的运行时产物组织良好（`.shadow/` 按类型分目录，`.gitignore` 已忽略），但模型在任务中通过 shell 写出的脚本、日志、临时数据没有约定落点，默认散落在项目根：一次会话跑完，根目录多出 `test.py`、`debug.log`、`out.json`，污染工作区且容易误提交。

## 提案

新增一个 bundled skill（仓库已有 `skills/` 体系与 `skill-creator`），如 `skills/output-hygiene`：

- 约定：要落盘的脚本 → `output/scripts/`；日志与运行数据 → `output/logs/`；一次性数据 → `output/tmp/`（会话结束可清理）。
- skill 文本覆盖三平台路径差异（正斜杠、空格、盘符）。
- 项目可在自己的 `AGENTS.md`/指令文件里覆盖该约定（如 monorepo 用 `var/`），skill 只提供默认。

对 harness 零代码改动，随版本分发即生效，符合技能注入不进稳定前缀的纪律。

## 落点判断

- 影响 crate：无（纯 `skills/` 资产）；确认 shadow-skills 的发现路径覆盖 bundled 目录即可（现有机制应已覆盖）。
- 冻结表面 / 缓存前缀：不触碰。
- 三平台：skill 文本内覆盖。

## 验收设想

1. 全新会话让 agent 写一个辅助脚本，产物落在 `output/scripts/` 而非项目根（testkit 临时项目集成测试断言路径）。
2. 项目指令覆盖约定后，agent 遵循项目约定（同一测试改指令后断言新路径）。
