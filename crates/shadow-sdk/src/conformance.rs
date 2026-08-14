//! Language-agnostic conformance suite (contract 022).
//!
//! The fixtures in `conformance/cases.jsonl` describe the protocol contract as
//! JSON-RPC request lines plus the expected outcome — any client
//! implementation (Rust or otherwise) can be checked against the same cases.
//! [`ConformanceSuite::run`] drives a handler and reports pass/fail per case;
//! a drifting implementation that deviates from the expected outcome fails.

use serde::Deserialize;

use crate::harness::AgentHarness;

/// The embedded protocol fixture corpus (language-agnostic JSONL).
pub const FIXTURES: &str = include_str!("../conformance/cases.jsonl");

/// What a conformance case expects the handler to produce.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "expect", rename_all = "lowercase")]
pub enum ExpectedOutcome {
    /// The handler must return a `result`; optionally carrying a required
    /// field (e.g. the `events` array of `agent.run`).
    Result {
        #[serde(default)]
        result_field: Option<String>,
    },
    /// The handler must return an `error` with this code.
    Error { code: i64 },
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
    /// Per-case verdicts in fixture order.
    pub cases: Vec<CaseOutcome>,
    /// True when every case passed.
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

    /// Runs every case through `handle`, reporting per-case verdicts.
    pub fn run(
        &self,
        harness: &mut AgentHarness,
        handle: impl Fn(&mut AgentHarness, &str) -> String,
    ) -> SuiteReport {
        let mut cases = Vec::new();
        for case in &self.cases {
            let response = handle(harness, &case.request);
            let outcome = evaluate(&response, &case.expect);
            cases.push(CaseOutcome {
                name: case.name.clone(),
                passed: outcome.0,
                detail: outcome.1,
            });
        }
        SuiteReport {
            all_passed: cases.iter().all(|case| case.passed),
            cases,
        }
    }
}

/// The default suite over the embedded fixtures.
#[must_use]
pub fn default_suite() -> ConformanceSuite {
    ConformanceSuite::from_jsonl(FIXTURES).expect("embedded fixtures are valid")
}

/// Evaluates a handler response against the expected outcome.
fn evaluate(response: &str, expect: &ExpectedOutcome) -> (bool, String) {
    let value: serde_json::Value = match serde_json::from_str(response) {
        Ok(value) => value,
        Err(e) => return (false, format!("handler response is not JSON: {e}")),
    };
    match expect {
        ExpectedOutcome::Result { result_field } => {
            let Some(result) = value.get("result") else {
                return (false, "expected a `result` but got an error".to_owned());
            };
            if let Some(field) = result_field
                && result.get(field).is_none()
            {
                return (
                    false,
                    format!("expected result field `{field}` but it is missing"),
                );
            }
            (true, String::new())
        }
        ExpectedOutcome::Error { code } => {
            let Some(error) = value.get("error") else {
                return (false, "expected an `error` but got a result".to_owned());
            };
            if error.get("code").and_then(serde_json::Value::as_i64) != Some(*code) {
                return (false, format!("expected error code {code}, got {error}"));
            }
            (true, String::new())
        }
    }
}
