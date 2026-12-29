//! J4 follow-up (J4b): the merged portfolio report's per-property wall is the SUM over the members
//! that ran the row. Before the fix `merge_portfolio_reports` cloned the FIRST member's report as
//! its base — the exact engine, which runs no cube loop and records no walls — so every real run
//! shipped `wall_ms` absent (found by the first on-prem bundle check, 2026-11-08).
//!
//! An integration test on purpose: `make verify-repro` copies the test-bearing file from HEAD into
//! the parent tree, so a reproducer inside `verify_auto.rs` would carry the fix with it and pass
//! on the parent (the co-location trap of mununu#853). Here the parent gets this file and its own
//! merge, and fails.
use mununu_core::adapter::slang::translate::SvaKind;
use mununu_core::adapter::slang::verify_auto::{
    AutoVerifyReport, BottomReason, PortfolioMode, PropertyVerdict, VerifyOutcome,
    merge_portfolio_reports,
};

fn report(rows: &[(&str, VerifyOutcome, Option<u64>)]) -> AutoVerifyReport {
    let mut r = AutoVerifyReport {
        properties: rows
            .iter()
            .map(|(name, outcome, _)| PropertyVerdict {
                name: name.to_string(),
                label: None,
                kind: SvaKind::Assert,
                formula: format!("formula::{name}"),
                outcome: outcome.clone(),
                seeded_predicates: Vec::new(),
                counterexample: None,
                bottom_reason: None,
                decided_by: None,
                vacuity: None,
                portfolio: None,
            })
            .collect(),
        ..Default::default()
    };
    for (name, _, ms) in rows {
        if let Some(ms) = ms {
            r.property_wall_ms.insert(name.to_string(), *ms);
        }
    }
    r
}

#[test]
fn the_merged_report_sums_the_members_walls_per_property() {
    // The exact member decides one row and records nothing for the other; the cube member runs
    // both and records both. Neither map alone is the run's cost.
    let exact = report(&[
        ("sva_1", VerifyOutcome::Unknown { unknown_cells: 1 }, None),
        ("sva_2", VerifyOutcome::Holds, Some(40)),
    ]);
    let cube = report(&[
        ("sva_1", VerifyOutcome::Holds, Some(120)),
        ("sva_2", VerifyOutcome::Holds, Some(5)),
    ]);
    let merged = merge_portfolio_reports(
        &[("exact-symbolic", Ok(exact)), ("symbolic", Ok(cube))],
        PortfolioMode::Sequential,
    )
    .expect("merge ok");
    assert_eq!(merged.property_wall_ms.get("sva_1"), Some(&120));
    assert_eq!(merged.property_wall_ms.get("sva_2"), Some(&45));
}

#[test]
fn a_base_member_that_recorded_nothing_does_not_erase_the_others_walls() {
    // The real shape of the defect: the first member's map is empty, the second's is not.
    let empty_base = report(&[("sva_1", VerifyOutcome::Unknown { unknown_cells: 1 }, None)]);
    let only = report(&[("sva_1", VerifyOutcome::Holds, Some(77))]);
    let merged = merge_portfolio_reports(
        &[("exact-symbolic", Ok(empty_base)), ("symbolic", Ok(only))],
        PortfolioMode::Sequential,
    )
    .expect("merge ok");
    assert_eq!(
        merged.property_wall_ms.get("sva_1"),
        Some(&77),
        "the base's empty map must not be the merged report's map"
    );
}

/// mununu#1368 — a member can withhold its own row as an engine contradiction (its cross-check
/// refuted its verdict). What varies: which member raised the alarm (the first, a later one) and
/// what the other member returned (holds, violated, nothing). In every case the merged row is
/// the alarm: unknown, the alarm as its reason, the other verdict named and not adopted. Before
/// the fix the alarm counted as undecided and the other member's verdict shipped under it —
/// `outcome: holds` beside `bottom_reason: engine-contradiction`.
#[test]
fn x1368_a_row_one_member_alarmed_on_stays_an_alarm_in_the_merge() {
    let alarm = "Violated@[exact-symbolic] vs Holds@[ic3, btormc]";
    let alarmed = || {
        let mut r = report(&[("sva_1", VerifyOutcome::Unknown { unknown_cells: 0 }, None)]);
        r.properties[0].bottom_reason = Some(BottomReason::EngineContradiction {
            detail: alarm.to_string(),
        });
        r
    };
    let others: [(&str, VerifyOutcome, Option<&str>); 3] = [
        ("holds", VerifyOutcome::Holds, Some("holds from")),
        (
            "violated",
            VerifyOutcome::Violated { false_cells: 1 },
            Some("violated from"),
        ),
        ("nothing", VerifyOutcome::Unknown { unknown_cells: 3 }, None),
    ];
    for (what, outcome, named) in others {
        for alarm_first in [true, false] {
            let other = report(&[("sva_1", outcome.clone(), None)]);
            let runs = if alarm_first {
                [("exact-symbolic", Ok(alarmed())), ("explicit", Ok(other))]
            } else {
                [("explicit", Ok(other)), ("exact-symbolic", Ok(alarmed()))]
            };
            for mode in [PortfolioMode::Sequential, PortfolioMode::Parallel] {
                let at = format!("other member: {what}, alarm first: {alarm_first}");
                let merged = merge_portfolio_reports(&runs, mode).expect("merge ok");
                let row = &merged.properties[0];
                assert!(
                    matches!(row.outcome, VerifyOutcome::Unknown { .. }),
                    "{at}: {:?}",
                    row.outcome
                );
                let Some(BottomReason::EngineContradiction { detail }) = &row.bottom_reason else {
                    panic!("{at}: {:?}", row.bottom_reason);
                };
                assert!(detail.contains(alarm), "{at}: {detail}");
                match named {
                    Some(text) => assert!(
                        detail.contains(&format!("{text} explicit")),
                        "{at}: the verdict not adopted is named: {detail}"
                    ),
                    None => assert!(!detail.contains("not adopted"), "{at}: {detail}"),
                }
                assert!(row.decided_by.is_none(), "{at}: {:?}", row.decided_by);
                assert!(row.counterexample.is_none(), "{at}");
                assert!(
                    merged.notes.iter().any(
                        |n| n.kind == "portfolio-soundness-alarm" && n.detail.contains("sva_1")
                    ),
                    "{at}: {:?}",
                    merged.notes.iter().map(|n| &n.kind).collect::<Vec<_>>()
                );
            }
        }
    }
}

/// The control of the test above: an undecided row with any other reason is still the next
/// member's to decide.
#[test]
fn x1368_a_row_undecided_for_another_reason_takes_the_next_members_verdict() {
    let mut open = report(&[("sva_1", VerifyOutcome::Unknown { unknown_cells: 0 }, None)]);
    open.properties[0].bottom_reason = Some(BottomReason::BudgetExpired);
    let merged = merge_portfolio_reports(
        &[
            ("exact-symbolic", Ok(open)),
            (
                "explicit",
                Ok(report(&[("sva_1", VerifyOutcome::Holds, None)])),
            ),
        ],
        PortfolioMode::Sequential,
    )
    .expect("merge ok");
    assert!(matches!(merged.properties[0].outcome, VerifyOutcome::Holds));
    assert_eq!(merged.properties[0].decided_by.as_deref(), Some("explicit"));
}
