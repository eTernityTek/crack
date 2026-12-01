//! Selecting and copying text in the transcript. GPUI draws text but can't select it,
//! so each piece of transcript text is a [`SelectableText`]: it records what it shows,
//! paints the highlight behind the selected part, and follows the mouse. One selection
//! can run across many pieces, in reading order.

use super::theme;
use gpui::{
    App, Bounds, CursorStyle, DispatchPhase, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, SharedString, StyledText, TextLayout, Window, fill,
    point,
};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ops::Range;
use std::rc::Rc;

/// Where a piece sits in reading order: the transcript entry, then the piece within it.
pub type Key = (usize, usize);

/// A place in the transcript's text: a piece, and a byte offset into it.
type Point = (Key, usize);

/// What a piece puts on the clipboard besides its text.
#[derive(Clone, Default)]
struct Piece {
    text: SharedString,
    /// Drawn beside the text rather than in it (a list bullet or number).
    lead: SharedString,
    /// What separates this piece from the one before it.
    gap: &'static str,
}

#[derive(Default)]
struct State {
    /// The session the pieces belong to; another one starts over.
    owner: String,
    pieces: BTreeMap<Key, Piece>,
    anchor: Option<Point>,
    head: Option<Point>,
    dragging: bool,
}

impl State {
    /// The two ends in reading order, when something is selected.
    fn ends(&self) -> Option<(Point, Point)> {
        let (a, b) = (self.anchor?, self.head?);
        (a != b).then(|| if a < b { (a, b) } else { (b, a) })
    }

    /// The selected bytes of the piece at `key`, which is `len` bytes long.
    fn range_in(&self, key: Key, len: usize) -> Option<Range<usize>> {
        let ((first, from), (last, to)) = self.ends()?;
        if key < first || key > last {
            return None;
        }
        let from = if key == first { from.min(len) } else { 0 };
        let to = if key == last { to.min(len) } else { len };
        (from < to).then_some(from..to)
    }

    fn selected_text(&self) -> Option<String> {
        let ((first, _), (last, _)) = self.ends()?;
        let mut out = String::new();
        for (key, piece) in self.pieces.range(first..=last) {
            let Some(range) = self.range_in(*key, piece.text.len()) else {
                continue;
            };
            // The piece may have changed since the ends were set (a reply still streaming).
            let Some(part) = piece.text.get(range.clone()) else {
                continue;
            };
            if !out.is_empty() {
                out.push_str(piece.gap);
            }
            if range.start == 0 {
                out.push_str(&piece.lead);
            }
            out.push_str(part);
        }
        (!out.is_empty()).then_some(out)
    }
}

/// The word (letters, digits and `_`) around byte `at`; otherwise the one character there.
fn word_at(text: &str, at: usize) -> Range<usize> {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let Some(here) = text[at..].chars().next() else {
        return at..at;
    };
    if !word(here) {
        return at..at + here.len_utf8();
    }
    let start = text[..at]
        .char_indices()
        .rev()
        .take_while(|(_, c)| word(*c))
        .last()
        .map_or(at, |(i, _)| i);
    let end = text[at..]
        .char_indices()
        .find(|(_, c)| !word(*c))
        .map_or(text.len(), |(i, _)| at + i);
    start..end
}

/// The transcript's selection, shared by the view and the pieces on screen.
#[derive(Clone, Default)]
pub struct TextSelection(Rc<RefCell<State>>);

impl TextSelection {
    /// Forgets everything when the transcript shown is another session's.
    pub fn show(&self, owner: &str) {
        let mut state = self.0.borrow_mut();
        if state.owner != owner {
            *state = State {
                owner: owner.to_owned(),
                ..Default::default()
            };
        }
    }

    /// Drops the selection (the pieces stay known).
    pub fn clear(&self) {
        let mut state = self.0.borrow_mut();
        state.anchor = None;
        state.head = None;
        state.dragging = false;
    }

    pub fn is_empty(&self) -> bool {
        self.0.borrow().ends().is_none()
    }

    pub fn text(&self) -> Option<String> {
        self.0.borrow().selected_text()
    }

