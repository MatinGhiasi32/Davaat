use super::*;
use crate::page::{PaperChoice, Spacing};

#[test]
fn a_combined_choice_is_one_reversible_edit() {
    let (mut library, _, _) = setup();
    let id = page(&library, "a");
    let before = PageStyle::decode("lines=blank;future=keep;spacing=14.17;margin=false;size=A4");
    library.nodes.get_mut(&id).unwrap().style = before.clone();
    let choice = PaperChoice {
        lines: Lines::Grid,
        spacing: Some(Spacing::Wide),
    };
    let edit = library.change(id, |n| choice.apply(&mut n.style));
    assert_eq!(edit.len(), 1);
    library.apply(&edit);
    let style = &library.nodes[&id].style;
    assert_eq!(*style.look(), choice.preview(*before.look()));
    assert_eq!(style.look().lines, Lines::Grid);
    assert_eq!(style.look().spacing, crate::defaults::WIDE_SPACING_PT);
    assert!(style.encode().contains("future=keep"));
    assert!(library
        .change(id, |n| choice.apply(&mut n.style))
        .is_empty());
    library.apply(&[edit[0].reversed()]);
    assert_eq!(library.nodes[&id].style, before);
}

#[test]
fn choosing_kind_keeps_custom_spacing_until_an_explicit_spacing_choice() {
    let mut style = PageStyle::decode("lines=grid;spacing=14.170");
    for lines in [Lines::Blank, Lines::Ruled] {
        PaperChoice {
            lines,
            spacing: None,
        }
        .apply(&mut style);
        assert_eq!(style.look().lines, lines);
        assert!(style.encode().contains("spacing=14.170"));
    }
    for spacing in [Spacing::Narrow, Spacing::Normal, Spacing::Wide] {
        PaperChoice {
            lines: Lines::Ruled,
            spacing: Some(spacing),
        }
        .apply(&mut style);
        assert_eq!(style.look().spacing, spacing.points());
    }
}
