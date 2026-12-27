/// First strong letter for Persian and Latin item names. Digits (including Persian
/// digits), punctuation and half-spaces don't choose a direction. Default to LTR.
pub fn name_is_rtl(name: &str) -> bool {
    let first = name.chars().find(|&c| {
        // Some combining vowel signs count as alphabetic but not as strong letters.
        let mark = matches!(c, '\u{0610}'..='\u{061a}' | '\u{064b}'..='\u{065f}' | '\u{0670}' | '\u{06d6}'..='\u{06ed}');
        c.is_alphabetic() && !mark
    });
    matches!(
        first,
        Some('\u{0590}'..='\u{08ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}')
    )
}

#[cfg(test)]
mod tests {
    use super::name_is_rtl;

    #[test]
    fn persian_names_follow_the_first_letter() {
        assert!(name_is_rtl("دفتر"));
        assert!(name_is_rtl(
            &"یادداشت‌های روزانه و تمرین خوشنویسی ".repeat(4)
        ));
        assert!(name_is_rtl("طرح ۲ Studio"));
        assert!(name_is_rtl("برنامه\u{200c}ریزی"));
        assert!(name_is_rtl("(2026) ۲ - طرح Studio"));
        assert!(!name_is_rtl("۲ — Studio طرح"));
        assert!(!name_is_rtl(" ۱۲۳…"));
    }
}
