# 工具与任务列表

## 1. 全部内建工具

工具表按**固定插入序**注册，这个顺序就是序列化后的字节顺序（缓存前缀稳定的一部分）。
模型侧可见的完整表 = 内建 → 扩展 → MCP，内建部分的真实插入序是：

| # | 工具 | 作用 |
| --- | --- | --- |
| 1 | `read` | 读文件。带图片扩展名时走图像管线（解码 / 缩放 / 重编码） |
| 2 | `ls` | 列目录条目 |
| 3 | `grep` | 递归正则搜索（尊重 gitignore） |
| 4 | `glob` | 展开 glob 到匹配路径 |
| 5 | `edit` | 精确字符串替换，落盘前先写检查点 |
| 6 | `write` | 整文件写入，落盘前先写检查点 |
| 7 | `apply_patch` | 行导向补丁 |
| 8 | `bash` | 执行 shell 命令（受权限门与危险命令启发式约束） |
| 9 | `ssh` | 远端执行（**仅配置了 `[ssh]` host + user 时出现**） |
| 10 | `task` | 派发子代理 |
| 11–14 | `TaskCreate` / `TaskUpdate` / `TaskGet` / `TaskList` | 任务列表家族（仅主代理可见） |
| 15 | `AskUserQuestion` | 向操作者提结构化问题 |
| 16 | `report_findings` | code-review 工作流的终端上报面 |
| 17 | `TaskStop` | 停止单个委派 |
| 18 | `stat` | 只读的元数据面（类型 / 大小 / mtime / 权限 / 符号链接目标） |
| 19 | `web_search` | **仅配置了 `[web.search]` 时出现** |
| 20 | `web_fetch` | 抓取网页正文（**无需密钥，始终可用**） |

前 14 位是"固定前缀"，其后是**只追加**的历史扩展位（`AskUserQuestion` → `report_findings`
→ `TaskStop` → `stat` → web 两件）。这条 append-only 纪律保证既有序与字节形态不变。

条件工具不配置就**不在工具表里**——模型看不到，也就不会尝试。工具表一旦确定，本会话内
不再变化（`/reload` 也不重注册工具）。

> **Minimal 启动档**把工具清单收窄到六件核心：`bash` / `read` / `edit` / `write` /
> `glob` / `grep`。此时 `task`、`ls`、`apply_patch`、`ssh`、`stat`、任务家族、`report_findings`、
> `TaskStop`、`AskUserQuestion`、web 两件全部不在表里。

## 2. 任务列表

`TaskCreate` / `TaskUpdate` / `TaskGet` / `TaskList` 是会话级任务列表的四个面。用途：
把多步工作显式化，让你能一眼看到"还剩什么"。

- 任务存活在**会话里**，不是文件。新会话从空列表开始。
- `TaskCreate` 产出的初始状态是"未开始"。
- `TaskList` 给摘要视图，`TaskGet` 给单项全文（含完整描述与状态）。

### 2.1 面板

TUI 里 `Ctrl+T` 打开任务面板（`Esc` 关闭），实时反映列表状态。

### 2.2 提醒

任务列表长期没动时，harness 会在**每次 provider 请求头**判定并注入一条提醒——判据是
"连续 10 个回合"（`TODO_REMINDER_AFTER_ROUNDS = 10`）且这期间没有 task 工具被碰过。

为什么在请求头判定而不是回合头：407 个回合不间断工作时，回合头判一次等于几乎永不触发。
这是 2026-11-08 修的一个真实缺陷（272 个会话 0 条提醒）。

- 触发一次后，同一个窗口重置——所以两条提醒之间至少相隔 10 个回合。
- 关掉：`[todo] reminder_enabled = false`（或 `/minimal` 下任务家族本就不在表里，提醒
  也无从触发）。
- 用的是**尾部注入通道**，不碰缓存前缀。

### 2.3 提醒的边界

- 判定先算计数，再决定要不要读存储——窗口没到、或 task 刚被碰过，**连磁盘都不碰**。
- 注入文本走与 `TaskList` 同一个行格式化单源，所以提醒里的形状与工具输出不可能漂移。

