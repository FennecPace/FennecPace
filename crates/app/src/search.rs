//! The search of the Settings page: which rows a typed query finds.

/// Whether `text` holds every word of `query`, in any order, ignoring case. A query without
/// words (empty or only spaces) finds nothing: the page then shows its tabs, not results.
pub fn matches(query: &str, text: &str) -> bool {
    let text = text.to_lowercase();
    let mut words = query.split_whitespace().peekable();
    words.peek().is_some() && words.all(|word| text.contains(&word.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn one_word_in_any_case() {
        assert!(matches("ramp", "Ramp rate"));
        assert!(matches("RAMP", "Ramp rate"));
        assert!(matches("amp", "Ramp rate"));
        assert!(!matches("speed", "Ramp rate"));
    }

    #[test]
    fn every_word_in_any_order() {
        assert!(matches(
            "rate ramp",
            "Ramp rate. How fast the belt changes speed."
        ));
        assert!(matches(
            "  belt   ramp ",
            "Ramp rate. How fast the belt changes speed."
        ));
        assert!(!matches(
            "ramp incline",
            "Ramp rate. How fast the belt changes speed."
        ));
    }

    #[test]
    fn no_words_find_nothing() {
        assert!(!matches("", "Units"));
        assert!(!matches("   ", "Units"));
        assert!(!matches("units", ""));
    }

    #[test]
    fn words_beyond_ascii_fold_case() {
        assert!(matches("ÜBER", "über"));
        assert!(matches(
            "km/h",
            "Display only. The treadmill always gets km/h."
        ));
    }
}
