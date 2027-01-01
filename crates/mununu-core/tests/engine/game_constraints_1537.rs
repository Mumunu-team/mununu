//! mununu#1537 — the rule of a `constraint` in a two-player game: whoever breaks a constraint
//! loses. In a step the environment picks its inputs, then the controller its own. An input of
//! the environment that the controller cannot answer within the constraints may not be played;
//! to any other the controller answers within them.
//!
//! The oracle is an enumeration of the game over the tables the design is written from.

use mununu_core::adapter::btor2::fault::{FaultSpec, inject_faults};
use mununu_core::adapter::btor2::symbolic_bitblast::{
    MealyStrategy, PositionalStrategy, TwoPlayerStrategy, exact_two_player_buchi_realizable,
    exact_two_player_buchi_strategy, exact_two_player_reach_realizable,
    exact_two_player_recurrence_stall_lasso, exact_two_player_strategy, game_sound_posture_model,
    game_stuck_environment_note,
};
use mununu_core::adapter::btor2::{emit::emit_btor2, parser::parse};
use mununu_core::adapter::recoverability::{
    discover_game_env_assumption, discover_game_fairness_assumption,
};
use mununu_core::run_verdict::{DeclaredInputs, NO_LEGAL_INPUT, RunVerdict, verb_for_cli};
use std::collections::{BTreeMap, BTreeSet};

const CONTROLLABLE: [&str; 2] = ["c1", "c2"];

/// A design and its constraints as tables over `state + 4 * env + 16 * ctrl`, each two bits.
struct Game {
    next: Vec<usize>,
    constraints: Vec<u64>,
    good: usize,
    /// Whether a state with no legal input of the environment is won by the controller (the rule).
    stuck_wins: bool,
}

fn at(s: usize, e: usize, c: usize) -> usize {
    s + 4 * e + 16 * c
}

impl Game {
    fn allowed(&self, s: usize, e: usize, c: usize) -> bool {
        self.constraints.iter().all(|t| t >> at(s, e, c) & 1 == 1)
    }
    fn legal(&self, s: usize, e: usize) -> bool {
        (0..4).any(|c| self.allowed(s, e, c))
    }
    fn stuck(&self, s: usize) -> bool {
        (0..4).all(|e| !self.legal(s, e))
    }
    fn answers(&self, s: usize, e: usize) -> impl Iterator<Item = usize> + '_ {
        (0..4)
            .filter(move |c| self.allowed(s, e, *c))
            .map(move |c| self.next[at(s, e, c)])
    }
    fn controller_can(&self, s: usize, into: &BTreeSet<usize>) -> bool {
        if self.stuck(s) {
            return self.stuck_wins;
        }
        (0..4)
            .filter(|e| self.legal(s, *e))
            .all(|e| self.answers(s, e).any(|t| into.contains(&t)))
    }
    /// The states from which the controller reaches `good`, or a state it can answer into `again`
    /// from `good`.
    fn attractor(&self, again: Option<&BTreeSet<usize>>) -> BTreeSet<usize> {
        let mut won = BTreeSet::new();
        loop {
            let next: BTreeSet<usize> = (0..4)
                .filter(|s| {
                    // A goal state with no legal input counts as reached only where such a state
                    // is won.
                    let arrived = *s == self.good
                        && (self.stuck_wins || !self.stuck(*s))
                        && again.is_none_or(|z| self.controller_can(*s, z));
                    arrived || self.controller_can(*s, &won)
                })
                .collect();
            if next == won {
                return won;
            }
            won = next;
        }
    }
    fn wins(&self, recurrence: bool) -> bool {
        if !recurrence {
            return self.attractor(None).contains(&0);
        }
        let mut z: BTreeSet<usize> = (0..4).collect();
        loop {
            let next = self.attractor(Some(&z));
            if next == z {
                return z.contains(&0);
            }
            z = next;
        }
    }

    fn btor2(&self) -> String {
        let mut text = String::from(
            "1 sort bitvec 1\n2 sort bitvec 2\n3 sort bitvec 64\n4 input 1 e1\n5 input 1 e2\n\
             6 input 1 c1\n7 input 1 c2\n8 zero 2\n9 state 2 st\n10 init 2 9 8\n\
             11 sort bitvec 3\n12 sort bitvec 4\n13 sort bitvec 5\n14 sort bitvec 6\n\
             15 concat 11 4 9\n16 concat 12 5 15\n17 concat 13 6 16\n18 concat 14 7 17\n\
             19 uext 3 18 58\n",
        );
        let mut id = 20;
        let mut read = |text: &mut String, table: u64| {
            *text += &format!(
                "{id} constd 3 {table}\n{} srl 3 {id} 19\n{} slice 1 {} 0 0\n",
                id + 1,
                id + 2,
                id + 1
            );
            id += 3;
            id - 1
        };
        let bit = |b: usize| {
            self.next
                .iter()
                .enumerate()
                .fold(0u64, |t, (i, n)| t | ((n >> b & 1) as u64) << i)
        };
        let low = read(&mut text, bit(0));
        let high = read(&mut text, bit(1));
        let limits: Vec<i32> = self
            .constraints
            .iter()
            .map(|t| read(&mut text, *t))
            .collect();
        text += &format!("900 concat 2 {high} {low}\n901 next 2 9 900\n");
        for (i, limit) in limits.iter().enumerate() {
            text += &format!("{} constraint {limit}\n", 902 + i);
        }
        text
    }
}

