//! JSON-RPC 2.0 wire single source (contract 022 / 009; SD-1 review fix).
//!
//! Every transport that speaks `docs/protocol/protocol.md` — `shadow rpc`
//! (shadow-cli) and the SDK reference faces `handle_rpc` / `serve` —
//! consumes THIS module for the envelope: inbound line classification
//! (request / notification / batch / malformed), the frozen method
//! vocabulary with its transport-face AND immediacy annotations, the error
//! codes, the pinned error text, the outbound envelope serialization and the
//! response policy itself ([`respond`] — notifications unanswered, batch
//! element-level, empty `method` = `-32700`). A second
//! hand-rolled envelope copy anywhere else is a wire-single-source
//! violation by construction (the drift this module retires: the two
//! former copies had already diverged on methods, batch framing and
//! notification semantics).

use serde_json::{Value, json};

/// Parse error: the line is not valid JSON or carries no `method`
/// (protocol.md 错误码表).
pub const CODE_PARSE_ERROR: i64 = -32700;

/// Server error: unknown method or a failed operation (protocol.md).
pub const CODE_SERVER_ERROR: i64 = -32000;

/// The pinned post-cancel inject rejection text (protocol.md): both
/// transports answer `agent.inject` after cancel with EXACTLY this message,
/// so text-matching clients see one contract (SD-5). The library-facing
/// `Display` prefixes (`harness error: ` / `turn failed: `) never reach the
/// wire — the RPC exit maps errors to their bare protocol text.
pub const ERR_INJECT_AFTER_CANCEL: &str = "cannot inject after cancel; call reset first";

/// Which transport face implements a vocabulary method (protocol.md
/// annotations).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcMethodFace {
    /// Every compliant transport implements it — the SDK reference faces
    /// included.
    Shared,
    /// Only the `shadow rpc` transport implements it; the SDK reference
    /// faces reject it with [`CODE_SERVER_ERROR`] by design (e.g.
    /// `agent.answer` has no SDK gate face yet, `mcp.servers` reports the
    /// CLI assembly's MCP wiring).
    RpcOnly,
}

/// What a method's mixed-dispatch immediate arm DOES (contract 189): the arm
/// kind rides the vocabulary row itself, so adding an immediate method is one
/// table row and every transport decides how to EXECUTE the kind — no
/// per-transport name predicate (the 2026-09-28 review retired the
/// serve-side `"agent.cancel"` hardcode that made the one-row promise
/// half-true).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RpcImmediateArm {
    /// Not an immediate arm: the method rides the ordered queue.
    None,
    /// Cancel the in-flight turn inline — both transports hold a lock-free
    /// cancel face (`CancelHandle` / the harness flag), so the arm never
    /// queues behind the turn it cancels.
    Cancel,
    /// The question-answer control: a transport WITH a question gate
    /// resolves the parked question; one WITHOUT answers the pinned
    /// unsupported-on-this-transport rejection.
    Answer,
}

/// One frozen v1 protocol method (protocol.md 方法表, table order).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RpcMethod {
    /// Wire method name.
    pub name: &'static str,
    /// Transport face that implements it.
    pub face: RpcMethodFace,
    /// Mixed-dispatch immediate arm (contract 189): processed inline on the
    /// reader side — no queue, no agent mutex. The SINGLE table both
    /// transports read the arm from (the 2026-09-28 review retired the two
    /// hand-maintained per-crate predicates).
    pub arm: RpcImmediateArm,
}