## 5. 图像输入

`read` 一个图片文件时走图像管线——同一条管线是工具层全部图像决策的单源（扩展名分诊、
magic-byte 格式探测、像素/字节帽、等比缩放、JPEG 质量阶梯）。

- **支持的五种扩展名**：`png` / `jpg` / `jpeg` / `gif` / `webp`。
- **像素帽**：每边 2000 px，超出等比缩放。
- **字节帽三级防御**：
  1. 源文件 > 64 MiB：从元数据直接拒绝，不读进内存。
  2. base64 前的原始字节 > 3.75 MB：按 JPEG 质量阶梯（80 → 60 → 40 → 20）重编码。
  3. 仍超帽：报错，不硬塞。
- **模型能力是门**：贴不贴图只看 `ProviderCapability::input_modalities`，**不看厂商名**。
  DeepSeek 当前线上模型只收文本，所以 `read` 图片在 DeepSeek 上会明确报错；OpenAI 兼容面
  与 Anthropic 面按能力声明决定。第三方兼容端点若拒收会以它自己的 400 透出。
- 图片作为 content parts 进对话，同时带一行文本元信息（路径 / 尺寸 / 格式）。

Web UI 侧支持 `user_input_image` 上行帧；TUI 侧目前只经 `read` 与 `@` 提及进图。

## 6. 网页工具

| 工具 | 何时可用 | 备注 |
| --- | --- | --- |
| `web_search` | **仅**配置了 `[web.search]` 的密钥 | 未配置时不在工具表里，模型看不到 |
| `web_fetch` | **始终**可用 | 无需密钥 |

搜索后端两种：

```toml
[web.search]
provider = "tavily"      # tavily（海外）| bocha（国内）；两家都配密钥时必填

[web.search.tavily]
api_key_env = "TAVILY_API_KEY"

[web.search.bocha]
api_key_env = "BOCHA_API_KEY"
```

两家都配了密钥时必须显式写 `provider`——不写会在配置期报错，而不是猜一个。
整棵 `web.search.*` 的安全键（`api_key` / `api_key_env` / `base_url`）只能写全局层或个人层。

`web_fetch` 抓回来的正文是**外部数据**，过清洗并包成 `<external-data>` 块，见
[security.md](security.md)。

## 7. 几个容易踩的点

| 现象 | 原因 |
| --- | --- |
| 模型说"没有 ssh 工具" | 没配 `[ssh]` host + user，工具不在表里 |
| `web_search` 不存在 | 没配 `[web.search]` 的密钥；`web_fetch` 不受影响 |
| `read` 一张 png 报错 | 当前模型能力声明里没有 image（如 DeepSeek 线上模型） |
| 改了工具相关配置但没生效 | 工具永不重注册；开新会话 |
| Minimal 档下 `task` 报错 | Minimal 只留六件核心，子代理面不在其中 |
| 任务面板是空的 | 任务存活在会话里；新会话从空开始 |

## 8. 工具结果的三个面

一个工具结果在三个面之间有投影：

1. **模型面**：进 provider 请求的内容（受预算帽约束，超帽截断并带标记）。
2. **屏幕面**：TUI 渲染的正文（剥离内部信封标记）。
3. **持久化面**：会话 JSONL 里的事件（可被 `shadow audit` 投影出来）。

三者不共用一份文本——别指望屏幕上的字与模型看到的字逐字相同。

## 9. 扩展工具与 MCP 的插入位置

注册序是 **内建 → 扩展 → MCP**，且字节稳定。所以：

- 加一个 Lua 工具或接一台 MCP 服务器会改变工具表 → 改变前缀 → 只在**新会话**生效。
- 扩展工具与内建同名时**拒绝注册并警告**（内建优先）。
- MCP 工具的目录可以预持久化（`shadow mcp add`），这样下次启动从第一个请求起就带着
  完整工具表，不会"第一个请求没有工具、第二个才有"——那会白白破一次缓存。
