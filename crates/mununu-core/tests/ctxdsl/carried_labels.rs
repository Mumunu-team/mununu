//! The maintainer's ruling of 2026-12-31 — an automaton's own `alphabet { label x; }` block: the
//! automaton CARRIES the label. It is in its alphabet whether or not a transition uses it, and
//! the automaton does not classify it: in a composition the class is the one the other members
//! give it.
//!
//! What varies: how the partner of the plant holds the plant's labels (carried and on no
//! transition; carried and on a transition; on a transition and not listed, the reading of
//! mununu#592; listed in the alphabet AND claimed) × the plant's class for the label
//! (controllable, the environment's) × the number of members × the realization path (direct,
//! unrolled over a variable).

use mununu_core::clts::{Clts, DefaultLabelIdx, DefaultStateIdx};
use mununu_core::context_dsl::{self, RealizedContext, realize::realize};

fn realized(src: &str) -> RealizedContext {
    let doc = context_dsl::parse(src).unwrap_or_else(|e| panic!("{e:?}\n{src}"));
    realize(&doc, &[]).unwrap_or_else(|e| panic!("{e:?}\n{src}"))
}

/// The class of the symbol `name` in `clts`: `c`ontrollable, `u`ncontrollable, `i`nternal, or
/// `-` when it is not in the alphabet.
fn class(clts: &Clts<DefaultStateIdx, DefaultLabelIdx>, name: &str) -> char {
    let holds = |ids: &std::collections::HashSet<_>| {
        ids.iter().any(|id| {
            clts.label_payload(*id)
                .is_some_and(|payload| payload.iter().any(|symbol| symbol == name))
        })
    };
    if holds(clts.controllable_alphabet()) {
        'c'
    } else if holds(clts.internal_alphabet()) {
        'i'
    } else if holds(clts.uncontrollable_alphabet()) {
        'u'
    } else {
        '-'
    }
}

/// Whether some reachable step of `clts` carries the symbol `name`.
fn fires(clts: &Clts<DefaultStateIdx, DefaultLabelIdx>, name: &str) -> bool {
    clts.states().any(|s| {
        clts.outgoing(s).iter().any(|t| {
            t.labels().iter().any(|id| {
                clts.label_payload(*id)
                    .is_some_and(|payload| payload.iter().any(|symbol| symbol == name))
            })
        })
    })
}

/// The plant: `go` is the controller's, `tick` the environment's.
const PLANT: &str = "automaton P {
            controllable { label go; }
            states { state P0 initial; state P1; }
            transitions {
                transition P0 -> P1 on label go;
                transition P1 -> P0 on label tick;
            }
        }";

fn document(partner: &str, members: &str, extra: &str) -> String {
    format!(
        "context carried {{
            alphabet {{ label go; label tick; label other; }}
            automata {{
                {PLANT}
                {partner}
                {extra}
            }}
            composition {{ asynchronous sys {{ members [{members}]; }} }}
        }}"
    )
}

