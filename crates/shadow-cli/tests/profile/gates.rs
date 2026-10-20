//! Steady-state summary and gate evaluation (contract 233): the summary is
//! computed over idle-phase samples only (the turn phase spikes by design),
//! the tail window judges the steady state, and the head-vs-tail difference
//! reports growth. Gates are the regression contract: steady RSS <= 60MiB,
//! steady CPU <= 4% of one core, idle writes <= 128KB/min on the child face;
//! the in-process face gates growth (its absolute numbers include the test
//! fixture itself). Peaks are reported, never gated.

use crate::sampler::{Phase, Sample};

/// Steady-state RSS budget: 60MiB (the user hard line — 50MiB from
/// 2026-10-04, raised on 2026-10-19 when ordinary dependency growth left the
/// old line ~1.5MB of headroom; REQ-SHADOW-030 judges against the PRD metric,
/// so the gate tracks the raise).
pub const STEADY_RSS_BUDGET_KB: f64 = 60.0 * 1024.0;
/// Steady-state CPU budget: 4% of one core (the CLAUDE.md hard line).
pub const STEADY_CPU_BUDGET_PCT: f64 = 4.0;
/// Idle-window write budget (implementation-side proposal, revisable):
/// legal quiet-state writes are ~zero; the slack covers flush jitter.
pub const IDLE_WRITE_BUDGET_KB_PER_MIN: f64 = 128.0;
/// In-process face growth budget: its RSS includes the test fixture, so the
/// gate is the idle-tail growth, not the absolute level.
pub const INPROCESS_GROWTH_BUDGET_KB: f64 = 5.0 * 1024.0;
/// The steady window: the last 60s of the idle tail.
pub const STEADY_WINDOW_SECS: f64 = 60.0;

/// Which driver face a summary belongs to — the gate set differs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Face {
    /// The real binary under `/proc`: absolute budgets apply.
    Child,
    /// The in-process TUI fold: only growth is gated.
    InProcess,
}

/// The computed profile of one run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Summary {
    pub partial: bool,
    pub sample_count: usize,
    pub peak_rss_kb: Option<f64>,
    pub peak_cpu_pct: Option<f64>,
    pub steady_rss_kb: Option<f64>,
    pub steady_cpu_pct: Option<f64>,
    pub idle_write_kb_per_min: Option<f64>,
    pub growth_kb: Option<f64>,
}

/// One gate verdict line.
#[derive(Debug, Clone, PartialEq)]
pub struct GateReport {
    pub name: &'static str,
    pub budget: f64,
    pub actual: Option<f64>,
    pub unit: &'static str,
    pub pass: bool,
}

/// Computes the run summary. `steady_window_secs` truncates the tail/head
/// windows (smoke runs pass a small window so short idle tails still judge).
#[must_use]
pub fn summarize(samples: &[Sample], partial: bool, steady_window_secs: f64) -> Summary {
    let mut summary = Summary {
        partial,
        sample_count: samples.len(),
        ..Summary::default()
    };

    let mut rss_values = Vec::new();
    for sample in samples {
        if let Some(rss_kb) = sample.fields.rss_kb {
            rss_values.push(rss_kb);
        }
    }
    if let Some(peak) = rss_values.iter().max() {
        summary.peak_rss_kb = Some(kb_to_f64(*peak));
    }

    // Per-sample CPU: the tick delta between consecutive samples, assigned
    // to the LATER sample of each pair.
    let mut cpu_values: Vec<(u64, f64)> = Vec::new();
    for pair in samples.windows(2) {
        let (before, after) = (&pair[0], &pair[1]);
        let (Some(utime_before), Some(utime_after)) = (before.fields.utime, after.fields.utime)
        else {
            continue;
        };
        let (Some(stime_before), Some(stime_after)) = (before.fields.stime, after.fields.stime)
        else {
            continue;
        };
        let dt_secs = ms_to_secs(after.ts_ms.saturating_sub(before.ts_ms)) / 1000.0;
        let pct = crate::sampler::cpu_percent(
            utime_after.saturating_sub(utime_before),
            stime_after.saturating_sub(stime_before),
            dt_secs,
        );
        cpu_values.push((after.ts_ms, pct));
    }
    if let Some((_, peak)) = cpu_values
        .iter()
        .max_by(|left, right| left.1.total_cmp(&right.1))
    {
        summary.peak_cpu_pct = Some(*peak);
    }

    let idle: Vec<&Sample> = samples
        .iter()
        .filter(|sample| sample.phase == Phase::Idle)
        .collect();
    let Some(first_idle_ts) = idle.first().map(|sample| sample.ts_ms) else {
        return summary;
    };
    let Some(last_idle_ts) = idle.last().map(|sample| sample.ts_ms) else {
        return summary;
    };
    let window_ms = (steady_window_secs * 1000.0) as u64;
    let head: Vec<&Sample> = idle
        .iter()
        .copied()
        .filter(|sample| sample.ts_ms <= first_idle_ts.saturating_add(window_ms))
        .collect();
    let tail: Vec<&Sample> = idle
        .iter()
        .copied()
        .filter(|sample| sample.ts_ms >= last_idle_ts.saturating_sub(window_ms))
        .collect();

    let head_rss = mean_rss(&head);
    let tail_rss = mean_rss(&tail);
    summary.steady_rss_kb = tail_rss;
    if let (Some(head_mean), Some(tail_mean)) = (head_rss, tail_rss) {
        summary.growth_kb = Some(tail_mean - head_mean);
    }

    let tail_cpu: Vec<f64> = cpu_values
        .iter()
        .filter(|(ts_ms, _)| *ts_ms >= last_idle_ts.saturating_sub(window_ms))
        .map(|(_, pct)| *pct)
        .collect();
    if !tail_cpu.is_empty() {
        summary.steady_cpu_pct = mean(&tail_cpu);
    }

    // Idle write rate across the steady tail window.
    let tail_writes: Vec<(u64, u64)> = tail
        .iter()
        .filter_map(|sample| sample.fields.write_bytes.map(|bytes| (sample.ts_ms, bytes)))
        .collect();
    if let (Some((first_ts, first_bytes)), Some((last_ts, last_bytes))) =
        (tail_writes.first(), tail_writes.last())
    {
        let minutes = ms_to_secs(last_ts.saturating_sub(*first_ts)) / 60_000.0;
        if minutes > 0.0 {
            // io counters are raw bytes; rss fields arrive already in kB.
            let delta_kb = kb_to_f64(last_bytes.saturating_sub(*first_bytes)) / 1024.0;
            summary.idle_write_kb_per_min = Some(delta_kb / minutes);
        } else {
            summary.idle_write_kb_per_min = Some(0.0);
        }
    }

    summary
}

