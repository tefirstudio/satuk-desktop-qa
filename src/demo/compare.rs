use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyCounts {
    pub missing: usize,
    pub extra: usize,
    pub stuck: usize,
    pub duplicate: usize,
    pub order_breaks: usize,
}

impl KeyCounts {
    pub const fn clean() -> Self {
        Self {
            missing: 0,
            extra: 0,
            stuck: 0,
            duplicate: 0,
            order_breaks: 0,
        }
    }

    pub fn total_defects(&self) -> usize {
        self.missing + self.extra + self.stuck + self.duplicate + self.order_breaks
    }
}

pub fn pressed_label(pressed: bool) -> &'static str {
    if pressed { "press" } else { "release" }
}

pub fn compare_events(expected: &[(bool, &str)], observed: &[(bool, &str)]) -> KeyCounts {
    let mut counts = KeyCounts::clean();
    let mut expected_remaining: BTreeMap<(bool, String), usize> = BTreeMap::new();
    let mut expected_totals: BTreeMap<(bool, String), usize> = BTreeMap::new();
    let mut observed_totals: BTreeMap<(bool, String), usize> = BTreeMap::new();
    let mut surplus_budget: BTreeMap<(bool, String), usize> = BTreeMap::new();
    for (pressed, keysym) in expected {
        let key = (*pressed, (*keysym).to_string());
        *expected_totals.entry(key.clone()).or_default() += 1;
        *expected_remaining.entry(key).or_default() += 1;
    }
    for (pressed, keysym) in observed {
        let key = (*pressed, (*keysym).to_string());
        *observed_totals.entry(key.clone()).or_default() += 1;
    }
    for (key, observed_count) in &observed_totals {
        let expected_count = expected_totals.get(key).copied().unwrap_or(0);
        let surplus = observed_count.saturating_sub(expected_count);
        surplus_budget.insert(key.clone(), surplus);
    }
    let mut previous: Option<(bool, &str)> = None;
    for (pressed, keysym) in observed {
        let key = (*pressed, (*keysym).to_string());
        if expected_remaining.get(&key).copied().unwrap_or(0) > 0 {
            *expected_remaining.get_mut(&key).expect("known key") -= 1;
        } else {
            let adjacent = previous == Some((*pressed, *keysym));
            let budget = surplus_budget.entry(key.clone()).or_default();
            if adjacent && *budget > 0 {
                *budget -= 1;
                counts.duplicate += 1;
            } else {
                counts.extra += 1;
            }
        }
        previous = Some((*pressed, *keysym));
    }
    for (key, expected_count) in &expected_totals {
        let observed_count = observed_totals.get(key).copied().unwrap_or(0);
        if expected_count > &observed_count {
            counts.missing += expected_count - observed_count;
        }
    }
    for (key, expected_count) in &expected_totals {
        if key.0 {
            continue;
        }
        let presses = expected_totals
            .get(&(true, key.1.clone()))
            .copied()
            .unwrap_or(0);
        if presses == *expected_count {
            let observed_presses = observed_totals
                .get(&(true, key.1.clone()))
                .copied()
                .unwrap_or(0);
            let observed_releases = observed_totals.get(key).copied().unwrap_or(0);
            if observed_presses > observed_releases {
                counts.stuck += observed_presses - observed_releases;
            }
        }
    }
    let mut cursor = 0usize;
    for (pressed, keysym) in expected {
        let mut found = None;
        for (index, observed_event) in observed.iter().enumerate().skip(cursor) {
            if observed_event.0 == *pressed && observed_event.1 == *keysym {
                found = Some(index);
                break;
            }
        }
        match found {
            Some(index) => cursor = index + 1,
            None => counts.order_breaks += 1,
        }
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;

    fn e(pressed: bool, keysym: &str) -> (bool, &str) {
        (pressed, keysym)
    }

    #[test]
    fn identical_sequences_have_no_defects() {
        let expected = vec![
            e(true, "a"),
            e(false, "a"),
            e(true, "Return"),
            e(false, "Return"),
        ];
        let observed = expected.clone();
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts, KeyCounts::clean());
        assert_eq!(counts.total_defects(), 0);
    }

    #[test]
    fn an_injected_duplicate_press_is_detected() {
        let expected = vec![e(true, "a"), e(false, "a")];
        let observed = vec![e(true, "a"), e(true, "a"), e(false, "a")];
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts.duplicate, 1);
        assert_eq!(counts.extra, 0);
        assert_eq!(counts.missing, 0);
        assert_eq!(counts.stuck, 1);
        assert_eq!(counts.total_defects(), 2);
    }

    #[test]
    fn an_injected_duplicate_release_is_detected() {
        let expected = vec![e(true, "a"), e(false, "a")];
        let observed = vec![e(true, "a"), e(false, "a"), e(false, "a")];
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts.duplicate, 1);
        assert_eq!(counts.extra, 0);
        assert_eq!(counts.missing, 0);
        assert_eq!(counts.stuck, 0);
        assert_eq!(counts.total_defects(), 1);
    }

    #[test]
    fn a_missing_event_is_detected() {
        let expected = vec![e(true, "a"), e(false, "a"), e(true, "b"), e(false, "b")];
        let observed = vec![e(true, "a"), e(true, "b"), e(false, "b")];
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts.missing, 1);
        assert_eq!(counts.duplicate, 0);
    }

    #[test]
    fn a_stuck_release_is_detected() {
        let expected = vec![e(true, "a"), e(false, "a")];
        let observed = vec![e(true, "a")];
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts.stuck, 1);
        assert_eq!(counts.missing, 1);
    }

    #[test]
    fn extra_unknown_events_count_as_extra() {
        let expected = vec![e(true, "a"), e(false, "a")];
        let observed = vec![
            e(true, "a"),
            e(false, "a"),
            e(true, "Escape"),
            e(false, "Escape"),
        ];
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts.extra, 2);
        assert_eq!(counts.duplicate, 0);
    }

    #[test]
    fn out_of_order_expected_events_break_the_order() {
        let expected = vec![e(true, "a"), e(true, "b")];
        let observed = vec![e(true, "b"), e(true, "a")];
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts.order_breaks, 1);
        assert_eq!(counts.missing, 0);
        assert_eq!(counts.extra, 0);
    }

    #[test]
    fn deliberately_held_keys_at_plan_end_do_not_count_as_stuck() {
        let expected = vec![e(true, "a"), e(false, "a"), e(true, "Shift_L")];
        let observed = vec![e(true, "a"), e(false, "a"), e(true, "Shift_L")];
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts.stuck, 0);
        assert_eq!(counts, KeyCounts::clean());
    }

    #[test]
    fn repeated_expected_events_stay_clean() {
        let expected = vec![e(true, "a"), e(false, "a"), e(true, "a"), e(false, "a")];
        let observed = expected.clone();
        let counts = compare_events(&expected, &observed);
        assert_eq!(counts, KeyCounts::clean());
    }

    #[test]
    fn labels_use_the_documented_phase_names() {
        assert_eq!(pressed_label(true), "press");
        assert_eq!(pressed_label(false), "release");
    }
}
