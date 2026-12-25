//! R-MM (KMTS multi-module composition) — the netlist-driven driver that
//! composes per-module KMTSes into one product for verification.
//!
//! Each submodule's BTOR2 is lifted independently (one `Clts` per module
//! *type*); the top module's netlist (parsed by
//! [`super::parse_instance_connections`]) says which instance port connects
//! to which net. To make two instances that share a net rendezvous under
//! [`crate::composition::compose`] — whose synchronisation is name-equality
//! on label payloads — each instance's labels are rewritten so the shared
//! net carries a single value-encoded name `<net>_<v>` on *both* sides:
//!
//! - A **reader** input port `P` connected to net `N` has labels
//!   `P_<v>` (the lift value-encodes inputs); they are renamed to `N_<v>`.
//! - A **driver** output port `P` connected to net `N` has *no* label (the
//!   lift drops outputs — see R-MM-4b); its value is surfaced as a per-state
//!   valuation `P = T/F` (R-MM-4b's `surface_output_ports`), from which we
//!   synthesise a `N_<v>` label on every transition leaving that state.
//!   This is the `annotate_driving_output_labels` analog the native path
//!   performs.
//! - Every other label (a free top-level input like `enable`/`pop`) is
//!   instance-namespaced (`<instance>__<label>`) so two instances of the
//!   *same* module type don't accidentally rendezvous on a same-named local
//!   input. The clock-step fallback `step` is kept verbatim — modules with
//!   no free inputs all step together on the clock.
//!
//! - The **top shell** (mununu#1249): the top module's own logic — a gate, a
//!   register or a constant between the ports of the top and the ports of its
//!   instances — is one more component, the top lifted with its instances
//!   everted ([`super::build_top_shell_script`]). An instance input the top's
//!   own logic feeds meets the shell on a net named after the everted port
//!   (`u_b__d`, [`super::everted_port_name`]): the instance reads it, the shell
//!   drives it. The shell's own labels and signals keep the top's names
//!   ([`ComponentNaming::Top`]), as the flattened lift names them.
//!
//! Modality (may/must), structured valuations, and 3-valued predicates are
//! preserved (the composed property reads them).

use super::{ConnectedLift, TOP_SHELL_COMPONENT, YosysOptions, everted_port_name};
use crate::adapter::btor2::bit_blast::{COMB_SPLIT_TRUNCATED, SURFACED_OUTPUT_ONE_BIT};
use crate::adapter::{AdapterError, AdapterErrorKind, AdapterOptions};
use crate::clts::{Clts, CltsResult, DefaultLabelIdx, DefaultStateIdx, LabelId, StateId};
use crate::composition::{CompositionOptions, CompositionSemantics, compose};
use crate::controllability::BoundaryDirection;
use smallvec::SmallVec;
use std::collections::HashMap;

/// The clock-step fallback label the bit-blaster emits for a module with no
/// free (non-clock, non-reset) inputs. It is shared across such modules so
/// they advance together on the clock — never instance-namespaced.
const STEP_LABEL: &str = "step";

/// R-MM-4c — Rewrite one instance's KMTS into a composition-ready form:
/// reader inputs and driver outputs are recast to shared `<net>_<v>` labels;
/// free local inputs are instance-namespaced. See the module docs.
///
/// * `reader_ports` — input-port → net for ports this instance *reads*.
/// * `driver_ports` — output-port → net for ports this instance *drives*.
///   The output value per source state comes from that state's valuation
///   (R-MM-4b surfaced it as `<port> = T/F`); states without the valuation
///   contribute no driver label (best-effort — the e2e path asserts it is
///   present).
/// * `instance` — the instance name, used to namespace free local labels.
pub fn prepare_instance_for_composition(
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    reader_ports: &HashMap<String, String>,
    driver_ports: &HashMap<String, String>,
    instance: &str,
) -> CltsResult<Clts<DefaultStateIdx, DefaultLabelIdx>> {
    prepare_component_for_composition(
        clts,
        reader_ports,
        driver_ports,
        ComponentNaming::Instance(instance),
    )
}

/// How a component's own names — its free labels, its signals' valuations and predicates — are
/// told apart in the product (mununu#1249).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentNaming<'a> {
    /// An instance: `<instance>__` before each, so two instances of one module do not collide.
    Instance(&'a str),
    /// The top shell: the top's own names stay as they are, the way the flattened lift of the
    /// same design names them (`o`, not `top__o`).
    Top,
}

impl ComponentNaming<'_> {
    fn qualify(self, name: &str) -> String {
        match self {
            ComponentNaming::Instance(instance) => format!("{instance}__{name}"),
            ComponentNaming::Top => name.to_string(),
        }
    }
}

/// [`prepare_instance_for_composition`] for any component — an instance, or the top shell.
pub fn prepare_component_for_composition(
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    reader_ports: &HashMap<String, String>,
    driver_ports: &HashMap<String, String>,
    naming: ComponentNaming<'_>,
) -> CltsResult<Clts<DefaultStateIdx, DefaultLabelIdx>> {
    let mut builder = Clts::builder();

    // 1. Copy states (names, initial flags, variables).
    let mut state_mapping: HashMap<StateId<DefaultStateIdx>, StateId<DefaultStateIdx>> =
        HashMap::new();
    for state in clts.states() {
        let name = clts.state_name(state).unwrap_or("state").to_owned();
        if let Some(new_id) = builder.state_with_name(name) {
            if clts.initial_states().contains(&state) {
                builder.initial_state_id(new_id);
            }
            let vars = clts.state_variables(state);
            if !vars.is_empty() {
                builder.with_variables_for_state(new_id, vars.iter().map(|s| s.as_str()));
            }
            state_mapping.insert(state, new_id);
        }
    }

    // 2. Copy transitions, rewriting labels + synthesising driver labels.
    for state in clts.states() {
        let &source_new = match state_mapping.get(&state) {
            Some(id) => id,
            None => continue,
        };
        // Driver labels depend only on the SOURCE state's output values
        // (Moore) or its split-variant value (Mealy, already definite per
        // split-state) — compute once per source state.
        let driver_symbols = driver_labels_for_state(clts, state, driver_ports);

        for transition in clts.outgoing(state) {
            let &target_new = match state_mapping.get(&transition.target()) {
                Some(id) => id,
                None => continue,
            };
            let mut new_labels: SmallVec<[LabelId<DefaultLabelIdx>; 4]> = SmallVec::new();
            // 2a. Rewrite the transition's own labels (reader inputs → net;
            //     step kept; free inputs namespaced).
            for &label_id in transition.labels() {
                let payload = match clts.label_payload(label_id) {
                    Some(p) => p,
                    None => continue,
                };
                let renamed: Vec<String> = payload
                    .iter()
                    .map(|sym| rewrite_label_symbol(sym, reader_ports, naming))
                    .collect();
                let new_label_id = builder
                    .labels()
                    .intern(renamed.iter().map(|s| s.as_str()))?;
                if let Some(ctrl) = clts.label_controllability(label_id) {
                    builder.set_label_controllability(new_label_id, ctrl);
                }
                new_labels.push(new_label_id);
            }
            // 2b. Add the synthesised driver-output labels for this step.
            for sym in &driver_symbols {
                let id = builder.labels().intern([sym.as_str()])?;
                new_labels.push(id);
            }
            builder.transition_ids_with_modality(
                source_new,
                &new_labels,
                target_new,
                transition.modality().clone(),
            );
        }
    }

    // 3. Copy structured valuations + 3-valued predicates, instance-qualifying
    //    each KEY with `<instance>__` so the composed product references each
    //    module's signals unambiguously — two instances commonly share a
    //    register name (`state`), and the compose merge (R-MM-2) would
    //    otherwise collide them. A composed property names a signal as
    //    `<instance>__<signal>`. Each VALUE is normalised to its integer
    //    encoding (`normalize_signal_value`: the 1-bit surfaced outputs'
    //    `T`/`F` → `1`/`0`) so the composed product is all-numeric and the
    //    verify pipeline can bind `<instance>__<signal> == k` atoms (R-MM-5b).
    //
    //    R-MM-7 (port-equality realisation): for each output port this
    //    instance DRIVES onto a shared net, ALSO surface the value under the
    //    bare NET name (`valid`, not just `u_producer__valid`). The driver's
    //    surfaced output is a function of its state (Moore), so the net value
    //    is well-defined per composed state; the synchronous rendezvous on
    //    `<net>_<v>` labels already forces the reader side to agree, so the
    //    bare net valuation IS the connected ports' single agreed value — the
    //    §7.2 port-equality predicate, made first-class. A composed property
    //    can then reference the shared net directly (`valid == 1`) without
    //    knowing which instance drives it. Precision-only: it adds a queryable
    //    predicate, never changes the transition structure or a verdict.
    //
    //    mununu#1249 — the top shell (`ComponentNaming::Top`) keeps its names bare, and its
    //    everted ports are named exactly as the instances' signals are qualified (`u_a__q`): the
    //    shell's copy of an instance output it reads is that output as read a step ago, and its
    //    copy of an instance input it drives is the instance's `u_b__d` under another meaning.
    //    Either would collide with the instance's own valuation in the product (the merge takes
    //    the left side, and the shell is composed first), so the shell carries none of them:
    //    the instance owns its ports' values. The shell keeps the top's own signals and inputs.
    let owned_by_an_instance = |key: &str| {
        naming == ComponentNaming::Top
            && (reader_ports.get(key).is_some_and(|net| net != key)
                || driver_ports.contains_key(key))
    };
    for state in clts.states() {
        if let (Some(&new_id), Some(valuation)) =
            (state_mapping.get(&state), clts.state_valuation(state))
        {
            let mut qualified: std::collections::BTreeMap<String, String> = valuation
                .iter()
                .filter(|(k, _)| !owned_by_an_instance(k))
                .map(|(k, v)| (naming.qualify(k), normalize_signal_value(v)))
                .collect();
            if naming != ComponentNaming::Top {
                for (port, net) in driver_ports {
                    if let Some(v) = valuation.get(port) {
                        qualified.insert(net.clone(), normalize_signal_value(v));
                    }
                }
            }
            builder.with_valuation_for_state(new_id, qualified);
        }
    }
    for (state, predicate, verdict) in clts
        .states()
        .flat_map(|s| {
            clts.state_3valued_predicate_entries(s)
                .into_iter()
                .map(move |(p, v)| (s, p.to_string(), v))
        })
        .collect::<Vec<_>>()
    {
        if owned_by_an_instance(&predicate) {
            continue;
        }
        if let Some(&new_id) = state_mapping.get(&state) {
            builder.with_3valued_predicate(new_id, naming.qualify(&predicate), verdict);
        }
    }

    builder.build()
}

