//! Report rendering shared by the commands that rebuild world files.

use sekai_app::{CheckoutReport, CheckoutTimings};
use serde::Serialize;

use crate::style::Styler;

#[derive(Serialize)]
pub(crate) struct CheckoutPayload {
    files_written: usize,
    files_deleted: usize,
    chunks_restored: usize,
    #[serde(flatten)]
    timing: Option<CheckoutTiming>,
}

#[derive(Serialize)]
struct CheckoutTiming {
    total_ms: u128,
    phases: CheckoutPhases,
}

#[allow(clippy::struct_field_names)]
#[derive(Serialize)]
struct CheckoutPhases {
    plan_ms: u128,
    discover_ms: u128,
    checkout_files_ms: u128,
}

pub(crate) fn checkout_payload(
    report: &CheckoutReport,
    timings: &CheckoutTimings,
    timing: bool,
) -> CheckoutPayload {
    CheckoutPayload {
        files_written: report.files_written,
        files_deleted: report.files_deleted,
        chunks_restored: report.chunks_restored,
        timing: timing.then_some(CheckoutTiming {
            total_ms: timings.total.as_millis(),
            phases: CheckoutPhases {
                plan_ms: timings.plan.as_millis(),
                discover_ms: timings.discover.as_millis(),
                checkout_files_ms: timings.checkout_files.as_millis(),
            },
        }),
    }
}

pub(crate) fn print_checkout_timing_table(timings: &CheckoutTimings, style: Styler) {
    println!(
        "{}",
        style.dim(&format!(
            "timing total={}ms plan={}ms discover={}ms checkout_files={}ms",
            timings.total.as_millis(),
            timings.plan.as_millis(),
            timings.discover.as_millis(),
            timings.checkout_files.as_millis(),
        ))
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::time::Duration;

    #[test]
    fn renders_checkout_payload() {
        let report = CheckoutReport {
            files_written: 2,
            files_deleted: 1,
            chunks_restored: 40,
        };
        let timings = CheckoutTimings {
            total: Duration::from_millis(90),
            plan: Duration::from_millis(9),
            discover: Duration::from_millis(8),
            checkout_files: Duration::from_millis(70),
        };
        let payload = checkout_payload(&report, &timings, false);
        assert_eq!(
            serde_json::to_string(&payload).unwrap(),
            r#"{"files_written":2,"files_deleted":1,"chunks_restored":40}"#
        );
        let payload_timed = checkout_payload(&report, &timings, true);
        assert_eq!(
            serde_json::to_string(&payload_timed).unwrap(),
            r#"{"files_written":2,"files_deleted":1,"chunks_restored":40,"total_ms":90,"phases":{"plan_ms":9,"discover_ms":8,"checkout_files_ms":70}}"#
        );
    }
}
