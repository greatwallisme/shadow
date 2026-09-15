# 压缩增强实施方案（四合约：198-201）

- 日期：2026-09-15
- 取证依据：`doc/reference/cc-enhanced-compaction-survey.md`（CC 2.1.212 真码，全断言 file:line）
- 状态：方案+合约已立，待批准后实现；本文与合约冲突时以合约为准

## 一、范围定夺记录（用户四答）

| 问题 | 定夺 |
| --- | --- |
| 塌缩（引擎两树均不可见，移植=自研） | **四项一起立约** |
| partial compact 入口（CC 的消息级 UI 已丢失） | **选消息交互形态** |
| 恢复臂第一期范围 | **PTL + 媒体超限 + 熔断联动**（最大范围） |
| 清理主/子门控 | **全量缓存面审计**后再定 |

排除项（用户明示）：预计算压缩（precomputed compact）、三阈值警告（warning/error/blocking）。

## 二、总体架构：恢复链在回合循环中的位置

```
回合开始
  └─ compact_for_turn（027 现状，auto 驱动，阈值单态）         [不动]
  └─ （新,200）回合边界塌缩 staging：资格 span 同步生成摘要入 collapse store
主请求发送
  └─ （新,200）请求视图=read-time projection：staged span 以摘要替换，存储/时间线不改写
  └─ 错误臂（现状 turn.rs:858 直返 LoopError::Provider → 改造,198/200）：
       真实 PTL/媒体超限（类型化）
         ① （新,200）drain：staged span 提交式替换为摘要（本地零模型调用），重发
         ② （新,198）仍溢出 → 整会话压缩（manual 同权+179 restore）→ 重发恰好一次
         ③ （新,198）媒体超限 → 先剥离图片重试，再升级整会话压缩
         ④ 全部失败 → TurnCompleted{failure:"context_overflow"}，跳过 Stop hooks，
            失败计入 027 熔断（auto_compact_failures，成功清零）
用户主动
  └─ /compact（无参=全量，027 语义不动）
  └─ （新,199）/compact select → 枢轴选择器（seq 读回，193 picker 先例）→ 方向 → 半边压缩
```

wire 影响：**仅 199 一次 bump v15→v16**（`Compaction` 事件增 `mode`/`pivot_seq`，
serde 缺省零迁移）；198 的 `context_overflow` 为 `TurnCompleted.failure` 自由字符串
词汇、200 的 drain 产物为既有 user-role 标记消息形态，均零 wire 变更。

## 三、四合约要点

### 198 主循环 PTL/媒体恢复臂与熔断联动（crates: core+provider）
- 现状缺口：主请求溢出直接终结回合，用户可见错误；PTL 类型化只在摘要生成器消费
- 新类型化变体 `ProviderError::RequestTooLarge`（reduce.rs 单源三家归约）；
  **兄弟路径纪律**（C1 教训）：新变体必须枚举进 `is_permanent_client_error` 等全部
  既有谓词——守卫测试钉
- 恢复动作预算：每类至多 1 次（`reactive_recovery_attempted` 一次性旗标），媒体臂
  先剥图片（181 链路）、升级整会话压缩共享预算；**剥离为请求视图投影**（存储与
  历史不改写，后续回合按需重施）
- 熔断联动：恢复失败递增 `auto_compact_failures`（compaction.rs:240 既有常数与
  notice 机制），成功清零；**熔断开启后恢复臂直接以 `context_overflow` 收束**
  （否则熔断形同虚设），manual /compact 不受限沿用 027
- 递归面封死：恢复臂仅安装于主请求错误臂，摘要生成请求不安装
- 风险：恢复压缩自身 PTL（已有 drop_ptl_gap 兜底）；与 auto 同回合双压缩（点不相交，
  允许）

### 199 partial compact（crates: core+rollout+protocol+tui+cli+prompt）
- 入口：`/compact select`（**精确词**；`/compact selectable` 等保持全量自定义指令
  语义，027/066 稳定面不动）；选择器复用 193 `RewindPickerRow`/`selected_seq` 形态，
  行=(seq, 角色, 首行 60 列)，时间正序；Enter 选枢轴 → 方向浮层（`1`=from/`2`=up_to，
  附缓存后果提示）
- 列表域=**全部存活消息**（含既有摘要标记，与 CC `allMessages` 域对齐；跨旧摘要的
  再压缩由 from 保留/up_to 剥离规则原生处理）——初稿「边界后」限制已废弃：会使
  from 完成后的保留前缀永远不可再 partial
- 引擎逐条对照 CC（compact.ts:772-996）：from 保前缀缓存（kept 请求前缀逐字节不变，
  守卫场景）且保留段旧摘要不剥；up_to 剥保留段旧边界（反向扫描陷阱，全量域下承重）；
  每向专属 prompt 资产（include_str! 单源）；摘要走 LlmSummaryGenerator 同构路径；
  PTL 自愈复用 drop_ptl_gap、179 restore_messages 应用（manual 同权，C5 教训）、
  计数器口径=manual 同款
