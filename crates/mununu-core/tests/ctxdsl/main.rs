//! ctxdsl — one test binary for the 14 integration-test files below (N0.4, 2026-11-03).
//!
//! Each file used to be its own crate and linked mununu-core once; 55 of them were
//! ~4 min of the 7.7-min PR gate. A module keeps every test's name as
//! `ctxdsl::<file>::<test>`, so `cargo test <substring>` still finds it. Files a
//! script or a rule names by binary stay separate: `differential_oracle_e2e`,
//! `wall_class_matrix`, `properties`, `api_graph_valuations`.

mod asynchronous_examples;
mod carried_labels;
mod context_dsl_controllability;
mod context_dsl_integration;
mod ctrl_filters_1538;
mod ctrl_operators_1521;
mod ctxdsl_undeclared_atom_variable_1106;
mod ctxdsl_variable_atom_binding;
mod diagnostics;
mod dual_condition_start;
mod integration_tests;
mod invert_complement_1517;
mod ltl_patterns;
mod mu_calculus_response_pattern;
mod r5_0_subitem_4_6_audit;
mod shared_label_controllability;
mod step_bound_1519;
mod sterile_batch_release;
mod synchronous_examples;
mod synth_controller_enforces_1433;
mod synth_ltl_game_1412;
mod synth_ltl_liveness_1427;
mod synth_may_disable_all_1412;
mod synth_names_1485;
mod synth_plain_diamond;
mod tier1_features;
