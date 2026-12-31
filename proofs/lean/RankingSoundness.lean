/- SPDX-License-Identifier: Apache-2.0

   Ranking-certificate soundness (well-founded descent ⇒ AG EF good), in Lean 4 core (no mathlib).

   This is the soundness CORE of mununu's ranking certificate (the KMTS refinement's decider for the
   well-founded-descent / RANKING class of `AG EF good`). If a `Nat`-valued measure δ strictly
   decreases along SOME successor of every non-good state, then every state reaches a good state —
   i.e. `AG EF good` holds. The strictly-δ-descending path is a real witness, and `Nat`'s
   well-foundedness makes it finite, so it ends at a good state.

   Scope covered: the single-register certificate (δ = a register value) and the lexicographic /
   k-tuple certificate (δ = a tuple over the bounded BV domain, order-embeddable in `Nat`) — both
   instantiate the one theorem below, because any well-founded measure works and the proof only uses
   `Nat`'s strong induction. The ∃-input (some-path) and all-path variants are the two theorems.

   Kernel-checked: `lean RankingSoundness.lean` exits 0 iff the proof terms type-check. -/

namespace RankingSoundness

variable {S : Type}

/-- `EF good` at `s`: a finite path from `s` reaches a good state (the recoverability μ-obligation
    `mu X. (good ∨ <> X)`). -/
inductive ReachesGood (step : S → S → Prop) (good : S → Prop) : S → Prop where
  | base {s} : good s → ReachesGood step good s
  | step {s s'} : step s s' → ReachesGood step good s' → ReachesGood step good s

/-- Ranking soundness (∃-input variant, `AG EF good`). If δ strictly decreases along SOME successor
    of every non-good state, every state reaches a good state. -/
theorem ranking_reaches_good
    (step : S → S → Prop) (good : S → Prop) (δ : S → Nat)
    (descent : ∀ s, ¬ good s → ∃ s', step s s' ∧ δ s' < δ s) :
    ∀ s, ReachesGood step good s := by
  have key : ∀ n, ∀ s, δ s = n → ReachesGood step good s := by
    intro n
    induction n using Nat.strongRecOn with
    | ind n ih =>
      intro s hn
      by_cases hg : good s
      · exact ReachesGood.base hg
      · obtain ⟨s', hst, hlt⟩ := descent s hg
        exact ReachesGood.step hst (ih (δ s') (hn ▸ hlt) s' rfl)
  intro s
  exact key (δ s) s rfl

/-- Ranking soundness (all-path variant, `AG AF good ⊆ AG EF good`). If EVERY successor of a non-good
    state decreases δ (and a successor exists), every state reaches a good state. This is the sound
    core of the all-path certificate; the ∃-input theorem above is what it reduces to. -/
theorem ranking_all_path_reaches_good
    (step : S → S → Prop) (good : S → Prop) (δ : S → Nat)
    (total_descent : ∀ s s', ¬ good s → step s s' → δ s' < δ s)
    (has_succ : ∀ s, ¬ good s → ∃ s', step s s') :
    ∀ s, ReachesGood step good s := by
  apply ranking_reaches_good step good δ
  intro s hg
  obtain ⟨s', hst⟩ := has_succ s hg
  exact ⟨s', hst, total_descent s s' hg hst⟩

end RankingSoundness