- **边界消费者盘点**（mode 使 Compaction 不再恒为前缀边界）：resume 重建/TUI 呈现/
  066 fork 投影/194 facts sidecar/audit 投影五面逐一 mode 感知；重建按**事件序逐条
  应用**（每 Compaction 事件按其 mode 变换当前数组）；守卫场景钉枚举完备
- wire v16：`Compaction{mode?, pivot_seq?}`，重建语义三向（full 现状/from 前缀保留/
  up_to 摘要在前），重建后首消息 role=user
- 完成呈现：**不折叠 timeline**（from 折叠会藏掉保留前缀），仅在枢轴位置插入摘要
  notice 块——区别于全量 /compact 的折叠
- 失败原子性：压缩失败不写任何事件（无半完成状态）

### 200 上下文塌缩（自研；crates: core+config+prompt）
- 设计基座：CC 接口语义（read-time projection/drain/健康统计）+ 独立模型 env 键；
  引擎本体不可见，本合约按语义自研，设计已在方案定稿（本文第二节）
- span=连续完整工具回合组、不越最近 keep region；staging 资格=回合边界估算过阈且
  span 老化（其后 ≥2 回合）；摘要=回合边界同步小请求（5k 帽），模型=config
  `compaction.collapse_model`（缺省主模型，禁硬编码——model() 单源注入）；
  **两新 config 键经 008 白名单注册**（042 教训）
- drain=一次性提交式替换（转移旗标防二次），本地零模型调用；不足则 fallthrough 到
  198；破前缀→020 cache_break 既有机器
- v1 明示边界：store 内存态不落盘（重启回退 auto-compact 兜底）；subagent 不启用；
  TUI 零改动（塌缩仅模型可见面）；与 193 rewind/194 facts 交互沿各自现状
- 局部熔断：span 摘要连败 ≥3 停 staging（独立于 027 全局熔断）

### 201 清理主/子门控与缓存面审计（crates: core+doc）
- 审计前提：CC 问题是模块级单例被 subagent 压缩腐蚀；shadow 实例化架构
  （subagent/mod.rs:946-950 独立 loop+truncating compactor）表面免疫——审计证实或证伪
- 审计清单=代码常量 `AUDITED_SHARED_SURFACES` 单源（memory 160/instructions 172/
  skills 171/agents 159/diagnostics 020/filehistory 193/flags 024/config 008/MCP
  161,186/prompt 组装 158），逐面三态结论（immune/shared-safe/shared-risk）+ file:line 证据
- 交付：`doc/reference/post-compact-isolation-audit.md` + 守卫测试组
  （子代理压缩独立性钉现状、清单完备性、主线程重置面枚举）；shared-risk 面当轮修复
  （沿 187/188 实例化原则，禁全局 mutex 化）

## 四、实施顺序与验收

顺序=编号序：198（core/provider，恢复链骨架）→ 199（wire v16+UI）→ 200（塌缩，
依赖 198 的触发点与转移旗标纪律）→ 201（审计贯穿收尾）。

验收门槛（每合约）：`cargo test --workspace` 全绿零警告、clippy 零警告、fmt 过、
`agent-spec lifecycle --code .`（跨 crate 口径）零 skip、全库 lint 0 WARN/ERROR；
199/200 增 tmux 实机项（picker 选枢轴执行两方向；drain 触发路径）。

## 五、开放问题（不阻塞立约）

- `RequestTooLarge` 三家归约锚串需实现期对照各厂商官方错误文档取证
  （feedback-verify-vendor-api-claims 纪律：禁止凭印象写锚串）
- 199 方向浮层键位（数字键 1/2）为默认决策，实现时按 key_router 现状确认唯一性
- 200 老化阈值 N=2 与 5k 帽为初值，实机可调（config 常量，非硬编码字面量散布）

## 六、复查记录（2026-09-15 自审修订）

对抗性复查发现并修复 7 处缺陷（已回写合约）：①199 列表域「边界后」限制废弃
（会使 from 保留前缀不可再 partial，改全量域）②边界消费者盘点缺失（mode 使
Compaction 不再恒为前缀边界，五面 mode 感知+守卫场景）③partial 完成呈现由
「折叠」改「不折叠+插入 notice」（from 折叠藏掉保留前缀）④198 熔断开启后恢复臂
行为补定（跳过恢复直接收束+场景）⑤媒体剥离持久性补定（请求视图投影）⑥008
白名单注册纪律与 `/compact selectable` 词边界表述修正、200 递归面封死⑦201 引入
`MAIN_COMPACT_RESET_SURFACES` 第二常量消除「枚举集」指代含糊。
