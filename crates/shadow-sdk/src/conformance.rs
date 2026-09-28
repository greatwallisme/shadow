//! Language-agnostic conformance suite (contract 022).
//!
//! The fixtures in `conformance/cases.jsonl` describe the protocol contract as
//! JSON-RPC request lines plus the expected outcome — any client
//! implementation (Rust or otherwise) can be checked against the same cases.
//! [`ConformanceSuite::run`] drives a handler and reports pass/fail per case;
//! a drifting implementation that deviates from the expected outcome fails.
//!
//! Case semantics (SD-2, 2026-09-28 revision):
//!
//! - Every envelope must declare `jsonrpc == "2.0"` and `result` cases can
//!   pin the `ok` value — an implementation answering bare successes no
//!   longer slips through.
//! - A `silent` case (a notification, no `id`) must get NO response line —
//!   the JSON-RPC 2.0 notification rule (SD-4).
//! - Cases are STATEFUL and run in fixture order over one session: a case
//!   may depend on the state an earlier case left (`cancel-accepted` before
//!   `inject-after-cancel-rejected`). Run the suite serially over one
//!   handler; never reset between cases.
//! - A case may carry `transport: "rpc"` (only the `shadow rpc` binary
//!   implements it — the SDK reference faces skip it) and `needs_provider:
//!   true` (only meaningful for a live-provider runner; the real-binary
//!   driver in shadow-cli skips those cases and reports the skips).

use serde::Deserialize;

use crate::harness::AgentHarness;

/// The embedded protocol fixture corpus (language-agnostic JSONL).
pub const FIXTURES: &str = include_str!("../conformance/cases.jsonl");

/// What a conformance case expects the handler to produce.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "expect", rename_all = "lowercase")]
pub enum ExpectedOutcome {
    /// The handler must return a `result`; optionally carrying a required
    /// field (e.g. the `events` array of `agent.run`) and a pinned `ok`
    /// value (SD-2: a bare `{"result":{}}` no longer passes).
    Result {
        #[serde(default)]
        result_field: Option<String>,
        #[serde(default)]
        ok: Option<bool>,
    },
    /// The handler must return an `error` with this code.
    Error { code: i64 },
    /// The handler must NOT answer at all: the request is a notification
    /// (no `id`) and JSON-RPC 2.0 forbids answering it (SD-4).
    Silent,
}

/// One protocol conformance case.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ConformanceCase {
    /// Case name for reporting.
    pub name: String,
    /// The JSON-RPC request line.
    pub request: String,
    /// The expected outcome.
    #[serde(flatten)]
    pub expect: ExpectedOutcome,
    /// The transport face the case requires: `None` = both transports,
    /// `Some("rpc")` = only the real `shadow rpc` binary (the SDK reference
    /// faces skip the case — it rides their RpcOnly vocabulary faces).
    #[serde(default)]
    pub transport: Option<String>,
    /// Whether the case needs a live provider backend (`agent.run` against a
    /// real model). Runners without one (the real-binary driver) skip the
    /// case and report the skip; in-process runners with scripted providers
    /// still run it.
    #[serde(default)]
    pub needs_provider: bool,
}

/// One case's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseOutcome {
    /// Case name.
    pub name: String,
    /// True when the handler satisfied the expected outcome.
    pub passed: bool,
    /// Human-readable detail when it failed.
    pub detail: String,
}

/// The aggregate result of running a suite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuiteReport {
    /// Per-case verdicts in fixture order (skipped cases absent).
    pub cases: Vec<CaseOutcome>,
    /// The cases NOT run, with the reason (transport face, provider need) —
    /// a skip is never silent (SD-2).
    pub skipped: Vec<String>,
    /// True when every run case passed.
    pub all_passed: bool,
}

impl SuiteReport {
    /// The failing case names, in fixture order.
    #[must_use]
    pub fn failures(&self) -> Vec<&str> {
        self.cases
            .iter()
            .filter(|case| !case.passed)
            .map(|case| case.name.as_str())
            .collect()
    }
}

/// A reusable conformance suite over a fixture corpus.
#[derive(Debug, Clone)]
pub struct ConformanceSuite {
    cases: Vec<ConformanceCase>,
}

impl ConformanceSuite {
    /// Loads a suite from newline-delimited JSON fixtures.
    ///
    /// # Errors
    ///
    /// Returns an error when a fixture line is not valid JSON or a case is
    /// missing its `name` / `request`.
    pub fn from_jsonl(text: &str) -> Result<Self, String> {
        let mut cases = Vec::new();
        for (index, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let case: ConformanceCase = serde_json::from_str(line)
                .map_err(|e| format!("fixture line {}: {e}", index + 1))?;
            cases.push(case);
        }
        Ok(Self { cases })
    }

    /// The loaded cases in fixture order.
    #[must_use]
    pub fn cases(&self) -> &[ConformanceCase] {
        &self.cases
    }