/// Rewrite one label symbol for [`prepare_component_for_composition`]:
/// a reader port's `<port>_<v>` → `<net>_<v>`; the `step` clock label is
/// kept; anything else is the component's own ([`ComponentNaming::qualify`]).
fn rewrite_label_symbol(
    symbol: &str,
    reader_ports: &HashMap<String, String>,
    naming: ComponentNaming<'_>,
) -> String {
    if symbol == STEP_LABEL {
        return STEP_LABEL.to_string();
    }
    if let Some(net_symbol) = relabel_reader_symbol(symbol, reader_ports) {
        return net_symbol;
    }
    naming.qualify(symbol)
}

/// If `symbol` is `<port>_<suffix>` for some reader `port` (longest match
/// wins), return `<net>_<suffix>`; otherwise `None`.
fn relabel_reader_symbol(symbol: &str, reader_ports: &HashMap<String, String>) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for (port, net) in reader_ports {
        if let Some(suffix) = symbol
            .strip_prefix(port.as_str())
            .and_then(|rest| rest.strip_prefix('_'))
            && best.as_ref().is_none_or(|(len, _)| port.len() > *len)
        {
            best = Some((port.len(), format!("{net}_{suffix}")));
        }
    }
    best.map(|(_, s)| s)
}

/// The synthesised `<net>_<v>` driver labels for a source state: for each
/// output port this instance drives, read the port's value from the state
/// valuation (R-MM-4b's `T`/`F`, normalised to `1`/`0`) and form the shared
/// net label. States missing the valuation contribute nothing.
fn driver_labels_for_state(
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    state: StateId<DefaultStateIdx>,
    driver_ports: &HashMap<String, String>,
) -> Vec<String> {
    if driver_ports.is_empty() {
        return Vec::new();
    }
    let Some(valuation) = clts.state_valuation(state) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (port, net) in driver_ports {
        if let Some(raw) = valuation.get(port) {
            out.push(format!("{net}_{}", normalize_signal_value(raw)));
        }
    }
    out
}

/// Normalise a 1-bit signal value to the integer encoding the rest of the
/// pipeline uses: the bit-blaster surfaces 1-bit combinational outputs as
/// `T`/`F` (R-MM-4b), but readers' value-encoded labels — and register
/// valuations — are decimal (`<sig>_<integer>`, `state = 2`). Map `T`→`1`,
/// `F`→`0`; a decimal value (multi-bit register, already numeric) passes
/// through unchanged.
///
/// Used both to synthesise driver rendezvous labels and to keep the
/// composed product's **valuations all-numeric** — the latter is what lets
/// the verify pipeline's `environment_for` wire the `abstract_states`
/// channel (gated on every valuation parsing as `i64`), so a composed
/// property atom like `u_consumer__state == 2` binds to the actual value
/// instead of falling through to the empty-bitset under-approximation. A
/// single stray `T`/`F` would disqualify the whole CLTS from that channel.
fn normalize_signal_value(raw: &str) -> String {
    match raw {
        "T" => "1".to_string(),
        "F" => "0".to_string(),
        other => other.to_string(),
    }
}

/// R-MM-4d — the composed KMTS for a multi-module SV design.
pub struct MultiModuleComposition {
    /// The composed product KMTS, ready for property evaluation.
    pub composed: Clts<DefaultStateIdx, DefaultLabelIdx>,
    /// Instance names folded into the product, in fold order.
    pub instances: Vec<String>,
    /// Whether the top module's own logic is in the product, as the top shell (mununu#1249).
    pub top_shell: bool,
    /// What the composition did with the top's netlist, for the report: which instance inputs
    /// the top's own logic drives, which read the design's inputs or another instance directly,
    /// and any instance left out.
    pub notes: Vec<String>,
}

/// mununu#1251 — the refusal of a design whose top connects no instance the lift can compose
/// (a single-module design, or instances of modules with no body alone): there is nothing for
/// the per-module composition to do, and the fix is the option of the source that asked for it.
pub(crate) fn nothing_to_compose() -> String {
    format!(
        "adapter/yosys multi-module: the top module connects no module instance that can be \
         lifted, so there is nothing to compose; {}",
        super::PerModuleUse::Composed.flattened_instead()
    )
}

