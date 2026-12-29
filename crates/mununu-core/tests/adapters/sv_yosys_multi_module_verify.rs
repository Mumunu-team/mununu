//! `multi_module = true` on an `sv-yosys` source, through the verify framework.
//!
//! The option asks for the per-module composition: each instance lifted as the design
//! elaborates it (mununu#1248, `sv_per_instance_lift.rs`), the top module's own logic as a
//! component of its own (mununu#1249, `sv_composition_top_logic.rs`), composed on the nets of
//! the top. The project validation refused the option from mununu#1273 until both were fixed;
//! this file held the refusal's tests then, and now runs the option's example project end to
//! end and reads its verdicts and its notes. The composition itself keeps its tests in
//! `adapter/yosys/multi_module.rs`.
//!
//! Both tests need a yosys that reads SystemVerilog.

use mununu_core::verify::config::VerifyConfig;
use mununu_core::verify::verify_project;
use std::path::{Path, PathBuf};

/// The example project of the option: a top that instantiates a producer and a consumer and
/// wires the producer's `valid` to the consumer's.
fn example_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/verify/sv_multi_module")
}

/// The example project as checked in, with `multi_module = true`: the consumer reacts to the
/// producer through the shared net, and the report says what the composition did with the top.
#[test]
fn x1249_the_example_project_composes_per_module_and_its_consumer_reacts() {
    if !crate::support::slang_lift_available() {
        eprintln!("skip: no yosys that reads SystemVerilog");
        return;
    }
    let dir = example_dir();
    let manifest = std::fs::read_to_string(dir.join("verify.toml")).expect("the example manifest");
    let config = VerifyConfig::from_toml(&manifest).expect("the manifest parses");
    assert!(config.validate().is_empty(), "{:?}", config.validate());
    let report = verify_project(&config, &dir).expect("the composition runs");
    let verdict = |name: &str| {
        report
            .property_verdicts
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("no verdict for `{name}`"))
    };
    assert!(
        verdict("system_alive").satisfied(),
        "the product is non-empty"
    );
    assert!(
        verdict("consumer_reacts").satisfied(),
        "the consumer gets to BUSY through the shared net"
    );
    // mununu#1249 — the source's notes say what the model holds of the top module: this top
    // holds only the two instances and the wire between them.
    let source = report
        .sources
        .iter()
        .find(|s| s.id == "system")
        .expect("the source is in the report");
    assert!(
        source
            .warnings
            .iter()
            .any(|w| w.starts_with("multi-module: the top module")),
        "the report says what the composition did with the top: {:?}",
        source.warnings
    );
}

/// The example project with the option off. The consumer's state is 0, 1 or 2; in the flattened
/// model it is `u_consumer_state`, where the composition calls it `u_consumer__state`.
const FLATTENED_EXAMPLE: &str = r#"
[project]
name = "SvMultiModuleFlattened"

[[sources]]
id = "system"
adapter = "sv-yosys"
files = [
    "producer_consumer_system_top.sv",
    "producer.sv",
    "consumer.sv",
]

[sources.options]
multi_module = false
top = "producer_consumer_system_top"
resets = ["rst=high"]

[alphabet]
strategy = "direct"

[composition]
semantics = "synchronous"
members = ["system"]
name = "ProducerConsumerSystem"

[[properties]]
name = "consumer_busy_here"
formula = "u_consumer_state == 1"
over = "Circuit"

[[properties]]
name = "consumer_busy_reachable"
formula = "mu X. ((u_consumer_state == 1) || (<> X))"
over = "Circuit"

[[properties]]
name = "consumer_state3_reachable"
formula = "mu X. ((u_consumer_state == 3) || (<> X))"
over = "Circuit"
"#;

/// The control: with `multi_module = false` the example project is lifted flattened and its
/// properties get verdicts. The three together show the atom reads the consumer's state and is
/// not a constant: it holds at some states and not at others, a value the consumer takes is
/// reachable, and a value it never takes is not.
#[test]
fn x1249_the_flattened_lift_of_the_example_gives_its_verdicts() {
    if !crate::support::slang_lift_available() {
        eprintln!("skip: no yosys that reads SystemVerilog");
        return;
    }
    let config = VerifyConfig::from_toml(FLATTENED_EXAMPLE).expect("the manifest parses");
    let report = verify_project(&config, &example_dir()).expect("the flattened lift runs");
    let verdict = |name: &str| {
        report
            .property_verdicts
            .iter()
            .find(|v| v.name == name)
            .unwrap_or_else(|| panic!("no verdict for `{name}`"))
    };
    let here = verdict("consumer_busy_here");
    assert!(
        here.satisfying_states > 0 && here.satisfying_states < here.total_states,
        "the atom holds at some states and not at all: {}/{}",
        here.satisfying_states,
        here.total_states
    );
    assert!(
        verdict("consumer_busy_reachable").satisfied(),
        "the consumer gets to state 1"
    );
    assert!(
        !verdict("consumer_state3_reachable").satisfied(),
        "the consumer has no state 3"
    );
}
