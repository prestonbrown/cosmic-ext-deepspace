//! Text along a ring: what counts as one drawn unit, which names may be
//! bent at all, and how a name is cut to its measured room.

use crate::sunburst::{fit, GLYPH};
use unicode_bidi::BidiClass;
use unicode_segmentation::UnicodeSegmentation;

/// The units of `s` that are placed and measured one by one: grapheme
/// clusters, so a letter with its combining marks, a variation selector or
/// a joined emoji sequence is never pulled apart.
pub fn clusters(s: &str) -> impl Iterator<Item = &str> {
    s.graphemes(true)
}

/// Whether `s` has a right-to-left letter (Hebrew, Arabic and the like).
/// Such text reads in a different order and joins its letters, so it is
/// never laid out one unit at a time along an arc.
pub fn has_rtl(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(unicode_bidi::bidi_class(c), BidiClass::R | BidiClass::AL))
}

/// `s` cut like [`fit`] until the summed advance of its clusters, from
/// `advance`, is at most `width`.
pub fn fit_measured(
    s: &str,
    width: f32,
    size: f32,
    advance: impl Fn(&str) -> f32,
) -> Option<String> {
    let mut room = width;
    loop {
        let cut = fit(s, room, size)?;
        if fits(&cut, width, &advance) {
            return Some(cut);
        }
        room -= size * GLYPH;
    }
}

/// Whether `s` is at most `room` wide, measured by cluster.
pub fn fits(s: &str, room: f32, advance: impl Fn(&str) -> f32) -> bool {
    total(s, &advance) <= room
}

/// The summed advance of the clusters of `s`.
pub fn total(s: &str, advance: &impl Fn(&str) -> f32) -> f32 {
    clusters(s).map(advance).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_and_its_combining_mark_are_one_unit() {
        // "é" written as e and U+0301, as macOS stores file names.
        assert_eq!(clusters("e\u{301}").count(), 1);
        assert_eq!(clusters("cafe\u{301}").count(), 4);
    }

    #[test]
    fn a_joined_emoji_and_a_variation_selector_are_one_unit_each() {
        assert_eq!(
            clusters("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}").count(),
            1
        );
        assert_eq!(clusters("\u{2764}\u{FE0F}").count(), 1);
        assert_eq!(clusters("a\u{1F468}\u{200D}\u{1F469}b").count(), 3);
    }

    #[test]
    fn right_to_left_names_are_found_by_their_letters() {
        assert!(has_rtl("\u{645}\u{631}\u{62D}\u{628}\u{627}"));
        assert!(has_rtl("\u{5E9}\u{5DC}\u{5D5}\u{5DD}"));
        assert!(has_rtl("report \u{5E9}\u{5DC}\u{5D5}\u{5DD}.txt"));
        assert!(!has_rtl("cafe\u{301} \u{1F468}\u{200D}\u{1F469} 2024.txt"));
        assert!(!has_rtl("\u{65E5}\u{672C}\u{8A9E}"));
    }

    #[test]
    fn a_cut_never_leaves_a_mark_without_its_letter() {
        // Twelve accented letters in room for nine units: eight kept, then
        // the ellipsis; every kept letter still has its accent.
        let name = "e\u{301}".repeat(12);
        let cut = fit(&name, 9.0 * 10.0 * GLYPH, 10.0).unwrap();
        assert_eq!(clusters(&cut).count(), 9, "{cut:?}");
        assert!(cut.ends_with('…'));
        assert_eq!(cut.matches('\u{301}').count(), 8, "{cut:?}");
    }

    // A font where W is 12 px wide and everything else 4.
    fn wide_w(c: &str) -> f32 {
        if c == "W" {
            12.0
        } else {
            4.0
        }
    }

    #[test]
    fn a_name_is_cut_until_its_measured_width_fits() {
        let name = "WWWWWWWWWWWWWWWW";
        // The 0.62 estimate (6.2 px a letter at size 10) lets 16 letters in
        // 100 px; measured they need 192 px.
        let cut = fit_measured(name, 100.0, 10.0, wide_w).unwrap();
        assert!(total(&cut, &wide_w) <= 100.0, "{cut:?}");
        assert!(cut.ends_with('…') && cut.len() < name.len(), "{cut:?}");
        // Narrow letters fit whole.
        let thin = "iiiiiiiiiiiiiiii";
        assert_eq!(
            fit_measured(thin, 100.0, 10.0, wide_w).as_deref(),
            Some(thin)
        );
    }

    #[test]
    fn a_cluster_is_measured_whole() {
        // A font that gives the letter and the mark each 4 px but the
        // joined pair 5.
        let font = |c: &str| if c == "e\u{301}" { 5.0 } else { 4.0 };
        assert_eq!(total("e\u{301}x", &font), 9.0);
    }

    #[test]
    fn a_size_line_that_is_wider_than_its_room_does_not_fit() {
        assert!(fits("1.5 MiB", 28.0, wide_w));
        assert!(!fits("1.5 MiB", 27.0, wide_w));
        // The estimate (6.2 px a letter) would call this narrow.
        assert!(!fits("WWWW", 40.0, wide_w));
    }

    #[test]
    fn nothing_is_drawn_when_no_cut_name_fits_the_measured_room() {
        assert_eq!(fit_measured("WWWWWWWWWWWWWWWW", 40.0, 10.0, wide_w), None);
    }
}