/// R-MM-4d — Compose a multi-module SystemVerilog design into one KMTS.
///
/// Pipeline: yosys per-module BTOR2 with net-driving outputs surfaced +
/// top-netlist connectivity + port directions
/// ([`super::translate_sv_per_module_with_connectivity`]) → realise each
/// per-module model's CTXDSL into a `Clts` (inline valuations carry the
/// surfaced output values; mununu#1248 — a model is the elaboration of the
/// instances it lists, so two instances of one type that differ are two
/// models) → rewrite each *instance* for composition
/// ([`prepare_instance_for_composition`], classifying each connected port as
/// a reader input or driver output by direction) → synchronously
/// fold-compose the instances ([`crate::composition::compose`]). The result
/// is one product KMTS where shared nets rendezvous on `<net>_<v>`.
///
/// Instance types not lifted (black-box / unsupported) are skipped — the
/// composition simply omits them (sound: fewer constraints, more behaviour).
pub fn compose_sv_multi_module(
    content: &str,
    options: &AdapterOptions,
    yopts: &YosysOptions,
) -> Result<MultiModuleComposition, AdapterError> {
    let ConnectedLift {
        outputs,
        connectivity,
        directions,
        top_connections,
        shell,
        constrained,
    } = super::translate_sv_per_module_with_connectivity(content, options, yopts)?;
    if connectivity.is_empty() {
        return Err(AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: nothing_to_compose(),
            location: None,
        });
    }
    let mut notes: Vec<String> = Vec::new();

    // Realise each per-module model's CTXDSL into a Clts once, and find it by the module of
    // every instance it is the elaboration of (mununu#1248: an instance names its own module,
    // not its type, so an instance is never given the model of a differently elaborated one).
    let mut realised: Vec<Clts<DefaultStateIdx, DefaultLabelIdx>> =
        Vec::with_capacity(outputs.len());
    let mut model_of_instance_module: HashMap<&str, usize> = HashMap::new();
    for out in &outputs {
        carry_component_warnings(&out.module_name, &out.output.warnings, &mut notes)?;
        let clts = realize_module_clts(&out.output.ctxdsl).map_err(|e| AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!(
                "adapter/yosys multi-module: realising module '{}' failed: {e}",
                out.module_name
            ),
            location: None,
        })?;
        for instance_module in &out.instance_modules {
            model_of_instance_module.insert(instance_module.as_str(), realised.len());
        }
        realised.push(clts);
    }

    // mununu#1249 — the instance inputs the top's own logic feeds: each meets the shell on the
    // net its everted port names, whatever the top's netlist calls it (a register's named net,
    // an unnamed cell output, a constant).
    let mut driven_net: HashMap<(&str, &str), String> = HashMap::new();
    for (instance, port) in &top_connections.driven_by_top {
        driven_net.insert(
            (instance.as_str(), port.as_str()),
            everted_port_name(instance, port),
        );
    }

    let mut prepared: Vec<(String, Clts<DefaultStateIdx, DefaultLabelIdx>)> = Vec::new();

    // The top shell first: the top's own logic, when it has any.
    let top_shell = match shell {
        Some(shell) => {
            carry_component_warnings(TOP_SHELL_COMPONENT, &shell.warnings, &mut notes)?;
            let shell_clts = realize_module_clts(&shell.ctxdsl).map_err(|e| AdapterError {
                kind: AdapterErrorKind::ParseError,
                message: format!("adapter/yosys multi-module: realising the top shell failed: {e}"),
                location: None,
            })?;
            // Readers: the top's own inputs keep their names (they meet the instances that read
            // them directly), and each everted instance output reads the net that instance drives.
            let mut readers: HashMap<String, String> = HashMap::new();
            for (port, net) in &top_connections.top_inputs {
                readers.insert(port.clone(), net.clone());
            }
            for (instance, port, net) in &top_connections.instance_outputs {
                readers.insert(everted_port_name(instance, port), net.clone());
            }
            // Drivers: the everted inputs of the instances the top's logic feeds, surfaced by the
            // shell's lift under the same names.
            let drivers: HashMap<String, String> = driven_net
                .values()
                .map(|net| (net.clone(), net.clone()))
                .collect();
            let prepared_shell = prepare_component_for_composition(
                &shell_clts,
                &readers,
                &drivers,
                ComponentNaming::Top,
            )
            .map_err(|e| AdapterError {
                kind: AdapterErrorKind::ParseError,
                message: format!("adapter/yosys multi-module: preparing the top shell failed: {e}"),
                location: None,
            })?;
            prepared.push((TOP_SHELL_COMPONENT.to_string(), prepared_shell));
            true
        }
        None => false,
    };
    notes.push(top_logic_note(&top_connections, top_shell));
    if let Some(note) = direct_reads_note(&top_connections) {
        notes.push(note);
    }

    // Rewrite each instance for composition (relabel readers + driver labels).
    let mut instances: Vec<String> = Vec::new();
    for inst in &connectivity {
        let Some(base) = model_of_instance_module
            .get(inst.module_type.as_str())
            .map(|&model| &realised[model])
        else {
            // SOUNDNESS: an instance with no model (a module the lift did not take) is left out
            // of the product, so its outputs are free wherever a lifted instance reads them: an
            // OVER-approximation, sound for a HOLDS of a universal property and for nothing
            // else. The per-module lift refuses a module with no body before this point
            // (mununu#1215); should another reason leave an instance without a model, the
            // report says which (mununu#1249).
            notes.push(format!(
                "multi-module: instance `{}` (module `{}`) has no model and is left out of the \
                 composition: its outputs are free values where an instance reads them, so the \
                 model has more behaviour than the design (a HOLDS of a safety property \
                 transfers; nothing else does)",
                inst.instance, inst.module_type
            ));
            continue;
        };
        let dirs = directions.get(&inst.module_type);
        let mut readers: HashMap<String, String> = HashMap::new();
        let mut drivers: HashMap<String, String> = HashMap::new();
        for (port, net) in &inst.port_to_net {
            match dirs.and_then(|d| d.get(port)) {
                Some(BoundaryDirection::Output) => {
                    drivers.insert(port.clone(), net.clone());
                }
                // Input / Inout / unknown → reader (reads the net value).
                _ => {
                    readers.insert(port.clone(), net.clone());
                }
            }
        }
        // mununu#1249 — an input the top's own logic feeds reads the shell's net, named or not.
        for ((instance, port), net) in &driven_net {
            if *instance == inst.instance {
                readers.insert((*port).to_string(), net.clone());
            }
        }
        let inst_clts = prepare_instance_for_composition(base, &readers, &drivers, &inst.instance)
            .map_err(|e| AdapterError {
                kind: AdapterErrorKind::ParseError,
                message: format!(
                    "adapter/yosys multi-module: preparing instance '{}' failed: {e}",
                    inst.instance
                ),
                location: None,
            })?;
        prepared.push((inst.instance.clone(), inst_clts));
        instances.push(inst.instance.clone());
    }
    if instances.is_empty() {
        return Err(AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: nothing_to_compose(),
            location: None,
        });
    }

    // Synchronous fold-compose: each clock step advances every component;
    // shared nets rendezvous on `<net>_<v>`, free inputs ride in the union.
    let comp_opts = CompositionOptions::new(CompositionSemantics::Synchronous);
    let mut iter = prepared.into_iter();
    let (_, mut acc) = iter.next().expect("prepared is non-empty");
    for (name, next) in iter {
        acc = compose(&acc, &next, &comp_opts).map_err(|e| AdapterError {
            kind: AdapterErrorKind::ParseError,
            message: format!("adapter/yosys multi-module: composing '{name}' failed: {e}"),
            location: None,
        })?;
    }

    // mununu#1249 — a component with a combinational driven output (the shell's `u_b__d`, an
    // instance's `assign q = …`) is split into one variant per value, each initial variant
    // marked initial and each step fanning out to every variant of its target; the variant a
    // step really reaches is the one whose inputs the partners offer on the next step. In the
    // product the other variants have no step: a dead initial variant fails every property
    // that needs a step from the start, a dead reachable one holds every `nu` vacuously.
    let (composed, removed) = prune_dead_states(&acc).map_err(|e| AdapterError {
        kind: AdapterErrorKind::ParseError,
        message: format!("adapter/yosys multi-module: pruning the composed model failed: {e}"),
        location: None,
    })?;
    let mut not_enabled = constrained;
    not_enabled.extend(narrowed_inputs(options));
    if let Some(note) = dead_states_removed(removed, &not_enabled)? {
        notes.push(note);
    }

    Ok(MultiModuleComposition {
        composed,
        instances,
        top_shell,
        notes,
    })
}

/// The product without its dead states: a state with no step, and then a state whose every step
/// leads to one, removed to the fixpoint; a dead initial state is no longer initial. The labels,
/// variables, valuations and predicates of what remains are copied unchanged.
///
/// SOUNDNESS: exact for the components the per-module lift composes. Each is input-enabled (a
/// BTOR2 model has a next state for every input at every state), so a product state with no
/// step is never a step the design cannot take; it is a split variant of a combinational output
/// whose value no partner's output allows at that step ([`COMB_SPLIT_CAP`] in `bit_blast.rs`),
/// and its consistent sibling is reached by the same transition. Removing it removes no run of
/// the design and no reachable state of it. A component that is not input-enabled would have a
/// deadlock hidden here; none of the lift's components is.
pub fn prune_dead_states(
    clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
) -> CltsResult<(Clts<DefaultStateIdx, DefaultLabelIdx>, usize)> {
    // Alive = has a step to an alive state; iterate from "every state with a step" down.
    let mut alive: std::collections::HashSet<StateId<DefaultStateIdx>> = clts
        .states()
        .filter(|&s| !clts.outgoing(s).is_empty())
        .collect();
    loop {
        let dying: Vec<StateId<DefaultStateIdx>> = alive
            .iter()
            .copied()
            .filter(|&s| !clts.outgoing(s).iter().any(|t| alive.contains(&t.target())))
            .collect();
        if dying.is_empty() {
            break;
        }
        for s in dying {
            alive.remove(&s);
        }
    }
    let total = clts.states().count();
    if alive.len() == total {
        return Ok((clts.clone(), 0));
    }
    let removed = total - alive.len();

    let mut builder = Clts::builder();
    let mut mapping: HashMap<StateId<DefaultStateIdx>, StateId<DefaultStateIdx>> = HashMap::new();
    for state in clts.states().filter(|s| alive.contains(s)) {
        let name = clts.state_name(state).unwrap_or("state").to_owned();
        if let Some(new_id) = builder.state_with_name(name) {
            if clts.initial_states().contains(&state) {
                builder.initial_state_id(new_id);
            }
            let vars = clts.state_variables(state);
            if !vars.is_empty() {
                builder.with_variables_for_state(new_id, vars.iter().map(|s| s.as_str()));
            }
            if let Some(valuation) = clts.state_valuation(state) {
                builder.with_valuation_for_state(new_id, valuation.clone());
            }
            for (predicate, verdict) in clts.state_3valued_predicate_entries(state) {
                builder.with_3valued_predicate(new_id, predicate.to_string(), verdict);
            }
            mapping.insert(state, new_id);
        }
    }
    for (&old, &source) in &mapping {
        for transition in clts.outgoing(old) {
            let Some(&target) = mapping.get(&transition.target()) else {
                continue;
            };
            let mut labels: SmallVec<[LabelId<DefaultLabelIdx>; 4]> = SmallVec::new();
            for &label_id in transition.labels() {
                let Some(payload) = clts.label_payload(label_id) else {
                    continue;
                };
                let id = builder
                    .labels()
                    .intern(payload.iter().map(|s| s.as_str()))?;
                if let Some(ctrl) = clts.label_controllability(label_id) {
                    builder.set_label_controllability(id, ctrl);
                }
                labels.push(id);
            }
            builder.transition_ids_with_modality(
                source,
                &labels,
                target,
                transition.modality().clone(),
            );
        }
    }
    Ok((builder.build()?, removed))
}