/// A small deterministic generator, so that a failure names a game that can be drawn again.
struct Draw(u64);
impl Draw {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 20) % n
    }
    fn table(&mut self, kind: usize) -> u64 {
        let cells: Vec<bool> = (0..64).map(|_| self.below(10) < 6).collect();
        (0..64).fold(0u64, |t, i| {
            let (s, e, c) = (i % 4, i / 4 % 4, i / 16);
            let cell = match kind {
                0 => at(0, e, 0),
                1 => at(s, e, 0),
                2 => at(0, 0, c),
                3 => at(s, 0, c),
                4 => at(s, 0, 0),
                _ => i,
            };
            // A constraint over the state alone keeps the initial one.
            t | u64::from(cells[cell] || kind == 4 && s == 0) << i
        })
    }
}

fn two(bits: &BTreeMap<String, u128>, low: &str, high: &str) -> Vec<usize> {
    (0..4)
        .filter(|v| {
            bits.get(low).is_none_or(|b| *b == (*v as u128 & 1))
                && bits.get(high).is_none_or(|b| *b == (*v as u128 >> 1))
        })
        .collect()
}

/// Every run that follows the shown moves keeps the constraints and wins.
fn controller_strategy_wins(
    g: &Game,
    shown: &MealyStrategy,
    recurrence: bool,
) -> Result<(), String> {
    let mut edges: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    let mut open = vec![0];
    while let Some(s) = open.pop() {
        if edges.contains_key(&s) {
            continue;
        }
        let mut to = BTreeSet::new();
        if !g.stuck(s) && (recurrence || s != g.good) {
            let row = shown
                .entries
                .iter()
                .find(|r| r.state_value == s as u128)
                .ok_or(format!("no row for state {s}"))?;
            for e in (0..4).filter(|e| g.legal(s, *e)) {
                let answer = row
                    .moves
                    .iter()
                    .find(|m| two(&m.env_inputs, "e1", "e2").contains(&e))
                    .ok_or(format!("state {s}, input {e}: no answer"))?;
                for c in two(&answer.forced_ctrl, "c1", "c2") {
                    if !g.allowed(s, e, c) {
                        return Err(format!("state {s}, input {e}: {c} breaks a constraint"));
                    }
                    to.insert(g.next[at(s, e, c)]);
                }
            }
        }
        open.extend(to.iter().copied());
        edges.insert(s, to);
    }
    // Every cycle of the closed loop goes through `good`.
    let mut safe: BTreeSet<usize> = BTreeSet::new();
    loop {
        let next: BTreeSet<usize> = edges
            .iter()
            .filter(|(s, to)| **s == g.good || to.is_subset(&safe))
            .map(|(s, _)| *s)
            .collect();
        if next == safe {
            break;
        }
        safe = next;
    }
    (safe.len() == edges.len())
        .then_some(())
        .ok_or("a run never reaches the goal".to_string())
}

/// Every run against the shown inputs keeps the constraints and never reaches the goal.
fn counterstrategy_wins(g: &Game, shown: &PositionalStrategy) -> Result<(), String> {
    let mut seen = BTreeSet::new();
    let mut open = vec![0];
    while let Some(s) = open.pop() {
        if s == g.good {
            return Err("the goal is reached".to_string());
        }
        if !seen.insert(s) {
            continue;
        }
        let row = shown
            .entries
            .iter()
            .find(|r| r.state_value == s as u128)
            .ok_or(format!("no row for state {s}"))?;
        for e in two(&row.forced_inputs, "e1", "e2") {
            if !g.legal(s, e) {
                return Err(format!("state {s}: {e} breaks a constraint"));
            }
            open.extend(g.answers(s, e));
        }
    }
    Ok(())
}

