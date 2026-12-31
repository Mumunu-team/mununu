//! Controllability validation helpers for CLTS composition.
//!
//! This module centralises the logic that:
//! - validates mutual exclusivity of controllable/internal actions across CLTSs, and
//! - inspects composed transitions for uncontrollable labels.

use std::collections::{BTreeMap, HashSet};

use crate::clts::{
    Clts, CltsError, CltsResult, DefaultLabelIdx, DefaultStateIdx, LabelId, Transition,
};

/// How an automaton claims a label: it decides the label (controllable) or hides it (internal).
/// A label a member merely takes is uncontrollable there, and is no claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimClass {
    Controllable,
    Internal,
}

impl ClaimClass {
    fn word(self) -> &'static str {
        match self {
            ClaimClass::Controllable => "controllable",
            ClaimClass::Internal => "internal",
        }
    }
}

/// The automaton that claims a label, and how.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelClaim {
    pub owner: String,
    pub class: ClaimClass,
}

/// The labels a composition's members claim, by label name.
pub type LabelClaims = BTreeMap<String, LabelClaim>;

/// The labels `clts` claims: its controllable and its internal alphabet, under the name
/// `owner`.
pub fn label_claims(owner: &str, clts: &Clts<DefaultStateIdx, DefaultLabelIdx>) -> LabelClaims {
    let mut claims = LabelClaims::new();
    for (alphabet, class) in [
        (clts.controllable_alphabet(), ClaimClass::Controllable),
        (clts.internal_alphabet(), ClaimClass::Internal),
    ] {
        for name in ControllabilityChecker::collect_label_names(clts, alphabet) {
            claims.insert(
                name,
                LabelClaim {
                    owner: owner.to_string(),
                    class,
                },
            );
        }
    }
    claims
}

/// mununu#1354 — the rule of a composition's label classes, over ALL its members at once: a
/// label is controllable or internal in at most one member, and every other member takes it
/// as uncontrollable. A second claim is refused whatever its class: two controllable, two
/// internal, or one of each.
///
/// The pairwise check this replaces compared the two operands of each fold. A product does
/// not carry its members' claims (a label one member decides and another takes is
/// uncontrollable in the product, mununu#592; one a member hides stays internal), so whether
/// a second claim met the first depended on which pair was folded first — on the members'
/// order and, on the `verify` path, on their names. The claims are joined here before any
/// fold, so the answer is the same in every order; a composition used as a member brings the
/// claims of its own members.
///
/// Returns the joined claims (for a composition that is itself a member of another), or the
/// refusal naming every label claimed twice with both claimants.
pub fn join_label_claims(
    members: impl IntoIterator<Item = LabelClaims>,
) -> CltsResult<LabelClaims> {
    let mut joined = LabelClaims::new();
    let mut twice: BTreeMap<String, Vec<LabelClaim>> = BTreeMap::new();
    for claims in members {
        for (label, claim) in claims {
            match joined.get(&label) {
                None => {
                    joined.insert(label, claim);
                }
                // One automaton listed twice claims nothing twice.
                Some(first) if first.owner == claim.owner => {}
                Some(first) => {
                    let all = twice.entry(label).or_insert_with(|| vec![first.clone()]);
                    if !all.contains(&claim) {
                        all.push(claim);
                    }
                }
            }
        }
    }
    if twice.is_empty() {
        return Ok(joined);
    }
    let listed = twice
        .iter()
        .map(|(label, claims)| {
            let mut by: Vec<String> = claims
                .iter()
                .map(|c| format!("{} in `{}`", c.class.word(), c.owner))
                .collect();
            by.sort();
            format!("`{label}` ({})", by.join(", "))
        })
        .collect::<Vec<_>>()
        .join("; ");
    Err(CltsError::CompositionError(format!(
        "label(s) claimed by more than one automaton: {listed}. A label belongs to the one \
         automaton that decides it or hides it: keep it in that automaton's `controllable {{ … }}` \
         or `internal {{ … }}` block, and remove it from those blocks in every other member, \
         which then takes it as uncontrollable."
    )))
}

/// Helper for validating controllability constraints during composition.
#[derive(Debug, Default)]
pub(crate) struct ControllabilityChecker;

impl ControllabilityChecker {
    /// The rule of [`join_label_claims`] for the two operands of one [`super::compose`] call:
    /// a label is controllable or internal in at most one of them. A composition of more
    /// members joins the claims of all of them before it folds (CTXDSL realization), because
    /// a product does not carry its members' claims.
    pub(crate) fn validate_composition(
        left: &Clts<DefaultStateIdx, DefaultLabelIdx>,
        right: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    ) -> CltsResult<()> {
        join_label_claims([
            label_claims("the left operand", left),
            label_claims("the right operand", right),
        ])
        .map(|_| ())
    }

    /// Collects the concrete label names for all labels in `alphabet`.
    pub(crate) fn collect_label_names(
        clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
        alphabet: &HashSet<LabelId<DefaultLabelIdx>>,
    ) -> HashSet<String> {
        let mut names = HashSet::new();
        for &label_id in alphabet {
            if let Some(payload) = clts.label_payload(label_id) {
                for name in payload {
                    names.insert(name.clone());
                }
            }
        }
        names
    }

    /// Returns `true` if `transition` has any uncontrollable labels in `clts`.
    #[inline]
    pub(crate) fn has_uncontrollable_labels(
        transition: &Transition<DefaultStateIdx, DefaultLabelIdx>,
        clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    ) -> bool {
        transition.is_uncontrollable(clts)
    }

    /// Determines whether the composed transition formed from `left` and `right`
    /// has uncontrollable labels.
    ///
    /// Rule: if either component transition is uncontrollable, the composed transition
    /// is treated as uncontrollable — unless that member only CARRIES the label, unclassified
    /// (a CTXDSL automaton's `alphabet { label x; }`, the ruling of 2026-12-31): such a member
    /// takes part in the step and has no say in its class, so the other member's class stands.
    /// Where both only carry it, nobody decides it and it is uncontrollable.
    #[inline]
    pub(crate) fn composed_has_uncontrollable_labels(
        left: &Transition<DefaultStateIdx, DefaultLabelIdx>,
        right: &Transition<DefaultStateIdx, DefaultLabelIdx>,
        left_clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
        right_clts: &Clts<DefaultStateIdx, DefaultLabelIdx>,
    ) -> bool {
        let left_carries = left_clts.carries_unclassified(left);
        let right_carries = right_clts.carries_unclassified(right);
        if left_carries && right_carries {
            return true;
        }
        (!left_carries && Self::has_uncontrollable_labels(left, left_clts))
            || (!right_carries && Self::has_uncontrollable_labels(right, right_clts))
    }
}