    /// A selectable piece of text. `gap` goes before it when a copy includes the piece
    /// before; `lead` is what's drawn beside it, such as a list bullet.
    pub fn piece(
        &self,
        key: Key,
        text: impl Into<SharedString>,
        styled: impl FnOnce(StyledText) -> StyledText,
        gap: &'static str,
        lead: impl Into<SharedString>,
    ) -> SelectableText {
        let text = text.into();
        SelectableText {
            key,
            styled: styled(StyledText::new(text.clone())),
            piece: Piece {
                text,
                lead: lead.into(),
                gap,
            },
            selection: self.clone(),
        }
    }

    /// A piece with one style throughout, on its own line when copied.
    pub fn line(&self, key: Key, text: impl Into<SharedString>) -> SelectableText {
        self.piece(key, text, |styled| styled, "\n", "")
    }
}

pub struct SelectableText {
    key: Key,
    styled: StyledText,
    piece: Piece,
    selection: TextSelection,
}

impl IntoElement for SelectableText {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.styled.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.styled
            .prepaint(None, inspector_id, bounds, state, window, cx);
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();
        let selected = {
            let mut state = self.selection.0.borrow_mut();
            state.pieces.insert(self.key, self.piece.clone());
            state.range_in(self.key, self.piece.text.len())
        };
        if let Some(range) = selected {
            paint_highlight(&layout, bounds, range, window);
        }
        window.set_cursor_style(CursorStyle::IBeam, hitbox);
        self.styled
            .paint(None, inspector_id, bounds, state, &mut (), window, cx);

        let (key, text) = (self.key, self.piece.text.clone());
        let (selection, down_layout, down_hitbox) =
            (self.selection.clone(), layout.clone(), hitbox.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !down_hitbox.is_hovered(window)
            {
                return;
            }
            // A click puts the caret between characters; a double click wants the
            // character under the pointer.
            let at = if event.click_count == 2 {
                char_under(&down_layout, event.position).min(text.len())
            } else {
                caret_at(&down_layout, &text, event.position)
            };
            let mut state = selection.0.borrow_mut();
            match event.click_count {
                1 => {
                    if !(event.modifiers.shift && state.anchor.is_some()) {
                        state.anchor = Some((key, at));
                    }
                    state.head = Some((key, at));
                    state.dragging = true;
                }
                // Two clicks take the word, three the whole piece.
                n => {
                    let range = if n == 2 {
                        word_at(&text, at)
                    } else {
                        0..text.len()
                    };
                    state.anchor = Some((key, range.start));
                    state.head = Some((key, range.end));
                    state.dragging = true;
                }
            }
            window.refresh();
        });

        let (selection, move_layout) = (self.selection.clone(), layout);
        let text = self.piece.text.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble
                || event.pressed_button != Some(MouseButton::Left)
                || event.position.y < bounds.top()
                || event.position.y >= bounds.bottom()
            {
                return;
            }
            let mut state = selection.0.borrow_mut();
            if !state.dragging {
                return;
            }
            let head = Some((key, caret_at(&move_layout, &text, event.position)));
            if state.head != head {
                state.head = head;
                window.refresh();
            }
        });

        let selection = self.selection.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            let finished = std::mem::take(&mut selection.0.borrow_mut().dragging);
            // As in other X11 and Wayland apps, selecting also fills the middle-click clipboard.
            if finished && let Some(text) = selection.text() {
                #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                cx.write_to_primary(gpui::ClipboardItem::new_string(text));
                #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
                let _ = (text, cx);
            }
        });
    }
}

/// The byte offset of the character under `at` (or the nearest, outside the text).
fn char_under(layout: &TextLayout, at: gpui::Point<Pixels>) -> usize {
    match layout.index_for_position(at) {
        Ok(i) | Err(i) => i,
    }
}

