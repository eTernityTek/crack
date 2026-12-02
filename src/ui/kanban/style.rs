//! The kanban's look, after its web pages: rounded panels with a coloured stripe along
//! the top, cards as separate tiles with a soft shadow, rounded pills for labels and
//! counts, round avatars with initials, and small-caps section labels. In mage's
//! colours.

use crate::ui::theme;
use gpui::{
    BoxShadow, Div, FontWeight, Hsla, ParentElement, SharedString, Styled, div, linear_color_stop,
    linear_gradient, point, px,
};

/// How round panels and cards are.
pub const RADIUS: f32 = 8.;

/// A soft shadow under a panel or a card.
pub fn shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: Hsla {
            a: 0.35,
            ..theme::backdrop()
        },
        offset: point(px(0.), px(2.)),
        blur_radius: px(6.),
        spread_radius: px(0.),
    }]
}

/// The stripe along the top of a column or a team: purple fading into green.
pub fn stripe() -> Div {
    div().h(px(3.)).w_full().flex_none().bg(linear_gradient(
        90.,
        linear_color_stop(theme::chip(), 0.),
        linear_color_stop(theme::success(), 1.),
    ))
}

/// A panel: rounded, raised, with a border and a shadow; its stripe on top when asked.
pub fn panel(striped: bool) -> Div {
    let panel = div()
        .flex()
        .flex_col()
        .rounded(px(RADIUS))
        .overflow_hidden()
        .bg(theme::raised())
        .border_1()
        .border_color(theme::border())
        .shadow(shadow());
    if striped {
        panel.child(stripe())
    } else {
        panel
    }
}

/// A card tile inside a column.
pub fn tile() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(6.))
        .px(px(12.))
        .py(px(10.))
        .rounded(px(6.))
        .bg(theme::raised_high())
        .border_1()
        .border_color(theme::raised_max())
        .shadow(shadow())
}

/// A rounded pill with text.
pub fn pill(text: impl Into<SharedString>, background: Hsla, foreground: Hsla) -> Div {
    div()
        .flex_none()
        .px(px(9.))
        .py(px(1.))
        .rounded_full()
        .bg(background)
        .text_color(foreground)
        .text_size(theme::SMALL_SIZE)
        .child(text.into())
}

/// A count, as in a column's header.
pub fn count(n: usize) -> Div {
    pill(n.to_string(), theme::selected_bg(), theme::text_soft())
}

/// Initials in a circle, for a person.
pub fn avatar(name: &str, size: f32) -> Div {
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(theme::selected_bg())
        .border_1()
        .border_color(theme::chip())
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size * 0.42).max(9.)))
        .font_weight(FontWeight::BOLD)
        .text_color(theme::text())
        .child(initials(name))
}

/// "Break Glass Admin" → "BG".
pub fn initials(name: &str) -> String {
    let letters: String = name
        .split_whitespace()
        .filter_map(|w| w.chars().next())
        .take(2)
        .flat_map(char::to_uppercase)
        .collect();
    if letters.is_empty() {
        "?".into()
    } else {
        letters
    }
}

/// A small-caps label over a group of settings or a part of a card.
pub fn label(text: impl Into<SharedString>) -> Div {
    let text: SharedString = text.into();
    div()
        .text_size(theme::SMALL_SIZE)
        .font_weight(FontWeight::BOLD)
        .text_color(theme::muted())
        .child(SharedString::from(text.to_uppercase()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn initials_are_the_first_two_words() {
        assert_eq!(super::initials("Break Glass Admin"), "BG");
        assert_eq!(super::initials("ada"), "A");
        assert_eq!(super::initials("  "), "?");
    }
}