#[test]
fn x1537_whoever_breaks_a_constraint_loses() {
    let mut draw = Draw(0x1537_1537_1537);
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for n in 0..220usize {
        let next = (0..64)
            .map(|i| {
                let stay = draw.below(2) == 0;
                let to = draw.below(4) as usize;
                if stay { i % 4 } else { to }
            })
            .collect();
        // Over the environment's inputs (and the state), the controller's (and the state), the
        // state, both players'; none, one and two of them.
        let constraints = match n % 11 {
            10 => Vec::new(),
            k @ 0..=5 => vec![draw.table(k)],
            _ => {
                let (a, b) = (draw.below(6) as usize, draw.below(6) as usize);
                vec![draw.table(a), draw.table(b)]
            }
        };
        let good = 1 + draw.below(3) as usize;
        let mut g = Game {
            next,
            constraints,
            good,
            stuck_wins: true,
        };
        let (text, goal) = (g.btor2(), format!("st == {good}"));
        for recurrence in [false, true] {
            let case = format!("game {n}, recurrence {recurrence}\n{text}{goal}");
            let wins = g.wins(recurrence);
            g.stuck_wins = false;
            let wins_past_stuck = g.wins(recurrence);
            g.stuck_wins = true;
            let answer = if recurrence {
                exact_two_player_buchi_realizable(&text, &goal, &CONTROLLABLE)
            } else {
                exact_two_player_reach_realizable(&text, &goal, &CONTROLLABLE)
            };
            assert_eq!(answer, Ok(wins), "{case}");
            *seen.entry(format!("wins {wins}")).or_default() += 1;

            // The note says exactly when the win is over a stuck environment.
            let note =
                game_stuck_environment_note(&text, &goal, recurrence, &CONTROLLABLE, wins, false);
            let needs_it = wins && !wins_past_stuck;
            assert_eq!(note.is_some(), needs_it, "{case}\n{note:?}");
            assert!(
                note.as_deref()
                    .is_none_or(|n| n.starts_with("the controller wins only because")),
                "{case}"
            );
            // And so does the strict reading: that win, and no other answer, is an `unknown`.
            let outcome = if wins { "holds" } else { "violated" };
            let mut report = serde_json::json!({"outcome": outcome, "realizable": wins});
            if let Some(why) = note {
                report[NO_LEGAL_INPUT] = why.into();
            }
            let verb = verb_for_cli("btor2 game").expect("the verb");
            let declared = DeclaredInputs::rtl(verb, &["rst=high".to_string()], &[]);
            let verdict = RunVerdict::derive(&report, &declared);
            assert_eq!(verdict.outcome.as_str(), outcome, "{case}");
            let strict = if needs_it { "unknown" } else { outcome };
            assert_eq!(verdict.strict_outcome.as_str(), strict, "{case}");
            *seen.entry(format!("stuck {needs_it}")).or_default() += 1;

            // What the report shows is a legal play that wins.
            let strategy = if recurrence {
                exact_two_player_buchi_strategy(&text, &goal, &CONTROLLABLE).expect("a strategy")
            } else {
                Some(exact_two_player_strategy(&text, &goal, &CONTROLLABLE).expect("a strategy"))
            };
            match strategy {
                Some(TwoPlayerStrategy::ControllerStrategy(shown)) => {
                    assert!(wins, "{case}");
                    let checked = controller_strategy_wins(&g, &shown, recurrence);
                    assert_eq!(checked, Ok(()), "{case}\n{shown:?}");
                }
                Some(TwoPlayerStrategy::EnvironmentCounterstrategy(shown)) => {
                    assert!(!wins, "{case}");
                    let checked = counterstrategy_wins(&g, &shown);
                    assert_eq!(checked, Ok(()), "{case}\n{shown:?}");
                }
                None => assert!(recurrence && !wins, "{case}"),
            }
            if recurrence && !wins {
                let lasso = exact_two_player_recurrence_stall_lasso(&text, &goal, &CONTROLLABLE)
                    .expect("an answer");
                if let Some(lasso) = lasso {
                    *seen.entry("lasso".to_string()).or_default() += 1;
                    let states: Vec<usize> = lasso
                        .prefix
                        .iter()
                        .chain(&lasso.cycle)
                        .map(|s| s["st"] as usize)
                        .collect();
                    for (i, (s, inputs)) in states.iter().zip(&lasso.inputs).enumerate() {
                        let input = |n: &str| inputs.get(n).copied().unwrap_or(0) as usize;
                        let (e, c) = (input("e1") + 2 * input("e2"), input("c1") + 2 * input("c2"));
                        assert!(g.allowed(*s, e, c), "{case}\nstep {i} of {lasso:?}");
                        let to = states.get(i + 1).unwrap_or(&states[lasso.prefix.len()]);
                        assert_eq!(g.next[at(*s, e, c)], *to, "{case}\nstep {i} of {lasso:?}");
                    }
                    assert!(
                        states[lasso.prefix.len()..].iter().all(|s| *s != good),
                        "{case}\n{lasso:?}"
                    );
                }
            }
        }
    }
    // The draw covers each kind of answer.
    for kind in [
        "wins true",
        "wins false",
        "stuck true",
        "stuck false",
        "lasso",
    ] {
        assert!(seen.get(kind).is_some_and(|n| *n >= 15), "{kind}: {seen:?}");
    }
}