/// The frozen v1 method vocabulary — the single table both transports are
/// guarded against (the SDK reference set must equal the `Shared` face; the
/// CLI transport implements every entry).
pub const RPC_METHODS: &[RpcMethod] = &[
    RpcMethod {
        name: "ping",
        face: RpcMethodFace::Shared,
        arm: RpcImmediateArm::None,
    },
    RpcMethod {
        name: "agent.inject",
        face: RpcMethodFace::Shared,
        arm: RpcImmediateArm::None,
    },
    RpcMethod {
        name: "agent.run",
        face: RpcMethodFace::Shared,
        arm: RpcImmediateArm::None,
    },
    RpcMethod {
        name: "agent.cancel",
        face: RpcMethodFace::Shared,
        arm: RpcImmediateArm::Cancel,
    },
    RpcMethod {
        name: "agent.reset",
        face: RpcMethodFace::Shared,
        arm: RpcImmediateArm::None,
    },
    RpcMethod {
        name: "agent.compact",
        face: RpcMethodFace::Shared,
        arm: RpcImmediateArm::None,
    },
    RpcMethod {
        name: "agent.answer",
        face: RpcMethodFace::RpcOnly,
        arm: RpcImmediateArm::Answer,
    },
    // One delegation's stop (2026-10-20): queued like the other state
    // methods — it needs the agent's context to reach the runner, and it
    // must not race the turn it is narrowing (the whole-turn `agent.cancel`
    // keeps its lock-free immediate arm). `params.subagent_id` names the
    // target; omitting it lists the running ids.
    RpcMethod {
        name: "agent.stop",
        face: RpcMethodFace::Shared,
        arm: RpcImmediateArm::None,
    },
    RpcMethod {
        name: "mcp.servers",
        face: RpcMethodFace::RpcOnly,
        arm: RpcImmediateArm::None,
    },
];

/// Looks a method name up in the frozen vocabulary — the ROW, not a copy of
/// one field: one scan feeds every annotation query (the 2026-09-28 review
/// retired the double linear scan the former boolean predicate made).
#[must_use]
pub fn method(name: &str) -> Option<&'static RpcMethod> {
    RPC_METHODS.iter().find(|candidate| candidate.name == name)
}

/// The transport face that implements a method (`None` for unknown names).
#[must_use]
pub fn method_face(name: &str) -> Option<RpcMethodFace> {
    method(name).map(|method| method.face)
}

/// The mixed-dispatch immediate arm of a method (contract 189): processed
/// inline on the reader side — no queue, no agent mutex — so the controls
/// stay responsive while a turn runs or parks. The KIND comes from the
/// frozen table row (single source; a new immediate arm is one table row,
/// and each transport executes the kind its own way).
#[must_use]
pub fn immediate_arm(name: &str) -> RpcImmediateArm {
    method(name).map_or(RpcImmediateArm::None, |method| method.arm)
}

/// One decoded JSON-RPC request line (a request or a notification).
#[derive(Debug, Clone, PartialEq)]
pub struct RpcRequest {
    /// The correlation id; `None` for notifications (JSON-RPC 2.0: a
    /// notification is processed but never answered).
    pub id: Option<Value>,
    /// Method name; empty only for input with no method (malformed).
    pub method: String,
    /// `params` object; `Null` when absent.
    pub params: Value,
}

impl RpcRequest {
    /// Whether this line must NOT be answered (JSON-RPC 2.0 notification
    /// semantics; SD-4).
    #[must_use]
    pub fn is_notification(&self) -> bool {
        self.id.is_none()
    }
}

/// One classified inbound line (protocol.md 消息形状).
#[derive(Debug, Clone, PartialEq)]
pub enum InboundLine {
    /// Not valid JSON. The id cannot be extracted from an unparseable line,
    /// so the `-32700` envelope carries a null id (JSON-RPC 2.0); a PARSEABLE
    /// object with no `method` classifies as [`InboundLine::One`] and the
    /// response policy answers it — the id echo included — at the single
    /// policy point.
    Malformed,
    /// A top-level array (protocol.md: the batch queues as a whole, its
    /// elements run serially in arrival order). Nested elements decode with
    /// the same rules — EVERY method-less element answers an element-level
    /// `-32700` (the id echoed when present, null otherwise), and a valid
    /// notification element is never answered.
    Batch(Vec<RpcRequest>),
    /// A single request or notification (a `method`-less object included —
    /// the response policy, not the classifier, owns that rule).
    One(RpcRequest),
}

