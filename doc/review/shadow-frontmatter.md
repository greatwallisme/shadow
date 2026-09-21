# 审核报告：shadow-frontmatter

| 字段 | 内容 |
| --- | --- |
| 审核日期 | 2026-09-20 |
| 审核方式 | 静态审查（未跑编译/测试，缺陷用算法逐字节复刻后在 `/tmp` 复现验证） |
| crate 规模 | 97 LOC，1 文件（`src/lib.rs`），零依赖 |
| 依赖位置 | 依赖图最底层（无内部依赖），被 agents / skills / instructions / memory / core 消费 |
| 专属合约 | **无**（`specs/` 中无任何文件提及 `shadow-frontmatter`） |
| 审核范围 | 全部源码、crate 内 `CLAUDE.md`、5 处消费点（agents:124、skills:149、instructions:525、memory:106、core/memory:175） |

## 结论

**接口设计合格，但「CRLF 容错 = 与 Unix 解析一致」这一核心承诺不成立**，且已有真实触发场景（Windows checkout 的 markdown 正文含 `---` 分隔线时正文被吞）。缺陷集中在 `find_close` 的模式匹配顺序，修法很小（改为按位置取最先出现者）。另有 3 项健壮性缺口（BOM、EOF 前 CR 残留、定界符尾随空白）与 1 项合约缺口（单源 crate 无 spec 冻结）。

| 编号 | 严重度 | 一句话 | 位置 |
| --- | --- | --- | --- |
| FM-1 | **P1** | CRLF 闭合定界符与后文 `---` 混排时取错闭合点，frontmatter 吞掉正文 | `src/lib.rs:26-38` |
| FM-2 | P3 | 闭合定界符前的 EOF 尾随 CR 未被消费，残留在 body | `src/lib.rs:32-36` |
| FM-3 | P3 | 无 BOM 容错：带 UTF-8 BOM 的文件静默判为「无 frontmatter」 | `src/lib.rs:12-21` |
| FM-4 | P3 | 定界符尾随空白（`--- `）不识别，且该限制未写入文档 | `src/lib.rs:12-38` |
| FM-5 | P2 | 单源切分规则无专属合约冻结，CRLF 语义缺陷无守卫 | `specs/` |
| FM-6 | P3 | 空 frontmatter 两种等价写法处理不一致 | `src/lib.rs:32-36` |

## 详细发现

### FM-1（P1）`find_close` 按「模式」而非「位置」择闭合点，CRLF 文件正文被吞

```rust
fn find_close(rest: &str) -> Option<(usize, usize)> {
    if let Some(pos) = rest.find("\n---\n") {        // ← 先找 LF 形式
        return Some((pos, "\n---\n".len()));
    }
    if let Some(pos) = rest.find("\n---\r\n") {      // ← 再找 CRLF 形式
        return Some((pos, "\n---\r\n".len()));
    }
    ...
}
```

两个分支是「先 LF 后 CRLF」的优先级匹配，不是「取位置最靠前者」。当闭合定界符是 CRLF 形式、而**其后正文中另有一处行首 `---`（LF 形式）**时，第二个分支被跳过，返回的是正文里那个 `---`。

复现（把 `open_len`/`find_close`/`split` 逐字节复制到 `/tmp` 后编译运行，非模拟）：

| 输入 | 实际输出 | 期望输出 |
| --- | --- | --- |
| `"---\r\nname: x\r\n---\r\nbody\n---\nmore"` | front=`"name: x\r\n---\r\nbody"`，body=`"more"` | front=`"name: x"`，body=`"body\n---\nmore"` |
| `"---\nfoo\n---\r\nbar\n---\nbaz"` | front=`"foo\n---\r\nbar"`，body=`"baz"` | front=`"foo"`，body=`"bar\n---\nbaz"` |
| `"---\nfoo\n---\nbar\n---\r\nbaz"` | front=`"foo"`，body=`"bar\n---\r\nbaz"` | 同左（LF 在前时侥幸正确） |

第一个用例是**真实场景**：一个 CRLF 行尾的 `SKILL.md` / agent 定义 / 记忆主题文件，正文里含 markdown 水平分隔线 `---`（或代码块内的 `---`）。此时 frontmatter 被贪婪延伸到正文中的 `---`，`body` 从那里开始——正文内容静默丢失。同一文件按 LF 行尾保存则解析正确，直接违反 `CLAUDE.md` 的「CRLF 容错（Windows checkout 解析一致）」与 `src/lib.rs:6-8` 的「parses identically everywhere」。

消费面影响：skills / agents / instructions / memory 四家全部受影响，且失败是静默的（不报错，只是正文被截断）。

**建议修法**：合并为一次扫描，取最靠前的匹配。

```rust
fn find_close(rest: &str) -> Option<(usize, usize)> {
    let lf = rest.find("\n---\n").map(|p| (p, 5));
    let crlf = rest.find("\n---\r\n").map(|p| (p, 6));
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(if a.0 <= b.0 { a } else { b }),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => { /* EOF 分支不变 */ }
    }
}
```

并补一条混合行尾回归测试（上表第 1、2 行）。