#[test]
fn a_label_in_an_automatons_alphabet_block_is_carried_without_a_class() {
    // (the partner `K`, `go` fires in the product, the class of `go` and of `tick` in the
    // product, a mununu#592 note is expected)
    let cases: [(&str, &str, bool, char, char, bool); 6] = [
        (
            "carried, on no transition: the partner blocks it",
            "automaton K {
                alphabet { label go; label tick; }
                states { state K0 initial; }
                transitions { transition K0 -> K0 on label tick; }
            }",
            false,
            'c',
            'u',
            false,
        ),
        (
            "carried, on a transition: taken together, the plant's class stands",
            "automaton K {
                alphabet { label go; label tick; }
                states { state K0 initial; }
                transitions {
                    transition K0 -> K0 on label go;
                    transition K0 -> K0 on label tick;
                }
            }",
            true,
            'c',
            'u',
            false,
        ),
        (
            "on a transition and not listed: the partner's step demotes it (mununu#592)",
            "automaton K {
                controllable { }
                states { state K0 initial; }
                transitions {
                    transition K0 -> K0 on label go;
                    transition K0 -> K0 on label tick;
                }
            }",
            true,
            'u',
            'u',
            true,
        ),
        (
            "carried over a variable (the unrolled path)",
            "automaton K {
                alphabet { label go; label tick; }
                variables { var n : i64 = 0; }
                states { state K0 initial; }
                transitions {
                    transition K0 -> K0 on label go guard n == 0 effects { n = 1; };
                    transition K0 -> K0 on label tick effects { n = 0; };
                }
            }",
            true,
            'c',
            'u',
            false,
        ),
        (
            "listed and hidden: the claim stands, and `go` is the plant's alone",
            "automaton K {
                alphabet { label other; }
                internal { label other; }
                states { state K0 initial; }
                transitions { transition K0 -> K0 on label other; }
            }",
            true,
            'c',
            'u',
            false,
        ),
        (
            "nothing carried: the plant alone",
            "automaton K {
                controllable { }
                states { state K0 initial; }
                transitions { transition K0 -> K0 on label other; }
            }",
            true,
            'c',
            'u',
            false,
        ),
    ];
    for (case, partner, go_fires, go, tick, demoted) in cases {
        let r = realized(&document(partner, "P, K", ""));
        let sys = r.context.clts("sys").expect("the composition");
        assert_eq!(fires(sys, "go"), go_fires, "{case}: `go` fires");
        assert_eq!(class(sys, "go"), go, "{case}: the class of `go`");
        assert_eq!(class(sys, "tick"), tick, "{case}: the class of `tick`");
        let notes: Vec<&String> = r
            .notes
            .iter()
            .filter(|n| n.contains("mununu#592"))
            .collect();
        assert_eq!(!notes.is_empty(), demoted, "{case}: {notes:?}");
        // The order of the members does not move a class.
        let swapped = realized(&document(partner, "K, P", ""));
        let sys = swapped.context.clts("sys").expect("the composition");
        assert_eq!(class(sys, "go"), go, "{case}: swapped");
        assert_eq!(class(sys, "tick"), tick, "{case}: swapped");
        assert_eq!(fires(sys, "go"), go_fires, "{case}: swapped");
    }
}

/// On its own an automaton decides nothing about a label it carries: the label is in its
/// alphabet and reads as the environment's.
#[test]
fn a_carried_label_is_in_the_alphabet_and_uncontrollable_on_its_own() {
    let r = realized(&document(
        "automaton K {
            alphabet { label go; label tick; }
            states { state K0 initial; }
            transitions { transition K0 -> K0 on label tick; }
        }",
        "P, K",
        "",
    ));
    let k = r.context.clts("K").expect("the automaton");
    assert_eq!((class(k, "go"), class(k, "tick")), ('u', 'u'));
    assert!(k.unclassified_symbols().contains("go") && k.unclassified_symbols().contains("tick"));
    assert_eq!(k.symbols_on_no_transition(), vec!["go".to_owned()]);
}

/// Three members: two that only carry a label leave it undecided (uncontrollable) until the
/// one that classifies it is folded in, whatever the order.
#[test]
fn a_label_two_members_carry_takes_the_class_of_the_third() {
    let carrier = |name: &str| {
        format!(
            "automaton {name} {{
                alphabet {{ label go; label tick; }}
                states {{ state {name}0 initial; }}
                transitions {{
                    transition {name}0 -> {name}0 on label go;
                    transition {name}0 -> {name}0 on label tick;
                }}
            }}"
        )
    };
    for members in ["K, L, P", "P, K, L", "K, P, L"] {
        let r = realized(&document(&carrier("K"), members, &carrier("L")));
        let sys = r.context.clts("sys").expect("the composition");
        assert_eq!(class(sys, "go"), 'c', "{members}");
        assert_eq!(class(sys, "tick"), 'u', "{members}");
        assert!(fires(sys, "go"), "{members}");
        assert!(
            !r.notes.iter().any(|n| n.contains("mununu#592")),
            "{members}: {:?}",
            r.notes
        );
    }
    // The two carriers alone: nobody decides `go`.
    let alone = format!(
        "context carried {{
            alphabet {{ label go; label tick; }}
            automata {{ {} {} }}
            composition {{ asynchronous sys {{ members [K, L]; }} }}
        }}",
        carrier("K"),
        carrier("L")
    );
    let r = realized(&alone);
    let sys = r.context.clts("sys").expect("the composition");
    assert_eq!((class(sys, "go"), class(sys, "tick")), ('u', 'u'));
}