    /// Runs every applicable case through `handle`, reporting per-case
    /// verdicts. `handle` returns the response LINE or `None` for an
    /// unanswered (notification) line — the SD-4 handler shape. Cases tagged
    /// `transport: "rpc"` are skipped (with the skip reported): the SDK
    /// reference faces do not implement them by design.
    ///
    /// The cases are stateful: run them serially over ONE handler session in
    /// fixture order.
    pub fn run(
        &self,
        harness: &mut AgentHarness,
        handle: impl Fn(&mut AgentHarness, &str) -> Option<String>,
    ) -> SuiteReport {
        self.run_with(|line| handle(harness, line), |face| face != Some("rpc"))
    }

    /// The transport-agnostic runner: `exec` sends one line and returns the
    /// response line (or `None` for silence); `applicable` decides whether a
    /// case's `transport` tag applies to this runner (`false` = skip and
    /// report). Drives the same stateful serial order for every runner. Note
    /// the CLI real-binary driver does NOT run through this face: its
    /// silence probe needs per-expectation timing `exec`'s shape cannot
    /// express, so it consumes [`default_suite`]/[`Self::cases`] plus
    /// [`evaluate_response`] directly (the 2026-09-28 review F-19 retired
    /// the false "consumes this face" claim).
    pub fn run_with(
        &self,
        mut exec: impl FnMut(&str) -> Option<String>,
        mut applicable: impl FnMut(Option<&str>) -> bool,
    ) -> SuiteReport {
        let mut cases = Vec::new();
        let mut skipped = Vec::new();
        for case in &self.cases {
            if !applicable(case.transport.as_deref()) {
                skipped.push(format!(
                    "{} (transport: {})",
                    case.name,
                    case.transport.as_deref().unwrap_or("unspecified")
                ));
                continue;
            }
            let response = exec(&case.request);
            let outcome = evaluate_response(response.as_deref(), &case.expect);
            cases.push(CaseOutcome {
                name: case.name.clone(),
                passed: outcome.is_ok(),
                detail: outcome.err().unwrap_or_default(),
            });
        }
        let all_passed = cases.iter().all(|case| case.passed);
        SuiteReport {
            cases,
            skipped,
            all_passed,
        }
    }
}

/// The default suite over the embedded fixtures.
#[must_use]
pub fn default_suite() -> ConformanceSuite {
    ConformanceSuite::from_jsonl(FIXTURES).expect("embedded fixtures are valid")
}

/// Evaluates one handler response against the expected outcome — the public
/// evaluation face a custom runner (the CLI real-binary driver) reuses, so
/// every runner judges drift with the same rules.
///
/// # Errors
///
/// Returns a human-readable drift description when the response fails the
/// expectation.
pub fn evaluate_response(response: Option<&str>, expect: &ExpectedOutcome) -> Result<(), String> {
    let Some(line) = response else {
        return match expect {
            ExpectedOutcome::Silent => Ok(()),
            other => Err(format!(
                "expected {other:?} but the line got no response (notification silence)"
            )),
        };
    };
    let value: serde_json::Value = match serde_json::from_str(line) {
        Ok(value) => value,
        Err(e) => return Err(format!("handler response is not JSON: {e}")),
    };
    // A batch reply: every element must satisfy the expectation.
    if let Some(elements) = value.as_array() {
        if elements.is_empty() {
            return Err("expected a non-empty batch array".to_owned());
        }
        for element in elements {
            evaluate_element(element, expect)
                .map_err(|detail| format!("batch element: {detail}"))?;
        }
        return Ok(());
    }
    evaluate_element(&value, expect)
}

/// Evaluates one decoded envelope (a batch element or the whole response).
fn evaluate_element(value: &serde_json::Value, expect: &ExpectedOutcome) -> Result<(), String> {
    // SD-2: every envelope declares the protocol version.
    if value.get("jsonrpc").and_then(serde_json::Value::as_str) != Some("2.0") {
        return Err(format!("expected jsonrpc \"2.0\", got {value}"));
    }
    match expect {
        ExpectedOutcome::Result { result_field, ok } => {
            let Some(result) = value.get("result") else {
                return Err("expected a `result` but got an error".to_owned());
            };
            if let Some(field) = result_field
                && result.get(field).is_none()
            {
                return Err(format!("expected result field `{field}` but it is missing"));
            }
            if let Some(want) = ok
                && result.get("ok").and_then(serde_json::Value::as_bool) != Some(*want)
            {
                return Err(format!("expected result `ok` to be {want}, got {result}"));
            }
            Ok(())
        }
        ExpectedOutcome::Error { code } => {
            let Some(error) = value.get("error") else {
                return Err("expected an `error` but got a result".to_owned());
            };
            if error.get("code").and_then(serde_json::Value::as_i64) != Some(*code) {
                return Err(format!("expected error code {code}, got {error}"));
            }
            Ok(())
        }
        ExpectedOutcome::Silent => Err(format!("expected silence but got `{value}`")),
    }
}