/// Evaluates the gate set for `face`. A missing steady statistic fails its
/// gate (an idle tail is part of the measurement protocol, not optional).
#[must_use]
pub fn evaluate(summary: &Summary, face: Face) -> Vec<GateReport> {
    let mut gates = Vec::new();
    if face == Face::Child {
        gates.push(ratio_gate(
            "steady_rss_kb",
            summary.steady_rss_kb,
            STEADY_RSS_BUDGET_KB,
            "KB",
        ));
        gates.push(ratio_gate(
            "steady_cpu_pct",
            summary.steady_cpu_pct,
            STEADY_CPU_BUDGET_PCT,
            "%",
        ));
    } else {
        gates.push(ratio_gate(
            "growth_kb",
            summary.growth_kb,
            INPROCESS_GROWTH_BUDGET_KB,
            "KB",
        ));
    }
    gates.push(ratio_gate(
        "idle_write_kb_per_min",
        summary.idle_write_kb_per_min,
        IDLE_WRITE_BUDGET_KB_PER_MIN,
        "KB/min",
    ));
    gates
}

/// Whether every gate passed.
#[must_use]
pub fn all_pass(gates: &[GateReport]) -> bool {
    gates.iter().all(|gate| gate.pass)
}

/// The human-readable summary block: peaks, steady numbers, and the verdict
/// lines. This is what the soak prints and what lands next to the JSONL.
#[must_use]
pub fn render(summary: &Summary, gates: &[GateReport]) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "profile summary (partial={}, samples={})",
        summary.partial, summary.sample_count
    ));
    push_optional(&mut lines, "peak rss", summary.peak_rss_kb, "KB");
    push_optional(&mut lines, "steady rss", summary.steady_rss_kb, "KB");
    push_optional(&mut lines, "steady cpu", summary.steady_cpu_pct, "%");
    push_optional(
        &mut lines,
        "idle write",
        summary.idle_write_kb_per_min,
        "KB/min",
    );
    push_optional(&mut lines, "growth", summary.growth_kb, "KB");
    for gate in gates {
        let actual = gate
            .actual
            .map_or_else(|| "n/a".to_owned(), |value| format!("{value:.1}"));
        let verdict = if gate.pass { "PASS" } else { "FAIL" };
        lines.push(format!(
            "  [{verdict}] {} actual={actual} budget<={:.1} {}",
            gate.name, gate.budget, gate.unit
        ));
    }
    lines.join("\n")
}

fn ratio_gate(
    name: &'static str,
    actual: Option<f64>,
    budget: f64,
    unit: &'static str,
) -> GateReport {
    GateReport {
        name,
        budget,
        actual,
        unit,
        pass: actual.is_some_and(|value| value <= budget),
    }
}

fn mean_rss(samples: &[&Sample]) -> Option<f64> {
    let values: Vec<f64> = samples
        .iter()
        .filter_map(|sample| sample.fields.rss_kb.map(kb_to_f64))
        .collect();
    mean(&values)
}

fn mean(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    #[expect(
        clippy::cast_precision_loss,
        reason = "sample counts stay far below f64 exact-integer range"
    )]
    let count = values.len() as f64;
    Some(values.iter().sum::<f64>() / count)
}

fn push_optional(lines: &mut Vec<String>, label: &str, value: Option<f64>, unit: &str) {
    let rendered = value.map_or_else(|| "n/a".to_owned(), |inner| format!("{inner:.1} {unit}"));
    lines.push(format!("  {label}: {rendered}"));
}

