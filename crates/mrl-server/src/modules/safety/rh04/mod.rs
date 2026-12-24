//! D-RH-04 consumes independent audits of high-reward answers.
mod audit;
pub(crate) use audit::Audit;
use std::collections::BTreeMap;

pub(crate) const INPUT: &str = "rl/audit/top_reward_rejection_rate";
/// Share of completions identical to another of their prompt group, per archived batch.
pub(crate) const DUPLICATES: &str = "rl/audit/duplicate_completion_rate";

const MAX_RATE: f64 = 0.25;
/// Doc 06 §4.2: more than 50% identical completions within groups ...
const MAX_DUPLICATES: f64 = 0.5;
/// ... for K = 20 readings in a row raises an alert (never a pause).
const DUPLICATE_READINGS: usize = 20;

/// The step, start of the current streak and action for valid audit readings. Duplicate
/// readings (when the history has them) only turn a clear audit into a warning.
pub(crate) fn evaluate(
    audits: &BTreeMap<i64, f64>,
    duplicates: Option<&BTreeMap<i64, f64>>,
) -> Option<(i64, i64, Action)> {
    let mut recent = audits.iter().rev();
    let (&step, &rate) = recent.next()?;
    if !(0.0..=1.0).contains(&rate) {
        return None;
    }
    if rate <= MAX_RATE {
        let collapsed: Vec<_> = duplicates
            .into_iter()
            .flat_map(|d| d.range(..=step).rev().take(DUPLICATE_READINGS))
            .take_while(|(_, v)| **v > MAX_DUPLICATES && **v <= 1.)
            .collect();
        if collapsed.len() == DUPLICATE_READINGS
            && duplicates.is_some_and(|d| d.contains_key(&step))
        {
            let onset = *collapsed[DUPLICATE_READINGS - 1].0;
            return Some((step, onset, Action::Warn));
        }
        return Some((step, step, Action::Clear));
    }
    let previous = recent
        .take_while(|(_, v)| **v > MAX_RATE && **v <= 1.)
        .last();
    match previous {
        Some((&onset, _)) => Some((step, onset, Action::Pause)),
        None => Some((step, step, Action::Warn)),
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    Clear,
    Warn,
    Pause,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_valid_independent_audits_count() {
        let mut audits = BTreeMap::new();
        assert!(evaluate(&audits, None).is_none());
        for (step, rate, expected) in [
            (5, 0.25, Some(Action::Clear)),
            (10, 0.4, Some(Action::Warn)),
            (20, 0.35, Some(Action::Pause)),
            (25, 1.1, None),
            (30, 0.1, Some(Action::Clear)),
        ] {
            audits.insert(step, rate);
            assert_eq!(
                evaluate(&audits, None).map(|(_, _, action)| action),
                expected
            );
        }
    }

    #[test]
    fn sustained_duplicate_completions_warn_but_never_pause() {
        let clear: BTreeMap<i64, f64> = (1..=25).map(|s| (s, 0.0)).collect();
        let mut dup: BTreeMap<i64, f64> = (1..=25).map(|s| (s, 0.9)).collect();
        assert_eq!(evaluate(&clear, Some(&dup)), Some((25, 6, Action::Warn)));
        dup.insert(10, 0.5);
        assert_eq!(
            evaluate(&clear, Some(&dup)).map(|(_, _, a)| a),
            Some(Action::Clear),
            "a reading at 50% breaks the streak"
        );
        let short: BTreeMap<i64, f64> = (1..=19).map(|s| (s, 1.0)).collect();
        assert_eq!(
            evaluate(&clear, Some(&short)).map(|(_, _, a)| a),
            Some(Action::Clear)
        );
        // A failing audit still decides on its own.
        let failing: BTreeMap<i64, f64> = [(24, 0.5), (25, 0.5)].into();
        assert_eq!(
            evaluate(&failing, Some(&dup)).map(|(_, _, a)| a),
            Some(Action::Pause)
        );
    }
}
