//! Finding a list or ledger by what a person calls it.

/// The positions of the titles `name` may mean, ignoring case: those equal to
/// it, else those that start with it, else those that contain it. More than one
/// means the person has to choose.
pub(super) fn matches(name: &str, titles: &[Option<&str>]) -> Vec<usize> {
    let name = name.trim().to_lowercase();
    let titles: Vec<Option<String>> = titles
        .iter()
        .map(|title| title.map(|title| title.trim().to_lowercase()))
        .collect();
    let positions = |test: &dyn Fn(&str) -> bool| -> Vec<usize> {
        let matched = titles.iter().enumerate();
        matched
            .filter(|(_, title)| title.as_deref().is_some_and(test))
            .map(|(position, _)| position)
            .collect()
    };
    [
        positions(&|title| title == name),
        positions(&|title| title.starts_with(&name)),
        positions(&|title| title.contains(&name)),
    ]
    .into_iter()
    .find(|found| !found.is_empty())
    .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_closest_kind_of_match_wins() {
        let titles = [
            Some("Trip"),
            Some("Trip to Rome"),
            Some("Road trip"),
            None,
            Some("ÉCOLE"),
        ];
        assert_eq!(matches("trip", &titles), [0]);
        assert_eq!(matches(" TRIP TO ", &titles), [1]);
        assert_eq!(matches("tri", &titles), [0, 1]);
        assert_eq!(matches("rome", &titles), [1]);
        assert_eq!(matches("école", &titles), [4]);
        assert!(matches("beach", &titles).is_empty());
    }

    #[test]
    fn two_objects_with_one_title_both_match() {
        assert_eq!(matches("food", &[Some("Food"), Some("food ")]), [0, 1]);
    }
}
