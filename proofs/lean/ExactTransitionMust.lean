/- SPDX-License-Identifier: Apache-2.0

   The exact transition relation in a "must" query, in Lean 4 core (no mathlib).
   Computing a must-edge over an OVER-approximated transition relation is unsound: it can report a
   must-edge the exact relation does not have.
   Kernel-checked: `lean ExactTransitionMust.lean` exits 0 iff the proof terms type-check. -/

namespace ExactTransitionMust

variable {D : Type}

/-- The ∀∃ "must" obligation: from every state of the source cube there is a successor (under `R`)
    in the target set. -/
def Must (R : D → D → Prop) (src P : D → Prop) : Prop :=
  ∀ s, src s → ∃ t, R s t ∧ P t

/-- Part 1 — MONOTONICITY. Over-approximating the transition (`T ⊆ T̂`) makes `Must` easier, so
    discharging must over `T̂` over-approximates the true must. -/
theorem must_mono {T That : D → D → Prop} {src P : D → Prop}
    (hsub : ∀ s t, T s t → That s t) (h : Must T src P) : Must That src P := by
  intro s hs
  obtain ⟨t, hTt, hPt⟩ := h s hs
  exact ⟨t, hsub s t hTt, hPt⟩

/-- Part 2 — STRICTNESS. The inclusion is strict: a system where must holds over `T̂` but not over
    `T`, so must-over-`T̂` fabricates a must-edge the exact `T` lacks (unsound). -/
theorem must_over_approx_strict :
    ∃ (T That : Bool → Bool → Prop) (src P : Bool → Prop),
      (∀ s t, T s t → That s t) ∧ Must That src P ∧ ¬ Must T src P := by
  refine ⟨(fun _ _ => False), (fun _ _ => True), (fun _ => True), (fun _ => True), ?_, ?_, ?_⟩
  · intro s t h; exact h.elim
  · intro s _; exact ⟨true, trivial, trivial⟩
  · intro h
    obtain ⟨_, hTt, _⟩ := h true trivial
    exact hTt.elim

/-- The proposition: must-over-`T̂` ⊇ must-over-`T` (Part 1) and strictly (Part 2); hence
    substituting an over-approximate transition into the ∀∃ must query is unsound. -/
theorem exact_transition_must :
    (∀ {T That : D → D → Prop} {src P : D → Prop},
        (∀ s t, T s t → That s t) → Must T src P → Must That src P)
    ∧ (∃ (T That : Bool → Bool → Prop) (src P : Bool → Prop),
        (∀ s t, T s t → That s t) ∧ Must That src P ∧ ¬ Must T src P) :=
  ⟨fun hsub h => must_mono hsub h, must_over_approx_strict⟩

end ExactTransitionMust
