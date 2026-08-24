# Findings（研究/发现记录）

## M1 R4 已决 findings（来自 memory + specs）

最高危（跨 finder 双确认 + verifier 实证）：
- **permissions.mode 洞**：运行时唯一被消费的 auto-approve 开关 `permissions.mode` 不在安全键白名单；`permissions.automode` 是零消费死键；`with_project_trust` 零生产调用者 → 不可信项目可配置全局免审批。
- **execpolicy 首 token 元字符绕过**：SAFE_PATTERNS 只匹首动词无尾锚 → `echo hi; rm -rf /`、`git status\nrm -rf /`、`ls -la | sudo dd`、`find . -delete`、`git diff --output=` 全 Allow。

## TUI界面设计人机效果非常差
- 思考内容与工具执行被分割成上下两部分，与codex/pi/claaude code等的布局完全不同，根本无法反应真正的思考、执行工具的顺序，我严重怀疑你是随便设计的这个TUI界面，你根本不懂人机工效，这个界面简直是难用无比，是我见过的最难用的界面
- 思考内容没有流式输出，与codex/pi/claaude code等的效果完全不同，要等思考结束后才会显示思考内容
- 工具执行没有显示结果，与codex/pi/claaude code等的效果完全不同，claude code会根据工具输出的内容量大全部渲染显示或部分显示
- 状态栏中输入token处的数值一直为0，根本没有正确显示，输出token的数值也变化不及时，应该与其它内容同步流式变化，显示输入和输出token的数值是绝对大小还是以k为为单位的？
- prompt用拼音输入法输入中文单词时，只会显示第一个字，等下一次输入结束后或者向左移动光标，上一次输入的单词中剩余的字才会在输入栏显示出来
- 输入栏中在已输入内容中无法移动输入光标
- ask模式下，需要用户许可进行相关操作（Permission ask requested）时根本看不到该过程，只有最后失败的结果
- 信息冗余：在TUI顶部和状态栏都显示当前的模型，只需要保留一处，建议保留状态栏中的模型信息，TUI顶部的

## session记录相关问题
- 以.shadow/sessions/01a02e4e-12dc-7fd2-9a09-9f0d56524567.jsonl和.shadow/sessions/01a02e4d-7e16-7fb3-92ae-b981d8c0a5dc.jsonl为例，一次思考内容需要为一行，现在是每次收到的delta内容都被保存成一行，这导致seesion 日志中行数会达到一个天文数字
- 保存内容的颗粒度不够，需要再重新仔细设计，其中有一项可以做的内容就是每项的token消耗情况（输入、输出、命中缓存的token数目），其它的类似项目你要仔细思考，要是session日志具备能保留详细的信息，但也要有很好的可读性

## 记忆和system_prompt
用户级，项目级，模块级的AGENTS.md是否能自动加载
通过autodream自动保存的项目的记忆文件如何加载消费
shadow根本没有有内置默认的各种prompt，没有精细的prompt，agent根本无法可靠工作, 你有没有仔细参考学习pi/codex/claude code的prompt

# 相关工具
- web_search和web_fetech还没有实现
- grep会依赖系统的grep，最好内置ripgrep，这与就可以无需依赖系统环境

## 实现中的发现（实时记录）

（待填）