/// The gap between characters nearest to `at`: past a character's middle, it's the one
/// after it, so a drag takes the characters it mostly covers.
fn caret_at(layout: &TextLayout, text: &str, at: gpui::Point<Pixels>) -> usize {
    let under = char_under(layout, at).min(text.len());
    let Some(next) = text
        .get(under..)
        .and_then(|rest| rest.chars().next())
        .map(|c| under + c.len_utf8())
    else {
        return under;
    };
    match (
        layout.position_for_index(under),
        layout.position_for_index(next),
    ) {
        (Some(from), Some(to)) if from.y == to.y && at.x > from.x + (to.x - from.x) / 2. => next,
        _ => under,
    }
}

/// Paints behind the selected bytes: one rectangle for each row they cover, wrapped
/// rows included.
fn paint_highlight(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    range: Range<usize>,
    window: &mut Window,
) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    let height = layout.line_height();
    let mut color = theme::primary();
    color.a = 0.3;
    let mut y = start.y;
    // Half a row of slack, so rounding can't drop or add a row.
    while y < end.y + height / 2. {
        let left = if y == start.y { start.x } else { bounds.left() };
        let right = if y + height / 2. > end.y {
            end.x
        } else {
            bounds.right()
        };
        if right > left {
            window.paint_quad(fill(
                Bounds::from_corners(point(left, y), point(right, y + height)),
                color,
            ));
        }
        y += height;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(anchor: Point, head: Point) -> State {
        let mut state = State {
            anchor: Some(anchor),
            head: Some(head),
            ..Default::default()
        };
        for (key, text, lead, gap) in [
            ((0, 0), "first line", "", "\n\n"),
            ((0, 1), "a list item", "• ", "\n"),
            ((2, 0), "last one", "", "\n\n"),
        ] {
            state.pieces.insert(
                key,
                Piece {
                    text: text.into(),
                    lead: lead.into(),
                    gap,
                },
            );
        }
        state
    }

    #[test]
    fn copies_part_of_one_piece() {
        let s = state(((0, 0), 6), ((0, 0), 10));
        assert_eq!(s.selected_text().as_deref(), Some("line"));
    }

    #[test]
    fn copies_across_pieces_in_either_direction() {
        let forward = state(((0, 0), 6), ((2, 0), 4));
        let backward = state(((2, 0), 4), ((0, 0), 6));
        let expected = "line\n• a list item\n\nlast";
        assert_eq!(forward.selected_text().as_deref(), Some(expected));
        assert_eq!(backward.selected_text().as_deref(), Some(expected));
    }

    #[test]
    fn a_click_selects_nothing() {
        let s = state(((0, 0), 3), ((0, 0), 3));
        assert_eq!(s.ends(), None);
        assert_eq!(s.selected_text(), None);
    }

    #[test]
    fn highlights_only_the_pieces_between_the_ends() {
        let s = state(((0, 1), 2), ((2, 0), 4));
        assert_eq!(s.range_in((0, 0), 10), None);
        assert_eq!(s.range_in((0, 1), 11), Some(2..11));
        assert_eq!(s.range_in((1, 0), 5), Some(0..5));
        assert_eq!(s.range_in((2, 0), 8), Some(0..4));
    }

    #[test]
    fn a_shrunk_piece_does_not_panic() {
        let s = state(((0, 0), 50), ((2, 0), 99));
        assert_eq!(
            s.selected_text().as_deref(),
            Some("• a list item\n\nlast one")
        );
    }

    #[test]
    fn double_click_takes_the_word() {
        let text = "call sub_00a1(x) now";
        assert_eq!(&text[word_at(text, 7)], "sub_00a1");
        assert_eq!(&text[word_at(text, 13)], "(");
        // A byte inside a two-byte letter still finds its word.
        let accented = "héllo wörld";
        assert_eq!(&accented[word_at(accented, 2)], "héllo");
        assert_eq!(word_at("ab", 2), 2..2);
    }

    #[test]
    fn another_session_starts_over() {
        let selection = TextSelection::default();
        selection.show("one");
        selection.0.borrow_mut().anchor = Some(((0, 0), 0));
        selection.0.borrow_mut().head = Some(((0, 0), 2));
        selection.show("one");
        assert!(!selection.is_empty());
        selection.show("two");
        assert!(selection.is_empty());
    }
}