/// Classifies one inbound line — the single source both transports share
/// (the retired duplicates lived in shadow-cli `rpc.rs` and shadow-sdk
/// `rpc.rs` and had already drifted).
#[must_use]
pub fn classify(line: &str) -> InboundLine {
    let value: Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(_) => return InboundLine::Malformed,
    };
    match value {
        Value::Array(elements) => InboundLine::Batch(
            elements
                .into_iter()
                .map(|element| element_request(&element))
                .collect(),
        ),
        // The SAME decode rules as a batch element, by construction (the
        // 2026-09-28 review retired the inline copy): one extraction feeds
        // both faces of the classifier.
        object => InboundLine::One(element_request(&object)),
    }
}

/// One classified inbound REPLY line — the response side of the same framing
/// rule (contract 022; the 2026-09-28 review sank the client-side copy:
/// a server answers single requests with one object and batches with an
/// array, and the client must not re-derive that shape on its own).
#[derive(Debug, Clone, PartialEq)]
pub enum ReplyLine {
    /// Not valid JSON: no routable id, nothing to fail.
    Malformed,
    /// A top-level array: the batch reply fans out element-wise.
    Batch(Vec<Value>),
    /// A single reply / notification frame.
    One(Value),
}

/// Classifies one inbound reply line — the framing single source the Rust
/// client consumes (an array fans out, an object routes by id, garbage is
/// dropped).
#[must_use]
pub fn classify_reply(line: &str) -> ReplyLine {
    match serde_json::from_str::<Value>(line) {
        Err(_) => ReplyLine::Malformed,
        Ok(Value::Array(elements)) => ReplyLine::Batch(elements),
        Ok(object) => ReplyLine::One(object),
    }
}

/// Decodes one batch element with the same rules as a top-level line.
fn element_request(element: &Value) -> RpcRequest {
    let id = element.get("id").cloned();
    let method = element
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let params = element.get("params").cloned().unwrap_or(Value::Null);
    RpcRequest { id, method, params }
}

/// Serializes an outbound request frame (protocol.md 消息形状) — the client
/// side of the wire; the Rust client is a thin consumer like every transport
/// (the 2026-09-28 review retired its hand-rolled copies).
#[must_use]
pub fn request_envelope(id: u64, method: &str, params: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()
}

/// Serializes a success envelope (protocol.md 消息形状).
#[must_use]
pub fn result_envelope(id: Option<&Value>, result: &Value) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "result": result }).to_string()
}