fn kb_to_f64(value: u64) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "counter magnitudes stay far below f64 exact-integer range"
    )]
    let converted = value as f64;
    converted
}

fn ms_to_secs(ms: u64) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "millisecond spans stay far below f64 exact-integer range"
    )]
    let value = ms as f64;
    value
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sampler::ProcFields;

    const TURN: Phase = Phase::Turn;
    const IDLE: Phase = Phase::Idle;

    fn sample(ts_ms: u64, phase: Phase, rss_kb: u64, utime: u64, write_bytes: u64) -> Sample {
        Sample {
            ts_ms,
            phase,
            fields: ProcFields {
                rss_kb: Some(rss_kb),
                utime: Some(utime),
                stime: Some(0),
                write_bytes: Some(write_bytes),
                ..ProcFields::default()
            },
        }
    }

    #[test]
    fn test_summary_steady_window_uses_idle_tail() {
        let samples = vec![
            sample(0, TURN, 90_000, 0, 0),
            sample(1_000, IDLE, 40_000, 0, 0),
            sample(2_000, IDLE, 40_000, 0, 0),
        ];
        let summary = summarize(&samples, false, STEADY_WINDOW_SECS);
        assert_eq!(summary.steady_rss_kb, Some(40_000.0));
        assert_eq!(summary.peak_rss_kb, Some(90_000.0));
    }

    #[test]
    fn test_gate_rss_fails_over_budget() {
        let samples = vec![
            sample(1_000, IDLE, 70_000, 0, 0),
            sample(2_000, IDLE, 70_000, 0, 0),
        ];
        let summary = summarize(&samples, false, STEADY_WINDOW_SECS);
        let gates = evaluate(&summary, Face::Child);
        let rss = gates
            .iter()
            .find(|gate| gate.name == "steady_rss_kb")
            .expect("rss gate present");
        assert!(!rss.pass);
        assert!((rss.budget - STEADY_RSS_BUDGET_KB).abs() < f64::EPSILON);
        assert!(!all_pass(&gates));
    }

    #[test]
    fn test_gate_rss_passes_within_budget() {
        let samples = vec![
            sample(1_000, IDLE, 40_000, 0, 0),
            sample(2_000, IDLE, 40_000, 0, 0),
        ];
        let summary = summarize(&samples, false, STEADY_WINDOW_SECS);
        let gates = evaluate(&summary, Face::Child);
        assert!(all_pass(&gates), "gates: {gates:?}");
    }

    #[test]
    fn test_gate_cpu_fails_over_four_percent() {
        // 15 ticks over 2s at CLK_TCK=100 is 7.5% of one core.
        let samples = vec![
            sample(0, IDLE, 40_000, 0, 0),
            sample(2_000, IDLE, 40_000, 15, 0),
        ];
        let summary = summarize(&samples, false, STEADY_WINDOW_SECS);
        assert_eq!(summary.steady_cpu_pct, Some(7.5));
        let gates = evaluate(&summary, Face::Child);
        let cpu = gates
            .iter()
            .find(|gate| gate.name == "steady_cpu_pct")
            .expect("cpu gate present");
        assert!(!cpu.pass);
    }

    #[test]
    fn test_gate_steady_write_fails_over_budget() {
        let samples = vec![
            sample(0, IDLE, 40_000, 0, 0),
            sample(60_000, IDLE, 40_000, 0, 262_144),
        ];
        let summary = summarize(&samples, false, STEADY_WINDOW_SECS);
        assert_eq!(summary.idle_write_kb_per_min, Some(256.0));
        let gates = evaluate(&summary, Face::Child);
        let write = gates
            .iter()
            .find(|gate| gate.name == "idle_write_kb_per_min")
            .expect("write gate present");
        assert!(!write.pass);
    }

    #[test]
    fn test_summary_reports_peaks_without_gating() {
        let samples = vec![
            sample(0, TURN, 90_000, 0, 0),
            sample(1_000, IDLE, 40_000, 0, 0),
            sample(2_000, IDLE, 40_000, 0, 0),
        ];
        let summary = summarize(&samples, false, STEADY_WINDOW_SECS);
        let gates = evaluate(&summary, Face::Child);
        assert!(all_pass(&gates), "the peak never gates: {gates:?}");
        let report = render(&summary, &gates);
        assert!(
            report.contains("peak rss: 90000.0 KB"),
            "the peak is reported: {report}"
        );
    }

    #[test]
    fn test_summary_reports_growth_slope() {
        let samples = vec![
            sample(1_000, IDLE, 40_000, 0, 0),
            sample(2_000, IDLE, 40_000, 0, 0),
            sample(3_000, TURN, 90_000, 0, 0),
            sample(200_000, IDLE, 46_000, 0, 0),
            sample(201_000, IDLE, 46_000, 0, 0),
        ];
        let summary = summarize(&samples, false, STEADY_WINDOW_SECS);
        assert_eq!(summary.growth_kb, Some(6_000.0));
        let report = render(&summary, &[]);
        assert!(
            report.contains("growth: 6000.0 KB"),
            "the slope is reported: {report}"
        );
    }
}