### FM-2（P3）EOF 前尾随 CR 残留在 body

`find_close` 的 EOF 分支在 `trim_end_matches('\r')` 后的副本上计算 `sep_len`，但切片用的是原串：

```rust
let trimmed = rest.trim_end_matches('\r');
if trimmed.ends_with("\n---") {
    let start = trimmed.len() - "\n---".len();
    return Some((start, trimmed.len() - start));   // sep_len 不含 CR
}
```

`split("---\nname: x\n---\r")` 实测 → body = `"\r"`，而 `split("---\nname: x\n---")` → body = `""`。文档注释写的是「an optional CR may precede the EOF」，即 CR 应被消费掉。影响很小（body 多一个 CR，会被消费方 `trim` 掉），但与文档承诺不符。

### FM-3（P3）无 BOM 容错

`open_len` 用 `content.strip_prefix("---")` 判定开头。UTF-8 BOM（`\u{FEFF}`，Windows 记事本默认写入）会让判定直接失败 → `split` 返回 `None` → 消费方报 `MissingFrontmatter`/`MissingField("frontmatter")`，用户的 frontmatter 看起来「凭空消失」，且错误信息指向「缺失」而非「BOM」。

实测：`split("\u{feff}---\nname: x\n---\nbody")` → `None`。

考虑到 crate 定位是「切分规则单源」，BOM 属于同一类跨平台解析差异（与 CRLF 同级），建议在 `open_len` 里剥一次 `\u{FEFF}`，或至少在文档里明确「不接受 BOM」。

### FM-4（P3）定界符尾随空白不识别，限制未文档化

实测 `split("--- \nname: x\n---\nbody")` 与 `split("---\nname: x\n--- \nbody")` 均为 `None`。YAML 生态里 `--- ` 带尾空格并不罕见（编辑器保存、手工粘贴）。当前行为可以接受，但 crate 文档只列了「CRLF 容错」和「末行无尾换行」两条规则，尾随空白这条隐性限制没写，读者会误以为容错面更宽。

### FM-5（P2）单源 crate 缺专属合约

`specs/` 下没有任何文件提到 `shadow-frontmatter`；切分语义只以散文形式散落在 017（skills）/018（agents）/025（memory）的 frontmatter 字段描述里。这直接解释了 FM-1 为何能长期存在：**没有合约冻结这条规则，也就没有生命周期校验或测试守卫去覆盖混合行尾**。按仓库「先文档后代码 / 单源纪律」的约定，这类承载跨 crate 不变量的底层 crate 应当有一份 spec（至少含「CRLF 与 LF 解析结果必须一致」的场景），并在修 FM-1 时同步补齐。

### FM-6（P3）空 frontmatter 两种写法不一致

- `"---\n---\nbody"` → `None`（有测试断言，注释解释为历史行为）
- `"---\n\n---"` → `("", "")`（实测）

两者逻辑上都是「空 frontmatter」，一个被拒一个被接受。不构成实际故障（消费方对空 frontmatter 会报缺字段），但语义不齐，且注释里的理由（「close 模式要求定界符前有换行」）只解释了第一种，没覆盖第二种。

## 通过的检查项

- **单源纪律**：全仓库 5 处消费点（agents / skills / instructions / memory / core::memory）均调用 `shadow_frontmatter::split`，**无一处旁路自建切分**，`strip_prefix("---")` 模式在 crate 外零出现。
- **零依赖边界**：`Cargo.toml` 无任何依赖，符合 `CLAUDE.md`「保持零依赖、极小面」；未混入领域字段知识。
- **消费方 CRLF 处理闭环**：frontmatter 在 CRLF 输入下最后一行保留 `\r`（测试 `test_split_crlf` 明确断言 `"name: x\r"`），但所有消费方都用 `str::lines()` + `trim()` 取值，`\r` 被消掉——端到端无残留。**该不变量是隐式的、无测试守卫的**，建议在 crate 文档里写成显式契约（「frontmatter 可能保留尾随 `\r`，消费方必须 trim」）。
- **红线核对**：无 `unwrap()`/`todo!()`/`unimplemented!()`（测试内 `expect` 合规）；无 `unsafe`；无平台特定代码；无 lint 放宽；`split` 带 `#[must_use]`。
- **测试现状**：6 个用例覆盖 Unix / CRLF / EOF 无尾换行 / 缺开头 / 缺闭合 / 空 frontmatter。**缺口**：混合行尾（FM-1）、正文含 `---`、BOM（FM-3）、尾随空白（FM-4）、CR-at-EOF（FM-2）均无用例——FM-1 正落在测试空白区。

## 建议优先级

1. 修 FM-1（改 `find_close` 为按位置择先 + 补混合行尾/正文含 `---` 的回归测试）——这是唯一会静默损坏用户内容的缺陷。
2. 补 FM-5（为切分规则建 spec，把「CRLF 与 LF 结果一致」写成可校验场景）。
3. 收尾 FM-2 / FM-3 / FM-4 / FM-6：行为或文档二选一明确，并把隐性限制（尾随 `\r` 契约、不接受 BOM、不接受尾随空白）写进 crate 文档。