/// `st' = c & !e` under `constraint !e`: the design of the issue.
const ISSUE: &str = "\
1 sort bitvec 1
2 input 1 c
3 input 1 e
4 state 1 st
5 zero 1
6 init 1 4 5
7 not 1 3
8 and 1 2 7
9 next 1 4 8
10 constraint 7
";

#[test]
fn x1537_an_assumption_shown_is_one_the_environment_can_keep() {
    assert_eq!(
        exact_two_player_reach_realizable(ISSUE, "st == 1", &["c"]),
        Ok(true)
    );
    assert_eq!(
        exact_two_player_buchi_realizable(ISSUE, "st == 1", &["c"]),
        Ok(true)
    );
    // `st' = e` under `constraint !e`: only `e == 1` would win, and the file forbids it.
    let forbidden = ISSUE.replace("9 next 1 4 8", "9 next 1 4 3");
    assert_eq!(
        exact_two_player_reach_realizable(&forbidden, "st == 1", &["c"]),
        Ok(false)
    );
    assert!(discover_game_env_assumption(&forbidden, "st == 1", &["c"]).is_empty());
    assert!(discover_game_fairness_assumption(&forbidden, "st == 1", &["c"]).is_empty());
    // With no constraint both are found.
    let free = forbidden.replace("10 constraint 7\n", "");
    assert!(!discover_game_env_assumption(&free, "st == 1", &["c"]).is_empty());
    assert!(!discover_game_fairness_assumption(&free, "st == 1", &["c"]).is_empty());
}

/// Under `--fault` the attacker is the controller, and the same rule holds: an environment that
/// breaks a constraint does not stop the attack, and an attack may not break one.
#[test]
fn x1537_an_attack_keeps_the_constraints_and_so_does_the_environment() {
    let faulted = |text: &str| {
        let spec = FaultSpec::parse_many(&["st:1".to_string()], 0).expect("a fault");
        let (out, _) = inject_faults(&parse(text).expect("it parses"), &spec).expect("injected");
        (emit_btor2(&out), spec.input_names())
    };
    // `st' = 0`; only the fault sets it.
    let quiet = ISSUE.replace("9 next 1 4 8", "9 next 1 4 5");
    let (model, inputs) = faulted(&quiet);
    let attacker: Vec<&str> = inputs.iter().map(String::as_str).collect();
    assert_eq!(
        exact_two_player_reach_realizable(&model, "st == 1", &attacker),
        Ok(true)
    );
    // `constraint !st`: a state with `st = 1` breaks it whatever the inputs are, so the attack
    // reaches a state the environment cannot leave.
    let kept = quiet.replace("10 constraint 7", "10 not 1 4\n11 constraint 10");
    let (model, inputs) = faulted(&kept);
    let attacker: Vec<&str> = inputs.iter().map(String::as_str).collect();
    assert_eq!(
        exact_two_player_reach_realizable(&model, "st == 1", &attacker),
        Ok(true)
    );
    let note = game_stuck_environment_note(&model, "st == 1", false, &attacker, true, true)
        .expect("a note");
    assert!(note.contains("the attack wins only because"), "{note}");
}

/// `--assume-clock-reset` holds its inputs by pins, not by a `constraint`, and the constraints of
/// the file keep their meaning on the model it makes.
#[test]
fn x1537_the_clock_and_reset_posture_keeps_the_rule() {
    let clocked = ISSUE.replace("2 input 1 c\n", "2 input 1 c\n20 input 1 clk_i\n");
    let model = game_sound_posture_model(&clocked, &[]).expect("a model");
    assert_eq!(
        exact_two_player_reach_realizable(&model, "st == 1", &["c"]),
        Ok(true)
    );
}

/// When the second solve gives no answer the report says that it was not checked, so the strict
/// reading has a reason not to pass.
#[test]
fn x1537_a_win_that_could_not_be_checked_says_so() {
    let note = game_stuck_environment_note(ISSUE, "nosuch == 1", false, &["c"], true, false)
        .expect("a note");
    assert!(
        note.starts_with("not checked whether the controller wins only because"),
        "{note}"
    );
}
