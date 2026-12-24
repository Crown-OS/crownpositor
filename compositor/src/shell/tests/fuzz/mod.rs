//! Long random sequences of shell operations, with the model checked after
//! every one. A failing sequence is cut down to the shortest one that still
//! fails the same way.
//!
//! `FUZZ_SEED`, `FUZZ_RUNS` and `FUZZ_LENGTH` widen the search:
//! `FUZZ_RUNS=5000 cargo test -p compositor --lib fuzz -- --nocapture`.

mod ops;
mod rules;
mod world;

use std::{
    cell::Cell,
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind, set_hook, take_hook},
    sync::Once,
};

use ops::{Op, sequence};
use rules::{Violation, violation};
use world::World;

/// Rules the shell is known to break. Fixing one means taking it out of here.
const KNOWN: [&str; 4] = [
    "focused-float-is-covered",
    "tiled-on-floating",
    "focus-direction-restores-minimized",
    "move-direction-does-nothing",
];

thread_local! {
    static EXPECTS_PANICS: Cell<bool> = const { Cell::new(false) };
}

/// Shrinking replays a panic many times. Only this thread's panics are quiet.
fn quiet_panics() {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let report = take_hook();
        set_hook(Box::new(move |panic| {
            if !EXPECTS_PANICS.get() {
                report(panic);
            }
        }));
    });
    EXPECTS_PANICS.set(true);
}

fn run(ops: &[Op]) -> Vec<Violation> {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut world = World::new()?;
        for op in ops {
            world.apply(*op)?;
            world.check();
            if world.broke_a_rule() {
                return anyhow::Ok(world.found);
            }
        }
        world.check_rest();
        world.check();
        world.broke_a_rule();
        anyhow::Ok(world.found)
    }));
    match result {
        Ok(Ok(found)) => found,
        Ok(Err(error)) => vec![violation("harness", format!("{error:#}"))],
        Err(panic) => {
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|it| (*it).to_owned()))
                .unwrap_or_default();
            let rule: String = message
                .chars()
                .filter(|character| !character.is_ascii_digit())
                .take(60)
                .collect();
            vec![violation(&format!("panic: {rule}"), message)]
        }
    }
}

impl World {
    fn broke_a_rule(&mut self) -> bool {
        self.found
            .retain(|violation| !KNOWN.contains(&violation.rule.as_str()));
        !self.found.is_empty()
    }
}

fn fails_with(ops: &[Op], rule: &str) -> bool {
    run(ops).iter().any(|found| found.rule == rule)
}

fn shrink(mut ops: Vec<Op>, rule: &str) -> Vec<Op> {
    let mut chunk = ops.len() / 2;
    while chunk > 0 {
        let mut start = 0;
        while start < ops.len() {
            let mut shorter = ops.clone();
            shorter.drain(start..(start + chunk).min(ops.len()));
            if fails_with(&shorter, rule) {
                ops = shorter;
            } else {
                start += chunk;
            }
        }
        chunk /= 2;
    }
    ops
}

fn setting(name: &str, default: u64) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
fn random_operations_leave_the_shell_consistent() {
    quiet_panics();
    let first = setting("FUZZ_SEED", 1);
    let length = usize::try_from(setting("FUZZ_LENGTH", 80)).unwrap_or(usize::MAX);
    let mut broken: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for seed in first..first + setting("FUZZ_RUNS", 150) {
        let ops = sequence(seed, length);
        for Violation { rule, .. } in run(&ops) {
            let (count, _) = broken
                .entry(rule.clone())
                .or_insert_with(|| (0, reproduction(seed, &ops, &rule)));
            *count += 1;
        }
    }
    EXPECTS_PANICS.set(false);

    let report: String = broken
        .iter()
        .map(|(rule, (count, example))| format!("\n{rule}, {count} times:\n{example}"))
        .collect();
    assert!(report.is_empty(), "{report}");
}

fn reproduction(seed: u64, ops: &[Op], rule: &str) -> String {
    let short = shrink(ops.to_vec(), rule);
    let detail = run(&short)
        .into_iter()
        .find(|violation| violation.rule == rule)
        .map(|violation| violation.detail)
        .unwrap_or_default();
    let steps: String = short
        .iter()
        .map(|op| format!("  {:?} {} {}\n", op.kind, op.a, op.b))
        .collect();
    format!("  seed {seed}: {detail}\n{steps}")
}