/// Serializes an error envelope.
#[must_use]
pub fn error_envelope(id: Option<&Value>, code: i64, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// Serializes the `-32700` parse-error envelope for a malformed line.
#[must_use]
pub fn parse_error_envelope(id: Option<&Value>) -> String {
    error_envelope(id, CODE_PARSE_ERROR, "parse error")
}

/// Serializes an outbound notification frame (no `id`): `agent.question` /
/// `agent.debug` ride the same shape (contract 189/191).
#[must_use]
pub fn notification_envelope(method: &str, params: &Value) -> String {
    json!({ "jsonrpc": "2.0", "method": method, "params": params }).to_string()
}

/// The pinned unknown-method error text (protocol.md `-32000` family): both
/// transports answer unknown names with EXACTLY this message, so
/// text-matching clients see one contract (the 2026-09-28 review sank the
/// two per-transport copies).
#[must_use]
pub fn unknown_method_message(method: &str) -> String {
    format!("unknown method: {method}")
}

/// Serializes the batch response array; `None` when every element was a
/// notification (JSON-RPC 2.0: an all-notification batch is not answered).
/// Element strings are trimmed before the join: a trailing newline would
/// split the framed line (the wire is line-framed), so the single source
/// carries that invariant instead of trusting every producer (2026-09-28
/// review).
#[must_use]
pub fn batch_envelope(responses: &[String]) -> Option<String> {
    if responses.is_empty() {
        None
    } else {
        let elements: Vec<&str> = responses.iter().map(|response| response.trim()).collect();
        Some(format!("[{}]", elements.join(",")))
    }
}

/// The transport's method table, injected into [`respond`]. A trait (not a
/// closure) because the dispatch future borrows the transport state across
/// awaits, which higher-ranked closure types cannot name. The envelope layer
/// owns the response policy; this seam owns the methods.
pub trait RpcMethodDispatch {
    /// Resolves one non-empty-`method` request (the policy layer never calls
    /// it for notifications or `method`-less input).
    fn dispatch(
        &mut self,
        request: &RpcRequest,
    ) -> impl std::future::Future<Output = Result<Value, String>> + Send;
}

/// Answers one classified inbound line — THE response-policy single source
/// (contract 022; the 2026-09-28 review collapsed the per-transport copies).
/// The empty-`method` rule precedes the notification check at EVERY shape, so
/// the policy here is complete:
///
/// - unparseable JSON: one `-32700` with a null id;
/// - a `method`-less request — top-level OR a batch element, id present or
///   not, object or not — answers `-32700` (the id echoed when present) and
///   `dispatch` never sees method-less input (its contract);
/// - a valid notification is dispatched but NEVER answered (SD-4);
/// - an EMPTY batch answers one `-32700` (JSON-RPC 2.0 §6: a value-less
///   array is not a processable batch; the pre-single-source SDK answered
///   the same — the 2026-09-28 review restored it);
/// - an all-notification batch stays silent (`None` — the spec forbids an
///   empty reply array).
pub async fn respond(
    classified: InboundLine,
    dispatch: &mut impl RpcMethodDispatch,
) -> Option<String> {
    match classified {
        InboundLine::Malformed => Some(parse_error_envelope(None)),
        InboundLine::One(request) => {
            if request.method.is_empty() {
                return Some(parse_error_envelope(request.id.as_ref()));
            }
            if request.is_notification() {
                let _unused = dispatch.dispatch(&request).await;
                None
            } else {
                Some(answer_request(&request, dispatch).await)
            }
        }
        InboundLine::Batch(requests) => {
            if requests.is_empty() {
                return Some(parse_error_envelope(None));
            }
            let mut responses = Vec::new();
            for request in &requests {
                if request.method.is_empty() {
                    responses.push(parse_error_envelope(request.id.as_ref()));
                    continue;
                }
                if request.is_notification() {
                    let _unused = dispatch.dispatch(request).await;
                    continue;
                }
                responses.push(answer_request(request, dispatch).await);
            }
            batch_envelope(&responses)
        }
    }
}

/// The convenience face: classify one raw line, then [`respond`].
pub async fn respond_line(line: &str, dispatch: &mut impl RpcMethodDispatch) -> Option<String> {
    respond(classify(line), dispatch).await
}

/// Answers one non-notification request with a non-empty `method` through
/// `dispatch` — the envelope shaping behind [`respond`] (the policy layer
/// guarantees both properties before this runs).
async fn answer_request(request: &RpcRequest, dispatch: &mut impl RpcMethodDispatch) -> String {
    match dispatch.dispatch(request).await {
        Ok(result) => result_envelope(request.id.as_ref(), &result),
        Err(message) => error_envelope(request.id.as_ref(), CODE_SERVER_ERROR, &message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::EventKind;

    #[test]
    fn test_classify_request_notification_batch_malformed() {
        // Single request: id / method / params decoded.
        let one = classify(r#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#);
        let InboundLine::One(request) = one else {
            panic!("a single object classifies as One");
        };
        assert_eq!(request.id, Some(serde_json::json!(7)));
        assert_eq!(request.method, "ping");
        assert!(!request.is_notification());

        // Notification: no id — the transport must not answer it.
        let note = classify(r#"{"jsonrpc":"2.0","method":"ping"}"#);
        let InboundLine::One(request) = note else {
            panic!("a single object classifies as One");
        };
        assert!(request.is_notification());

        // Batch: elements decoded in arrival order, nested notification kept.
        let batch = classify(r#"[{"id":1,"method":"ping"},{"method":"ping"}]"#);
        let InboundLine::Batch(elements) = batch else {
            panic!("a top-level array classifies as Batch");
        };
        assert_eq!(elements.len(), 2);
        assert!(!elements[0].is_notification());
        assert!(elements[1].is_notification());

        // Malformed is ONLY unparseable JSON: a parseable object — even a
        // method-less one — classifies as One and the response policy owns
        // the -32700 rule (one encoding, one enforcement point).
        assert_eq!(classify("{not json"), InboundLine::Malformed);
        let methodless = classify(r#"{"id":9,"params":{}}"#);
        let InboundLine::One(request) = methodless else {
            panic!("a parseable object classifies as One");
        };
        assert_eq!(request.method, "");
        assert_eq!(request.id, Some(serde_json::json!(9)));
        // A batch element without method decodes to the empty-method request;
        // a NON-OBJECT element decodes the same way (id None — the
        // element-level -32700 must reach it too).
        let nested = classify(r#"[{"id":3},1]"#);
        let InboundLine::Batch(elements) = nested else {
            panic!("array classifies as Batch");
        };
        assert_eq!(elements[0].method, "");
        assert_eq!(elements[1].method, "");
        assert_eq!(elements[1].id, None);
    }

    #[test]
    fn test_batch_envelope_accepts_slice() {
        let responses = vec![
            result_envelope(
                Some(&serde_json::json!(1)),
                &serde_json::json!({ "ok": true }),
            ),
            result_envelope(
                Some(&serde_json::json!(2)),
                &serde_json::json!({ "ok": true }),
            ),
        ];
        let joined = batch_envelope(&responses).expect("a non-empty batch answers");
        let value: Value = serde_json::from_str(&joined).expect("batch parses as array");
        assert_eq!(value.as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn test_envelopes_match_protocol_shape() {
        let id = serde_json::json!(7);
        let result = result_envelope(Some(&id), &serde_json::json!({ "ok": true }));
        let value: Value = serde_json::from_str(&result).expect("envelope parses");
        assert_eq!(value["jsonrpc"], "2.0");
        assert_eq!(value["id"], 7);
        assert_eq!(value["result"]["ok"], true);

        let error = error_envelope(Some(&id), CODE_SERVER_ERROR, "boom");
        let value: Value = serde_json::from_str(&error).expect("envelope parses");
        assert_eq!(value["error"]["code"], -32000);
        assert_eq!(value["error"]["message"], "boom");
        assert_eq!(
            parse_error_envelope(Some(&id)),
            error_envelope(Some(&id), CODE_PARSE_ERROR, "parse error")
        );

        // A null id serializes explicitly (the malformed-without-id face).
        let value: Value =
            serde_json::from_str(&parse_error_envelope(None)).expect("envelope parses");
        assert!(value["id"].is_null());

        // Batch envelope: empty (all notifications) is None, else one array line.
        assert_eq!(batch_envelope(&[]), None);
        let responses = vec![
            result_envelope(Some(&id), &serde_json::json!({ "ok": true })),
            result_envelope(
                Some(&serde_json::json!(2)),
                &serde_json::json!({ "ok": true }),
            ),
        ];
        let joined = batch_envelope(&responses).expect("a non-empty batch answers");
        let value: Value = serde_json::from_str(&joined).expect("batch parses as array");
        assert_eq!(value.as_array().map(Vec::len), Some(2));
    }

    /// Drives ready-only futures on the current thread (this crate is
    /// zero-internal-dependency: no async runtime in tests).
    fn poll_ready<F: std::future::Future>(fut: F) -> F::Output {
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        let mut fut = std::pin::pin!(fut);
        match fut.as_mut().poll(&mut cx) {
            std::task::Poll::Ready(value) => value,
            std::task::Poll::Pending => unreachable!("the test dispatch never yields"),
        }
    }

    #[test]
    fn test_respond_policy_single_source() {
        // The single policy point: notification silence, element-level
        // answers, empty `method` = -32700 (top-level AND nested), and the
        // all-notification batch staying silent.
        struct RecordingDispatch(std::sync::Arc<std::sync::Mutex<Vec<String>>>);
        impl RpcMethodDispatch for RecordingDispatch {
            fn dispatch(
                &mut self,
                request: &RpcRequest,
            ) -> impl std::future::Future<Output = Result<Value, String>> + Send {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(request.method.clone());
                std::future::ready(Ok(serde_json::json!({ "ok": true })))
            }
        }
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut dispatch = RecordingDispatch(std::sync::Arc::clone(&seen));
        // A notification is dispatched but never answered.
        assert_eq!(
            poll_ready(respond(
                classify(r#"{"jsonrpc":"2.0","method":"ping"}"#),
                &mut dispatch
            )),
            None
        );
        // A nested element without `method` answers the ELEMENT-level -32700
        // the module doc promises (the rule the retired copies broke).
        let batch = poll_ready(respond(
            classify(r#"[{"jsonrpc":"2.0","id":3},{"id":4,"method":"ping"}]"#),
            &mut dispatch,
        ))
        .expect("a batch with an answerable element answers");
        let value: Value = serde_json::from_str(&batch).expect("batch parses");
        assert_eq!(value.as_array().map(Vec::len), Some(2));
        assert_eq!(value[0]["id"], 3);
        assert_eq!(value[0]["error"]["code"], -32700);
        assert_eq!(value[1]["result"]["ok"], true);
        // Every element reached dispatch (the notification ping and the batch
        // ping); the method-less element was answered by the policy layer.
        assert_eq!(
            seen.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            2
        );
        // A method-less element WITHOUT an id — and a NON-OBJECT element —
        // also answer the element-level -32700 (null id), instead of being
        // silently dispatched as "notifications".
        let idless = poll_ready(respond(
            classify(r#"[{"jsonrpc":"2.0"},1,{"id":5,"method":"ping"}]"#),
            &mut dispatch,
        ))
        .expect("the answerable element answers");
        let value: Value = serde_json::from_str(&idless).expect("batch parses");
        assert_eq!(value.as_array().map(Vec::len), Some(3));
        assert!(value[0]["id"].is_null());
        assert_eq!(value[0]["error"]["code"], -32700);
        assert!(value[1]["id"].is_null());
        assert_eq!(value[1]["error"]["code"], -32700);
        assert_eq!(value[2]["result"]["ok"], true);
        // The policy layer never feeds method-less input to dispatch.
        assert_eq!(
            seen.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            3
        );
        // An EMPTY batch answers one -32700 (JSON-RPC 2.0 §6 — the
        // pre-single-source SDK answered the same).
        let empty = poll_ready(respond(classify("[]"), &mut dispatch)).expect("empty answers");
        let value: Value = serde_json::from_str(&empty).expect("parses as one envelope");
        assert!(
            value.is_object(),
            "the empty batch gets ONE response, not []"
        );
        assert_eq!(value["error"]["code"], -32700);
        // A method-less TOP-LEVEL object answers -32700 with the echoed id —
        // the same rule, the same single point.
        let methodless =
            poll_ready(respond(classify(r#"{"id":9}"#), &mut dispatch)).expect("malformed answers");
        let value: Value = serde_json::from_str(&methodless).expect("parses");
        assert_eq!(value["error"]["code"], -32700);
        assert_eq!(value["id"], 9);
        // Unparseable JSON answers -32700 with a null id (nothing to echo).
        let garbage =
            poll_ready(respond(classify("{not json"), &mut dispatch)).expect("garbage answers");
        let value: Value = serde_json::from_str(&garbage).expect("parses");
        assert_eq!(value["error"]["code"], -32700);
        assert!(value["id"].is_null());
        // An all-notification batch stays silent.
        assert_eq!(
            poll_ready(respond(classify(r#"[{"method":"ping"}]"#), &mut dispatch)),
            None
        );
    }

    #[test]
    fn test_vocabulary_faces_and_immediate_arms() {
        // The vocabulary names every protocol.md method exactly once.
        let names: Vec<_> = RPC_METHODS.iter().map(|method| method.name).collect();
        let count = names.len();
        let mut sorted = names;
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), count, "no duplicate vocabulary names");
        assert_eq!(count, 9, "the frozen v1 table has nine methods");

        // RpcOnly faces are exactly the protocol.md-annotated pair.
        for name in ["agent.answer", "mcp.servers"] {
            assert_eq!(method_face(name), Some(RpcMethodFace::RpcOnly), "{name}");
        }
        for name in [
            "ping",
            "agent.inject",
            "agent.run",
            "agent.cancel",
            "agent.reset",
            "agent.compact",
            "agent.stop",
        ] {
            assert_eq!(method_face(name), Some(RpcMethodFace::Shared), "{name}");
        }
        assert_eq!(method_face("nope"), None);

        // Immediate arms are exactly the 189 pair, read from the table's arm
        // annotation (single source for every transport; F-6: the row carries
        // the arm KIND, so a transport executes kinds — not names).
        assert_eq!(immediate_arm("agent.cancel"), RpcImmediateArm::Cancel);
        assert_eq!(immediate_arm("agent.answer"), RpcImmediateArm::Answer);
        assert_eq!(immediate_arm("agent.run"), RpcImmediateArm::None);
        assert_eq!(immediate_arm("ping"), RpcImmediateArm::None);
        assert_eq!(immediate_arm("nope"), RpcImmediateArm::None);
        for row in RPC_METHODS {
            assert_eq!(
                immediate_arm(row.name),
                row.arm,
                "{}: the predicate mirrors the table row",
                row.name
            );
        }
        // One scan feeds every annotation query (no double linear scan).
        let row = method("agent.answer").expect("the row exists");
        assert_eq!(row.face, RpcMethodFace::RpcOnly);
        assert_eq!(row.arm, RpcImmediateArm::Answer);
    }

    #[test]
    fn test_classify_reply_frames_the_response_side() {
        // The response side of the framing rule lives in the same single
        // source the request side does.
        assert_eq!(classify_reply("{not json"), ReplyLine::Malformed);
        let single = classify_reply(r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#);
        assert_eq!(
            single,
            ReplyLine::One(serde_json::json!({"jsonrpc":"2.0","id":1,"result":{"ok":true}}))
        );
        let batch = classify_reply(r#"[{"id":1,"result":{}},{"id":2,"result":{}}]"#);
        let ReplyLine::Batch(elements) = batch else {
            panic!("a top-level array classifies as a batch reply");
        };
        assert_eq!(elements.len(), 2);
    }

    #[test]
    fn test_interrupt_marker_event_shape() {
        // SD-3/SD-10: the marker is a REAL Event both transports share —
        // a client deserializing `events` as Event succeeds on either face.
        let marker = crate::interrupt_marker(1);
        assert_eq!(marker.seq, 1);
        assert_eq!(marker.turn_id, "interrupt");
        assert!(matches!(
            &marker.kind,
            EventKind::Error { kind, message }
                if kind == "interrupted" && message == "turn cancelled by user"
        ));
        assert_eq!(marker.origin, None);
        // The wire shape carries the type discriminator inside the kind +
        // the full envelope.
        let wire = serde_json::to_value(&marker).expect("marker serializes");
        assert_eq!(wire["kind"]["type"], "error");
        assert!(wire["ts"].is_string(), "the envelope carries a timestamp");
    }
}
