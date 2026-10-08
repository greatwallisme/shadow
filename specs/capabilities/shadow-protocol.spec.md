spec: capability
name: "shadow-protocol"
tags: [capability]
---

## 意图

事件契约与会话 JSONL wire schema 的长寿命行为真相库（M2 建约；规则自 022 等 promote 累积）。

## 完成条件

<!-- 来源: shadow-022-sdk -->
### Rule: wire-single-source — wire 单源

场景: 方法词表单源
  测试:
    过滤: test_rpc_method_table_matches_vocabulary
    层级: 单元
  假设 shadow-protocol 词表携带方法与传输面标注
  当 SDK 参考面对照词表自查
  那么 实现集恰为 Shared 面且 RpcOnly 方法一律 `-32000` 拒绝

场景: 批内无 method 元素 parse error
  测试:
    过滤: test_batch_methodless_element_answers_parse_error
    层级: 单元
  假设 批请求含缺 `method` 的元素
  当 两面参考 dispatch 应答
  那么 该元素得元素级 `-32700` parse error（码向 doc 收敛单点在 `rpc::respond`）

场景: 中断标记构造器单源
  测试:
    过滤: test_interrupt_marker_event_shape
    层级: 单元
  假设 取消中断标记为协议级合成事件
  当 shadow-protocol 单源构造器产出事件
  那么 事件为真 `Event` 形状（`type:"error"` + `interrupted`）且合成 `seq`/`turn_id` 语义成文于构造器 doc