/// mununu#1249 — a component's own warnings reach the report as notes naming the component; two
/// of them are refusals here, because the composition cannot carry what they describe: a
/// surfaced port wider than one bit, split on zero / non-zero ([`SURFACED_OUTPUT_ONE_BIT`]), whose
/// driver labels would carry one bit of the port, and a split cut at [`COMB_SPLIT_TRUNCATED`],
/// which leaves a driven port free (the defect of the issue, again). Both are a limit of the
/// technique with the flattened lift as the fix.
fn carry_component_warnings(
    component: &str,
    warnings: &[crate::adapter::AdapterWarning],
    notes: &mut Vec<String>,
) -> Result<(), AdapterError> {
    for warning in warnings {
        if warning.message.contains(SURFACED_OUTPUT_ONE_BIT)
            || warning.message.contains(COMB_SPLIT_TRUNCATED)
        {
            return Err(AdapterError {
                kind: AdapterErrorKind::UnsupportedConstruct,
                message: crate::adapter::owner::technique_limit(
                    &format!(
                        "adapter/yosys multi-module: the composition cannot carry `{component}` \
                         as lifted: {}",
                        warning.message
                    ),
                    "`multi_module = false` on the source lifts the design flattened, as one \
                     module, which carries every port at its width",
                ),
                location: None,
            });
        }
        notes.push(format!("multi-module: `{component}`: {}", warning.message));
    }
    Ok(())
}

/// mununu#1249 — the second way a component stops being input-enabled: the source's sidecar
/// narrows an input's domain (`inputs[]`: `Ignored` pins it, `Boolean` and `EnumValues` list its
/// values), and every instance is lifted with the source's options, so a partner that offers a
/// value outside the domain finds no step. One entry naming the inputs, or none.
fn narrowed_inputs(options: &AdapterOptions) -> Vec<String> {
    use crate::adapter::systemverilog::annotation::SvAnnotation;
    let Some(json) = &options.sidecar_json else {
        return Vec::new();
    };
    let Ok(annotation) = serde_json::from_str::<SvAnnotation>(json) else {
        return Vec::new(); // the lift reports a sidecar it cannot read
    };
    let names: Vec<String> = annotation
        .inputs
        .iter()
        .map(|input| format!("`{}`", input.name))
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    vec![format!(
        "the sidecar's `inputs[]` entries {} (a narrowed input domain)",
        names.join(", ")
    )]
}

/// mununu#1249 — what the removal of `removed` dead product states means: nothing when none was
/// removed; a note with the count when every component is input-enabled; a refusal when one is
/// not (`not_enabled`: a `constraint` line, a sidecar's narrowed input), because a state an
/// assumption or an input domain leaves without a step cannot be told from a variant no partner
/// offers, and removing it would hide a state the design reaches (a limit of the technique; the
/// flattened lift carries assumptions and domains alike).
fn dead_states_removed(
    removed: usize,
    not_enabled: &[String],
) -> Result<Option<String>, AdapterError> {
    if removed == 0 {
        return Ok(None);
    }
    if !not_enabled.is_empty() {
        return Err(AdapterError {
            kind: AdapterErrorKind::UnsupportedConstruct,
            message: crate::adapter::owner::technique_limit(
                &format!(
                    "adapter/yosys multi-module: {removed} state(s) of the composed model have \
                     no step, and a component is not input-enabled — {}: a state an assumption \
                     or an input domain leaves without a step cannot be told from a value a \
                     combinational port between components cannot take, so the composition \
                     cannot carry both",
                    not_enabled.join("; ")
                ),
                "`multi_module = false` on the source lifts the design flattened, as one module, \
                 with its assumptions and input domains",
            ),
            location: None,
        });
    }
    Ok(Some(format!(
        "multi-module: {removed} state(s) of the composed model with no step were removed: \
         values a combinational port between components cannot take at that step"
    )))
}

/// `instance.port` for a report.
fn instance_port(instance: &str, port: &str) -> String {
    format!("{instance}.{port}")
}

/// mununu#1249 — the note that says what the model holds of the top module itself.
fn top_logic_note(top: &super::TopConnections, top_shell: bool) -> String {
    if !top_shell {
        return "multi-module: the top module holds only instances and the wires between them; \
                the model is their composition"
            .to_string();
    }
    let driven: Vec<String> = top
        .driven_by_top
        .iter()
        .map(|(instance, port)| instance_port(instance, port))
        .collect();
    if driven.is_empty() {
        "multi-module: the top module's own logic is in the model as a component of its own; it \
         feeds no instance input"
            .to_string()
    } else {
        format!(
            "multi-module: the top module's own logic is in the model as a component of its own; \
             it drives {}",
            driven.join(", ")
        )
    }
}

/// mununu#1249 — the note that says which instance inputs read the design's inputs or another
/// instance directly, without the top's logic between; `None` when there is none to name.
fn direct_reads_note(top: &super::TopConnections) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if !top.from_top_input.is_empty() {
        let reads: Vec<String> = top
            .from_top_input
            .iter()
            .map(|(instance, port, net)| format!("{} ({net})", instance_port(instance, port)))
            .collect();
        parts.push(format!("from the design's inputs: {}", reads.join(", ")));
    }
    if !top.from_instance_output.is_empty() {
        let reads: Vec<String> = top
            .from_instance_output
            .iter()
            .map(|(instance, port, net)| format!("{} ({net})", instance_port(instance, port)))
            .collect();
        parts.push(format!("from another instance: {}", reads.join(", ")));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!(
            "multi-module: instance inputs read directly — {}",
            parts.join("; ")
        ))
    }
}

/// Realise one per-module CTXDSL (with inline valuations) into its `Clts`.
/// The BTOR2 adapter emits a single automaton per module; we take it.
fn realize_module_clts(ctxdsl: &str) -> Result<Clts<DefaultStateIdx, DefaultLabelIdx>, String> {
    let doc = crate::context_dsl::parser::parse(ctxdsl).map_err(|e| format!("parse: {e}"))?;
    let realized =
        crate::context_dsl::realize::realize(&doc, &[]).map_err(|e| format!("realize: {e}"))?;
    let name = realized
        .context
        .clts_names()
        .into_iter()
        .next()
        .ok_or_else(|| "no automaton in per-module ctxdsl".to_string())?;
    realized
        .context
        .clts(&name)
        .cloned()
        .ok_or_else(|| format!("automaton '{name}' missing after realise"))
}

/// R-MM-5a / CTXDSL Phase 1b — Serialise a `Clts` to CTXDSL by building a
/// single-automaton [`crate::adapter::ir::AdapterIR`] and reusing the
/// IR→CTXDSL emitter.
///
/// This is what lets a composed multi-module KMTS re-enter the standard
/// parse→realise→evaluate verify pipeline: the pipeline rebuilds the
/// predicate `Environment` from the inline state valuations, so no bespoke
/// direct-evaluation path is needed. The composed design becomes a
/// first-class, inspectable CTXDSL artifact.
///
/// The implementation moved to the frontend-neutral
/// [`crate::adapter::clts_to_ir`] module (CTXDSL Phase 1b) so the
/// predicate-cube / CEGAR path can reuse it. It now also carries each
/// state's 3-valued (Kleene) labels as `predicates_3v { … }` blocks — the
/// gap the prior multi-module note ("3-valued predicate labellings have no
/// CTXDSL syntax") flagged, now closed by Phase 1a (grammar) + 1b (emit).
/// Re-exported here for the existing R-MM multi-module callers.
pub use crate::adapter::clts_to_ir::clts_to_ctxdsl;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clts::{
        Clts, DefaultLabelIdx, DefaultStateIdx, LabelControllability, TransitionModality,
    };

    /// Helper: alphabet (label payload symbols) of a CLTS.
    fn alphabet(clts: &Clts<DefaultStateIdx, DefaultLabelIdx>) -> Vec<String> {
        clts.alphabet()
    }

    #[test]
    fn reader_input_ports_are_relabelled_to_net_names() {
        // A consumer-like instance reading port `push` (value-encoded
        // labels push_0 / push_1) connected to net `valid`.
        let mut b = Clts::builder();
        let s0 = b.state_with_name("s0".into()).unwrap();
        let s1 = b.state_with_name("s1".into()).unwrap();
        b.initial_state_id(s0);
        let push0 = b.labels().intern(["push_0"]).unwrap();
        let push1 = b.labels().intern(["push_1"]).unwrap();
        b.transition_ids(s0, &[push0], s0);
        b.transition_ids(s0, &[push1], s1);
        let clts = b.build().unwrap();

        let mut readers = HashMap::new();
        readers.insert("push".to_string(), "valid".to_string());
        let out =
            prepare_instance_for_composition(&clts, &readers, &HashMap::new(), "u_buffer").unwrap();

        let alpha = alphabet(&out);
        assert!(alpha.contains(&"valid_0".to_string()), "push_0 → valid_0");
        assert!(alpha.contains(&"valid_1".to_string()), "push_1 → valid_1");
        assert!(
            !alpha.contains(&"push_0".to_string()),
            "old reader label gone"
        );
    }

    #[test]
    fn driver_output_synthesises_net_label_from_valuation() {
        // A producer-like instance driving output `valid` (net `valid`).
        // s0: valid=F → leaving transitions carry valid_0; s1: valid=T →
        // valid_1. The free input `enable` is instance-namespaced.
        let mut b = Clts::builder();
        let s0 = b.state_with_name("s0".into()).unwrap();
        let s1 = b.state_with_name("s1".into()).unwrap();
        b.initial_state_id(s0);
        let en0 = b.labels().intern(["enable_0"]).unwrap();
        let en1 = b.labels().intern(["enable_1"]).unwrap();
        b.transition_ids(s0, &[en1], s1); // from s0 (valid=F)
        b.transition_ids(s1, &[en0], s0); // from s1 (valid=T)
        let mut v0 = std::collections::BTreeMap::new();
        v0.insert("valid".to_string(), "F".to_string());
        b.with_valuation_for_state(s0, v0);
        let mut v1 = std::collections::BTreeMap::new();
        v1.insert("valid".to_string(), "T".to_string());
        b.with_valuation_for_state(s1, v1);
        let clts = b.build().unwrap();

        let mut drivers = HashMap::new();
        drivers.insert("valid".to_string(), "valid".to_string());
        let out = prepare_instance_for_composition(&clts, &HashMap::new(), &drivers, "u_producer")
            .unwrap();

        // The transition from s0 (valid=F) carries valid_0; from s1, valid_1.
        let s0n = out.state_id("s0").unwrap();
        let s1n = out.state_id("s1").unwrap();
        let labels_of = |st| {
            out.outgoing(st)
                .iter()
                .flat_map(|t| t.labels())
                .filter_map(|&l| out.label_payload(l))
                .flatten()
                .cloned()
                .collect::<Vec<String>>()
        };
        let from_s0 = labels_of(s0n);
        assert!(
            from_s0.contains(&"valid_0".to_string()),
            "s0 drives valid_0"
        );
        assert!(
            from_s0.contains(&"u_producer__enable_1".to_string()),
            "free input enable is instance-namespaced"
        );
        let from_s1 = labels_of(s1n);
        assert!(
            from_s1.contains(&"valid_1".to_string()),
            "s1 drives valid_1"
        );
    }

    #[test]
    fn driver_net_value_surfaced_under_bare_net_name() {
        // R-MM-7: a driver's output value is surfaced BOTH instance-qualified
        // (`u_p__valid`) AND under the bare connected-NET name — using the net
        // name (`handshake`), not the port name (`valid`) — so a composed
        // property can reference the shared net directly.
        let mut b = Clts::builder();
        let s0 = b.state_with_name("s0".into()).unwrap();
        let s1 = b.state_with_name("s1".into()).unwrap();
        b.initial_state_id(s0);
        let step = b.labels().intern(["step"]).unwrap();
        b.transition_ids(s0, &[step], s1);
        b.transition_ids(s1, &[step], s0);
        let mut v0 = std::collections::BTreeMap::new();
        v0.insert("valid".to_string(), "F".to_string());
        b.with_valuation_for_state(s0, v0);
        let mut v1 = std::collections::BTreeMap::new();
        v1.insert("valid".to_string(), "T".to_string());
        b.with_valuation_for_state(s1, v1);
        let clts = b.build().unwrap();

        let mut drivers = HashMap::new();
        drivers.insert("valid".to_string(), "handshake".to_string());
        let out =
            prepare_instance_for_composition(&clts, &HashMap::new(), &drivers, "u_p").unwrap();

        let s1n = out.state_id("s1").unwrap();
        let v = out.state_valuation(s1n).unwrap();
        assert_eq!(
            v.get("u_p__valid").map(String::as_str),
            Some("1"),
            "instance-qualified valuation retained"
        );
        assert_eq!(
            v.get("handshake").map(String::as_str),
            Some("1"),
            "bare NET name surfaced (net `handshake`, not port `valid`)"
        );
        let s0n = out.state_id("s0").unwrap();
        let v0 = out.state_valuation(s0n).unwrap();
        assert_eq!(
            v0.get("handshake").map(String::as_str),
            Some("0"),
            "bare net value tracks the driver's state"
        );
    }

    #[test]
    fn step_label_is_kept_verbatim() {
        let mut b = Clts::builder();
        let s0 = b.state_with_name("s0".into()).unwrap();
        b.initial_state_id(s0);
        let step = b.labels().intern(["step"]).unwrap();
        b.set_label_controllability(step, LabelControllability::Uncontrollable);
        b.transition_ids(s0, &[step], s0);
        let clts = b.build().unwrap();

        let out = prepare_instance_for_composition(&clts, &HashMap::new(), &HashMap::new(), "u_x")
            .unwrap();
        assert!(
            alphabet(&out).contains(&"step".to_string()),
            "step kept verbatim"
        );
    }

    #[test]
    fn modality_and_predicates_are_preserved() {
        use crate::clts::Tristate;
        let mut b = Clts::builder();
        let s0 = b.state_with_name("s0".into()).unwrap();
        let s1 = b.state_with_name("s1".into()).unwrap();
        b.initial_state_id(s0);
        let lab = b.labels().intern(["enable_1"]).unwrap();
        b.transition_ids_with_modality(s0, &[lab], s1, TransitionModality::MayOnly);
        b.with_3valued_predicate(s1, "ready", Tristate::KleeneBot);
        let clts = b.build().unwrap();

        let out = prepare_instance_for_composition(&clts, &HashMap::new(), &HashMap::new(), "u_x")
            .unwrap();
        let s0n = out.state_id("s0").unwrap();
        let modality = out.outgoing(s0n)[0].modality().clone();
        assert_eq!(modality, TransitionModality::MayOnly, "modality preserved");
        let s1n = out.state_id("s1").unwrap();
        assert_eq!(
            out.state_3valued_predicate(s1n, "u_x__ready"),
            Some(Tristate::KleeneBot),
            "3-valued predicate preserved + instance-qualified"
        );
    }

    #[test]
    fn valuations_are_normalised_to_numeric_and_qualified() {
        // R-MM-5b — a 1-bit output surfaced as T/F plus a numeric register;
        // after prepare, the composed product must be all-numeric (T→1, F→0)
        // and instance-qualified so the verify pipeline's `abstract_states`
        // channel (gated on every valuation parsing as i64) binds composed
        // property atoms like `u_c__state == k`.
        let mut b = Clts::builder();
        let s0 = b.state_with_name("s0".into()).unwrap();
        b.initial_state_id(s0);
        let step = b.labels().intern(["step"]).unwrap();
        b.transition_ids(s0, &[step], s0);
        let mut v = std::collections::BTreeMap::new();
        v.insert("state".to_string(), "2".to_string());
        v.insert("valid".to_string(), "T".to_string());
        b.with_valuation_for_state(s0, v);
        let clts = b.build().unwrap();

        let out = prepare_instance_for_composition(&clts, &HashMap::new(), &HashMap::new(), "u_c")
            .unwrap();
        let s0n = out.state_id("s0").unwrap();
        let val = out.state_valuation(s0n).expect("valuation");
        assert_eq!(
            val.get("u_c__state").map(String::as_str),
            Some("2"),
            "numeric register stays numeric + instance-qualified"
        );
        assert_eq!(
            val.get("u_c__valid").map(String::as_str),
            Some("1"),
            "1-bit T → 1 (numeric) + instance-qualified"
        );
        assert!(
            val.values().all(|s| s.parse::<i64>().is_ok()),
            "all valuation values are numeric (the verify-pipeline gate); got {val:?}"
        );
    }

    #[test]
    fn qualified_numeric_atom_resolves_through_verify_pipeline() {
        // R-MM-5b — the open risk, closed in isolation (no yosys): a composed
        // product with instance-qualified valuations re-enters the verify
        // pipeline (prepare → clts_to_ctxdsl → parse → realise →
        // environment_for → evaluate) and a property atom `u_c__state == 2`
        // binds to the actual value at every state — proving multi-module
        // composed properties resolve.
        use crate::mu_calculus::evaluator::{EvaluationOptions, evaluate_with_options};

        // Consumer-like instance: idle(state=0,valid=F) --step--> busy(state=2,
        // valid=T), busy self-loops (a sink).
        let mut b = Clts::builder();
        let idle = b.state_with_name("idle".into()).unwrap();
        let busy = b.state_with_name("busy".into()).unwrap();
        b.initial_state_id(idle);
        let step = b.labels().intern(["step"]).unwrap();
        b.transition_ids(idle, &[step], busy);
        b.transition_ids(busy, &[step], busy);
        let mut vi = std::collections::BTreeMap::new();
        vi.insert("state".to_string(), "0".to_string());
        vi.insert("valid".to_string(), "F".to_string());
        b.with_valuation_for_state(idle, vi);
        let mut vb = std::collections::BTreeMap::new();
        vb.insert("state".to_string(), "2".to_string());
        vb.insert("valid".to_string(), "T".to_string());
        b.with_valuation_for_state(busy, vb);
        let clts = b.build().unwrap();

        // Prepare (normalises + qualifies), round-trip to CTXDSL, realise.
        let prepared =
            prepare_instance_for_composition(&clts, &HashMap::new(), &HashMap::new(), "u_c")
                .unwrap();
        let ctxdsl = clts_to_ctxdsl(&prepared, "system", "mm_system").unwrap();
        let doc = crate::context_dsl::parser::parse(&ctxdsl).expect("parse emitted ctxdsl");
        let realized =
            crate::context_dsl::realize::realize(&doc, &[]).expect("realise emitted ctxdsl");
        let name = realized.context.clts_names().into_iter().next().unwrap();
        let composed = realized.context.clts(&name).unwrap();
        let env = realized.environment_for(&name);
        let opts = EvaluationOptions::default();

        let holds_at_initial = |formula_src: &str| -> bool {
            let formula = crate::mu_calculus::parser::parse(formula_src).expect("parse formula");
            let result = evaluate_with_options(&formula, composed, &env, &opts).expect("evaluate");
            composed
                .initial_states()
                .iter()
                .all(|sid| result.get(sid.index()).map(|b| *b).unwrap_or(false))
        };

        // "state==2 is reachable" — TRUE (idle --step--> busy, where state==2).
        assert!(
            holds_at_initial("mu X. ((u_c__state == 2) || (<> X))"),
            "reachability binds the qualified atom u_c__state == 2"
        );
        // "never state==2" (safety) — FALSE (busy with state==2 is reachable).
        // Confirms the atom resolves to a non-vacuous bitset, not the
        // empty-bitset under-approximation a missing predicate would give.
        assert!(
            !holds_at_initial("nu X. ((!(u_c__state == 2)) && ([] X))"),
            "safety fails because state==2 is reachable (atom is non-vacuous)"
        );
    }

    /// A yosys WITH `read_slang` (the slang-only lift, 2026-11-04): a brew 0.59 skips.
    fn yosys_available() -> bool {
        super::super::yosys_can_read_slang()
    }

    /// R-MM-4d — end-to-end: compose `producer_consumer_top` (producer ⊗
    /// bounded_buffer ⊗ consumer) through the real yosys pipeline into one
    /// KMTS. Validates the whole driver: lift → surface net-driving outputs
    /// → prepare each instance → synchronous fold-compose. Structural
    /// assertions (no property eval): the shared-net rendezvous labels
    /// survived and the synchronisation pruned the naive product.
    #[test]
    fn compose_sv_multi_module_producer_consumer_top() {
        if !yosys_available() {
            eprintln!("skip: yosys not installed");
            return;
        }
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/systemverilog");
        let read = |f: &str| std::fs::read_to_string(dir.join(f));
        let (top, producer, consumer, buffer) = match (
            read("multi_producer_consumer_top.sv"),
            read("multi_producer.sv"),
            read("multi_consumer.sv"),
            read("bounded_buffer.sv"),
        ) {
            (Ok(t), Ok(p), Ok(c), Ok(b)) => (t, p, c, b),
            _ => {
                eprintln!("skip: multi-module fixtures not found");
                return;
            }
        };
        let yopts = YosysOptions {
            top: Some("producer_consumer_top".into()),
            per_module_btor: true,
            additional_sources: vec![
                ("multi_producer.sv".into(), producer),
                ("multi_consumer.sv".into(), consumer),
                ("bounded_buffer.sv".into(), buffer),
            ],
            ..Default::default()
        };

        // The design's reset, declared (mununu#1349: nothing is taken from the name `rst`).
        // Undeclared, every register starts at any value and the product is not the one
        // the bound below is about.
        let options = AdapterOptions {
            resets: vec![("rst".to_string(), 0)],
            ..Default::default()
        };
        let comp =
            compose_sv_multi_module(&top, &options, &yopts).expect("multi-module composition");

        // All three instances folded in.
        assert_eq!(comp.instances.len(), 3, "producer + buffer + consumer");

        let composed = &comp.composed;
        assert!(composed.state_count() > 1, "non-trivial product");

        // The shared-net `valid` rendezvous labels survived into the product
        // (proves the driver synthesised driver labels + relabelled readers).
        let alpha = composed.alphabet();
        assert!(
            alpha.iter().any(|l| l == "valid_0") && alpha.iter().any(|l| l == "valid_1"),
            "shared-net rendezvous labels present; got {alpha:?}"
        );

        // Synchronisation + reachability pruned the naive product. Each
        // module has at most 4 register-states, so a free product would be
        // up to 4×4×4 = 64; the rendezvous on `valid` constrains it.
        assert!(
            composed.state_count() < 64,
            "rendezvous + reachability pruned the product; got {}",
            composed.state_count()
        );

        // Composed states carry instance-qualified valuations (so a property
        // can reference each module's register unambiguously).
        let has_qualified = composed.states().any(|s| {
            composed
                .state_valuation(s)
                .is_some_and(|v| v.keys().any(|k| k.starts_with("u_producer__")))
        });
        assert!(
            has_qualified,
            "instance-qualified valuations present on the product"
        );
    }

    /// R-MM-7 — the bare shared-net valuation re-enters the verify pipeline:
    /// the composed `producer_consumer_top` carries `valid` (the net name,
    /// un-qualified) and a property referencing the net directly (`valid == 1`)
    /// binds non-vacuously through clts_to_ctxdsl → parse → realise → evaluate.
    #[test]
    fn bare_net_value_resolves_in_composed_property() {
        use crate::mu_calculus::evaluator::{EvaluationOptions, evaluate_with_options};
        let Some(comp) = compose_producer_consumer() else {
            eprintln!("skip: yosys / fixtures unavailable");
            return;
        };
        // The product carries the bare shared-net valuation `valid` (R-MM-7),
        // not only `u_producer__valid`.
        let has_bare_valid = comp.composed.states().any(|s| {
            comp.composed
                .state_valuation(s)
                .is_some_and(|v| v.contains_key("valid"))
        });
        assert!(
            has_bare_valid,
            "bare net `valid` valuation surfaced on the composed product"
        );

        let ctxdsl = clts_to_ctxdsl(&comp.composed, "system", "mm_system").unwrap();
        let doc = crate::context_dsl::parser::parse(&ctxdsl).unwrap();
        let realized = crate::context_dsl::realize::realize(&doc, &[]).unwrap();
        let name = realized.context.clts_names().into_iter().next().unwrap();
        let composed = realized.context.clts(&name).unwrap();
        let env = realized.environment_for(&name);
        let f = crate::mu_calculus::parser::parse("valid == 1").unwrap();
        let result =
            evaluate_with_options(&f, composed, &env, &EvaluationOptions::default()).unwrap();
        let sat = (0..composed.state_count())
            .filter(|i| result.get(*i).map(|b| *b).unwrap_or(false))
            .count();
        assert!(
            sat > 0 && sat < composed.state_count(),
            "bare-net atom `valid == 1` binds non-vacuously: {sat}/{}",
            composed.state_count()
        );
    }

    /// Compose `producer_consumer_top` via the real yosys pipeline, or
    /// `None` when yosys / the fixtures are unavailable (test skip).
    fn compose_producer_consumer() -> Option<MultiModuleComposition> {
        if !yosys_available() {
            return None;
        }
        let dir =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/systemverilog");
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).ok();
        let top = read("multi_producer_consumer_top.sv")?;
        let producer = read("multi_producer.sv")?;
        let consumer = read("multi_consumer.sv")?;
        let buffer = read("bounded_buffer.sv")?;
        let yopts = YosysOptions {
            top: Some("producer_consumer_top".into()),
            per_module_btor: true,
            additional_sources: vec![
                ("multi_producer.sv".into(), producer),
                ("multi_consumer.sv".into(), consumer),
                ("bounded_buffer.sv".into(), buffer),
            ],
            ..Default::default()
        };
        compose_sv_multi_module(&top, &AdapterOptions::default(), &yopts).ok()
    }

    /// R-MM-5a — the composed KMTS round-trips through CTXDSL: emit it, then
    /// re-parse + realise, and confirm the structure (state count, the
    /// shared-net rendezvous label, instance-qualified valuations) survives.
    /// This is what makes the composed design re-enter the verify pipeline.
    #[test]
    fn clts_to_ctxdsl_round_trips_composed_design() {
        let Some(comp) = compose_producer_consumer() else {
            eprintln!("skip: yosys / fixtures unavailable");
            return;
        };
        let ctxdsl = clts_to_ctxdsl(&comp.composed, "system", "mm_system").expect("emit ctxdsl");

        // Re-parse + realise the emitted CTXDSL — proves it is valid, and
        // recovers an equivalent Clts via the standard pipeline.
        let doc = crate::context_dsl::parser::parse(&ctxdsl).expect("re-parse emitted ctxdsl");
        let realized =
            crate::context_dsl::realize::realize(&doc, &[]).expect("re-realise emitted ctxdsl");
        let name = realized
            .context
            .clts_names()
            .into_iter()
            .next()
            .expect("one automaton");
        let recovered = realized.context.clts(&name).expect("recovered clts");

        assert_eq!(
            recovered.state_count(),
            comp.composed.state_count(),
            "state count survives the CTXDSL round-trip"
        );
        let alpha = recovered.alphabet();
        assert!(
            alpha.iter().any(|l| l == "valid_0") && alpha.iter().any(|l| l == "valid_1"),
            "shared-net rendezvous labels survive the round-trip; got {alpha:?}"
        );
        // Instance-qualified valuations survive (so a composed property can
        // reference each module's signals after the round-trip).
        let has_qualified = recovered.states().any(|s| {
            recovered
                .state_valuation(s)
                .is_some_and(|v| v.keys().any(|k| k.starts_with("u_producer__")))
        });
        assert!(
            has_qualified,
            "instance-qualified valuations survive the round-trip"
        );
    }

    /// mununu#1249 — a shell for the test: two states, `o = 0` driving `u_b__d = F` and
    /// `o = 1` driving `u_b__d = T`; `go` takes it from the first to the second; it reads `u_a`'s
    /// output as the everted input `u_a__q`.
    fn shell() -> Clts<DefaultStateIdx, DefaultLabelIdx> {
        let mut b = Clts::builder();
        let s0 = b.state_with_name("s0".into()).unwrap();
        let s1 = b.state_with_name("s1".into()).unwrap();
        b.initial_state_id(s0);
        let go0 = b.labels().intern(["go_0"]).unwrap();
        let go1 = b.labels().intern(["go_1"]).unwrap();
        let a1 = b.labels().intern(["u_a__q_1"]).unwrap();
        b.transition_ids(s0, &[go0, a1], s0);
        b.transition_ids(s0, &[go1, a1], s1);
        b.transition_ids(s1, &[go0, a1], s1);
        b.transition_ids(s1, &[go1, a1], s1);
        // The shell's valuation as the lift gives it: its register, its driven output, and
        // its inputs in the state (the top's `go`, the everted `u_a__q`).
        let val = |o: &str, d: &str| {
            std::collections::BTreeMap::from([
                ("o".to_string(), o.to_string()),
                ("u_b__d".to_string(), d.to_string()),
                ("go".to_string(), "0".to_string()),
                ("u_a__q".to_string(), "1".to_string()),
            ])
        };
        b.with_valuation_for_state(s0, val("0", "F"));
        b.with_valuation_for_state(s1, val("1", "T"));
        b.build().unwrap()
    }

    /// The shell's reader and driver maps for [`shell`].
    fn shell_maps() -> (HashMap<String, String>, HashMap<String, String>) {
        let readers = HashMap::from([
            ("go".to_string(), "go".to_string()),
            ("u_a__q".to_string(), "a".to_string()),
        ]);
        let drivers = HashMap::from([("u_b__d".to_string(), "u_b__d".to_string())]);
        (readers, drivers)
    }

    /// mununu#1249 — the shell's own names stay bare (no `top__`), its read of an instance output
    /// becomes the net's label, the top's input keeps its name, and each state's driven output
    /// is a label on every step out of it. The shell's valuation keeps the top's own signals
    /// (`o`, `go`) and drops its copies of the instances' ports (`u_a__q`, `u_b__d`): those are
    /// the instances' own valuations in the product, and a copy a step behind would take their
    /// place in the merge.
    #[test]
    fn x1249_the_top_shell_keeps_the_top_s_names_and_drives_the_everted_ports() {
        let (readers, drivers) = shell_maps();
        let out =
            prepare_component_for_composition(&shell(), &readers, &drivers, ComponentNaming::Top)
                .unwrap();
        let alpha = alphabet(&out);
        for label in ["go_0", "go_1", "a_1", "u_b__d_0", "u_b__d_1"] {
            assert!(alpha.contains(&label.to_string()), "{label} in {alpha:?}");
        }
        assert!(
            alpha
                .iter()
                .all(|l| !l.contains("top__") && !l.starts_with("u_a__q")),
            "{alpha:?}"
        );
        let s0 = out.states().next().unwrap();
        let valuation = out.state_valuation(s0).expect("a valuation");
        assert_eq!(
            valuation.get("o").map(String::as_str),
            Some("0"),
            "{valuation:?}"
        );
        assert_eq!(
            valuation.get("go").map(String::as_str),
            Some("0"),
            "the top's input, kept: {valuation:?}"
        );
        assert_eq!(
            valuation.keys().collect::<Vec<_>>(),
            ["go", "o"],
            "no copy of an instance's port, nothing under `top__`: {valuation:?}"
        );
        // The same component as an instance carries the prefix.
        let as_instance =
            prepare_instance_for_composition(&shell(), &readers, &drivers, "u_t").unwrap();
        let s0 = as_instance.states().next().unwrap();
        assert!(
            as_instance
                .state_valuation(s0)
                .unwrap()
                .contains_key("u_t__o")
        );
    }

    /// mununu#1249 — a product state with no step is a split variant no partner offers: it is
    /// removed, with the states whose every step leads to one, and an initial one stops being
    /// initial; the live states keep their labels, valuations and predicates.
    #[test]
    fn x1249_a_dead_variant_of_the_product_is_removed_with_what_only_leads_to_it() {
        let mut b = Clts::builder();
        let live0 = b.state_with_name("live0".into()).unwrap();
        let dead_init = b.state_with_name("dead_init".into()).unwrap();
        let live1 = b.state_with_name("live1".into()).unwrap();
        let only_to_dead = b.state_with_name("only_to_dead".into()).unwrap();
        let dead = b.state_with_name("dead".into()).unwrap();
        b.initial_state_id(live0);
        b.initial_state_id(dead_init);
        let x = b.labels().intern(["x_1"]).unwrap();
        b.set_label_controllability(x, LabelControllability::Uncontrollable);
        let y = b.labels().intern(["y_0"]).unwrap();
        b.transition_ids(live0, &[x], live1);
        b.transition_ids(live0, &[x], dead);
        b.transition_ids(live0, &[y], only_to_dead);
        b.transition_ids(live1, &[x, y], live0);
        b.transition_ids(only_to_dead, &[y], dead);
        b.with_valuation_for_state(
            live1,
            std::collections::BTreeMap::from([("q".to_string(), "1".to_string())]),
        );
        let product = b.build().unwrap();

        let (pruned, removed) = prune_dead_states(&product).unwrap();
        assert_eq!(removed, 3);
        let names: Vec<&str> = pruned
            .states()
            .filter_map(|s| pruned.state_name(s))
            .collect();
        assert_eq!(names, ["live0", "live1"]);
        assert_eq!(
            pruned.initial_states().len(),
            1,
            "the dead initial state is gone"
        );
        assert_eq!(
            pruned
                .states()
                .map(|s| pruned.outgoing(s).len())
                .sum::<usize>(),
            2,
            "the steps into dead states are gone with them"
        );
        let l1 = pruned
            .states()
            .find(|&s| pruned.state_name(s) == Some("live1"))
            .unwrap();
        assert_eq!(
            pruned.state_valuation(l1).and_then(|v| v.get("q").cloned()),
            Some("1".to_string())
        );
        let l0 = pruned
            .states()
            .find(|&s| pruned.state_name(s) == Some("live0"))
            .unwrap();
        let xid = pruned
            .outgoing(l0)
            .iter()
            .flat_map(|t| t.labels().iter().copied())
            .find(|&id| {
                pruned
                    .label_payload(id)
                    .is_some_and(|p| p.first().map(String::as_str) == Some("x_1"))
            })
            .expect("x_1 kept");
        assert_eq!(
            pruned.label_controllability(xid),
            Some(LabelControllability::Uncontrollable)
        );
        // Nothing dead: the same model comes back.
        let (again, removed) = prune_dead_states(&pruned).unwrap();
        assert_eq!((again.states().count(), removed), (2, 0));

        // What the removal means: nothing to say for none; a note with the count; a refusal
        // naming the constrained component, with the flattened lift as the fix.
        assert_eq!(dead_states_removed(0, &["m".to_string()]).unwrap(), None);
        let note = dead_states_removed(3, &[]).unwrap().expect("a note");
        assert!(note.starts_with("multi-module: 3 state(s)"), "{note}");
        let err = dead_states_removed(1, &["`child` (a `constraint` line)".to_string()])
            .expect_err("refused");
        assert_eq!(err.kind, AdapterErrorKind::UnsupportedConstruct);
        assert!(
            err.message.contains("`child` (a `constraint` line)")
                && err.message.contains("multi_module = false"),
            "{}",
            err.message
        );
        // The sidecar's `inputs[]` narrow a domain: one entry naming the inputs; none without.
        let narrowed = narrowed_inputs(&AdapterOptions {
            sidecar_json: Some(
                r#"{"module":"child","inputs":[{"name":"d","abstraction":"boolean"},{"name":"en","abstraction":"ignored"}]}"#
                    .to_string(),
            ),
            ..AdapterOptions::default()
        });
        assert_eq!(narrowed.len(), 1, "{narrowed:?}");
        assert!(
            narrowed[0].contains("`d`, `en`") && narrowed[0].contains("inputs[]"),
            "{narrowed:?}"
        );
        assert!(narrowed_inputs(&AdapterOptions::default()).is_empty());
        assert!(
            narrowed_inputs(&AdapterOptions {
                sidecar_json: Some(r#"{"module":"child","signals":[{"name":"q"}]}"#.to_string()),
                ..AdapterOptions::default()
            })
            .is_empty()
        );
    }

    /// mununu#1249 — a component's warnings reach the notes under its name; the two the
    /// composition cannot carry — a surfaced port wider than one bit, a split cut at the cap —
    /// are refusals naming the component and the flattened lift.
    #[test]
    fn x1249_a_component_s_warnings_are_notes_and_two_of_them_refusals() {
        use crate::adapter::{AdapterWarning, WarningKind};
        let warn = |message: &str| AdapterWarning {
            kind: WarningKind::ApproximateTranslation,
            message: message.to_string(),
            location: None,
        };
        let mut notes = Vec::new();
        carry_component_warnings("child", &[warn("1 x constant read as free")], &mut notes)
            .unwrap();
        assert_eq!(notes, ["multi-module: `child`: 1 x constant read as free"]);
        for refused in [
            format!("surfaced output `cnt` is 2 bits wide and {SURFACED_OUTPUT_ONE_BIT}"),
            format!("9 property-referenced combinational signals {COMB_SPLIT_TRUNCATED} (8)"),
        ] {
            let err = carry_component_warnings(TOP_SHELL_COMPONENT, &[warn(&refused)], &mut notes)
                .expect_err("refused");
            assert_eq!(err.kind, AdapterErrorKind::UnsupportedConstruct);
            assert!(
                err.message.contains(TOP_SHELL_COMPONENT)
                    && err.message.contains(&refused)
                    && err.message.contains("multi_module = false"),
                "{}",
                err.message
            );
        }
        assert_eq!(notes.len(), 1, "a refusal adds no note");
    }

    /// mununu#1249 — an instance input the top's logic feeds meets the shell on the everted net:
    /// `u_b` reads `d` as `u_b__d`, so the product takes `u_b` to 1 only after the shell's `o`
    /// is 1. Three product states, not the four a free `d` would give.
    #[test]
    fn x1249_a_shell_driven_input_meets_the_instance_on_the_everted_net() {
        let (readers, drivers) = shell_maps();
        let shell =
            prepare_component_for_composition(&shell(), &readers, &drivers, ComponentNaming::Top)
                .unwrap();
        let mut b = Clts::builder();
        let t0 = b.state_with_name("t0".into()).unwrap();
        let t1 = b.state_with_name("t1".into()).unwrap();
        b.initial_state_id(t0);
        let d0 = b.labels().intern(["d_0"]).unwrap();
        let d1 = b.labels().intern(["d_1"]).unwrap();
        // An input of the design is uncontrollable, as the lift marks it; the shell's
        // driver label on the other side is the controllable one.
        b.set_label_controllability(d0, LabelControllability::Uncontrollable);
        b.set_label_controllability(d1, LabelControllability::Uncontrollable);
        b.transition_ids(t0, &[d0], t0);
        b.transition_ids(t0, &[d1], t1);
        b.transition_ids(t1, &[d0], t0);
        b.transition_ids(t1, &[d1], t1);
        let u_b = b.build().unwrap();
        let u_b_readers = HashMap::from([("d".to_string(), "u_b__d".to_string())]);
        let u_b =
            prepare_instance_for_composition(&u_b, &u_b_readers, &HashMap::new(), "u_b").unwrap();
        let product = compose(
            &shell,
            &u_b,
            &CompositionOptions::new(CompositionSemantics::Synchronous),
        )
        .unwrap();
        assert_eq!(product.states().count(), 3, "{:?}", product.alphabet());
        // The control: an instance `u_x` whose `d` the shell does not feed (its free label is
        // `u_x__d_<v>`, no net of the shell's), every pair is reachable.
        let free = prepare_instance_for_composition(
            &{
                let mut b = Clts::builder();
                let t0 = b.state_with_name("t0".into()).unwrap();
                let t1 = b.state_with_name("t1".into()).unwrap();
                b.initial_state_id(t0);
                let d0 = b.labels().intern(["d_0"]).unwrap();
                let d1 = b.labels().intern(["d_1"]).unwrap();
                // An input of the design is uncontrollable, as the lift marks it; the shell's
                // driver label on the other side is the controllable one.
                b.set_label_controllability(d0, LabelControllability::Uncontrollable);
                b.set_label_controllability(d1, LabelControllability::Uncontrollable);
                b.transition_ids(t0, &[d0], t0);
                b.transition_ids(t0, &[d1], t1);
                b.transition_ids(t1, &[d0], t0);
                b.transition_ids(t1, &[d1], t1);
                b.build().unwrap()
            },
            &HashMap::new(),
            &HashMap::new(),
            "u_x",
        )
        .unwrap();
        let product = compose(
            &shell,
            &free,
            &CompositionOptions::new(CompositionSemantics::Synchronous),
        )
        .unwrap();
        assert_eq!(product.states().count(), 4);
    }
}
