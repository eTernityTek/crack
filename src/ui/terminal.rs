//! The terminal pane: a real shell in the window (ctrl-`), drawn from an
//! `alacritty_terminal` grid. It starts in the project directory; keys go to the shell
//! while it has focus, except mage's ctrl-x chords.

use super::theme;
use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode};
use alacritty_terminal::tty;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use gpui::{
    App, Context, FocusHandle, Focusable, FontWeight, HighlightStyle, Hsla, IntoElement,
    KeyDownEvent, ParentElement, Render, ScrollWheelEvent, SharedString, Styled, StyledText,
    Window, div, prelude::*, px,
};
use std::borrow::Cow;
use std::sync::Arc;

/// A line's color runs: byte ranges and their styles.
type Runs = Vec<(std::ops::Range<usize>, HighlightStyle)>;

/// The pane's height.
pub const HEIGHT: f32 = 280.;
const LINE: f32 = 18.;
const PAD: f32 = 10.;

#[derive(Clone)]
struct Listener(tokio::sync::mpsc::UnboundedSender<TermEvent>);

impl EventListener for Listener {
    fn send_event(&self, event: TermEvent) {
        let _ = self.0.send(event);
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Size {
    cols: usize,
    lines: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.lines
    }
    fn screen_lines(&self) -> usize {
        self.lines
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct TerminalPane {
    term: Arc<FairMutex<Term<Listener>>>,
    /// `None` until the first layout (so the shell starts at its real size), or when
    /// it couldn't start (`failed` says why).
    pty: Option<EventLoopSender>,
    failed: Option<String>,
    /// What starting the shell needs, until it starts.
    pending: Option<(
        std::path::PathBuf,
        Listener,
        tokio::sync::mpsc::UnboundedReceiver<TermEvent>,
    )>,
    focus: FocusHandle,
    size: Size,
    pub title: String,
    pub exited: bool,
}

impl TerminalPane {
    pub fn new(cwd: &std::path::Path, cx: &mut Context<Self>) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let listener = Listener(tx);
        let size = Size {
            cols: 100,
            lines: 12,
        };
        let term = Arc::new(FairMutex::new(Term::new(
            Config::default(),
            &size,
            listener.clone(),
        )));
        Self {
            exited: false,
            term,
            pty: None,
            failed: None,
            pending: Some((cwd.to_owned(), listener, rx)),
            focus: cx.focus_handle(),
            size,
            title: String::new(),
        }
    }

    fn spawn(
        cwd: &std::path::Path,
        size: Size,
        cell_width: f32,
        term: Arc<FairMutex<Term<Listener>>>,
        listener: Listener,
        mut rx: tokio::sync::mpsc::UnboundedReceiver<TermEvent>,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<EventLoopSender> {
        let options = tty::Options {
            working_directory: Some(cwd.to_owned()),
            env: [
                ("TERM".to_owned(), "xterm-256color".to_owned()),
                ("COLORTERM".to_owned(), "truecolor".to_owned()),
            ]
            .into_iter()
            .collect(),
            ..Default::default()
        };
        let pty = tty::new(&options, window_size(size, cell_width), 0)?;
        let event_loop = EventLoop::new(term, listener, pty, false, false)?;
        let sender = event_loop.channel();
        event_loop.spawn();
        cx.spawn(async move |this, cx| {
            while let Some(event) = rx.recv().await {
                let gone = this
                    .update(cx, |pane, cx| {
                        match event {
                            TermEvent::Title(title) => pane.title = title,
                            TermEvent::ResetTitle => pane.title.clear(),
                            TermEvent::PtyWrite(text) => pane.write(text.into_bytes()),
                            TermEvent::ClipboardStore(_, text) => {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text))
                            }
                            TermEvent::ChildExit(_) | TermEvent::Exit => pane.exited = true,
                            _ => {}
                        }
                        cx.notify();
                    })
                    .is_err();
                if gone {
                    break;
                }
            }
        })
        .detach();
        Ok(sender)
    }

    fn write(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let bytes = bytes.into();
        if !bytes.is_empty()
            && let Some(pty) = &self.pty
        {
            let _ = pty.send(Msg::Input(bytes));
        }
    }

    /// Fits the grid to the space the pane has, starting the shell the first time.
    fn fit(&mut self, width: f32, cell_width: f32, cx: &mut Context<Self>) {
        let size = Size {
            cols: (((width - 2. * PAD) / cell_width).floor() as usize).max(20),
            lines: (((HEIGHT - 2. * PAD) / LINE).floor() as usize).max(4),
        };
        if let Some((cwd, listener, rx)) = self.pending.take() {
            self.size = size;
            self.term.lock().resize(size);
            match Self::spawn(&cwd, size, cell_width, self.term.clone(), listener, rx, cx) {
                Ok(pty) => self.pty = Some(pty),
                Err(error) => {
                    self.failed = Some(format!("{error:#}"));
                    self.exited = true;
                }
            }
            return;
        }
        if size != self.size {
            self.size = size;
            self.term.lock().resize(size);
            if let Some(pty) = &self.pty {
                let _ = pty.send(Msg::Resize(window_size(size, cell_width)));
            }
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        if let Some(bytes) = key_bytes(&event.keystroke, app_cursor) {
            // Typing brings the view back to the bottom.
            self.term.lock().scroll_display(Scroll::Bottom);
            self.write(bytes);
            cx.stop_propagation();
        }
    }

    fn on_scroll(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        let lines = (event.delta.pixel_delta(px(LINE)).y / px(LINE)).round() as i32;
        if lines != 0 {
            self.term.lock().scroll_display(Scroll::Delta(lines));
            cx.notify();
        }
    }

    /// The visible lines, each as text with its color runs.
    fn lines(&self) -> Vec<(SharedString, Runs)> {
        let term = self.term.lock();
        let content = term.renderable_content();
        let show_cursor =
            content.mode.contains(TermMode::SHOW_CURSOR) && content.display_offset == 0;
        let cursor = content.cursor.point;
        let colors = content.colors;
        let mut lines: Vec<(String, Runs)> = vec![(String::new(), Vec::new()); self.size.lines];
        for indexed in content.display_iter {
            let row = (indexed.point.line.0 + content.display_offset as i32) as usize;
            let Some((text, runs)) = lines.get_mut(row) else {
                continue;
            };
            let cell = &indexed.cell;
            if cell
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let (mut fg, mut bg) = (cell.fg, cell.bg);
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            let mut fg = color(fg, colors, true);
            let mut bg =
                (bg != Color::Named(NamedColor::Background)).then(|| color(bg, colors, false));
            if cell.flags.contains(Flags::DIM) {
                fg.a *= 0.6;
            }
            let at_cursor = show_cursor && indexed.point == cursor;
            if at_cursor {
                bg = Some(theme::primary());
                fg = theme::bg();
            }
            let start = text.len();
            text.push(if cell.c == '\0' { ' ' } else { cell.c });
            let style = HighlightStyle {
                color: Some(fg),
                background_color: bg,
                font_weight: cell.flags.contains(Flags::BOLD).then_some(FontWeight::BOLD),
                ..Default::default()
            };
            match runs.last_mut() {
                Some((range, last)) if *last == style && range.end == start => {
                    range.end = text.len()
                }
                _ => runs.push((start..text.len(), style)),
            }
        }
        lines
            .into_iter()
            .map(|(text, runs)| (SharedString::from(text), runs))
            .collect()
    }
}

impl Drop for TerminalPane {
    fn drop(&mut self) {
        if let Some(pty) = &self.pty {
            let _ = pty.send(Msg::Shutdown);
        }
    }
}

fn window_size(size: Size, cell_width: f32) -> WindowSize {
    WindowSize {
        num_lines: size.lines as u16,
        num_cols: size.cols as u16,
        cell_width: cell_width as u16,
        cell_height: LINE as u16,
    }
}

/// What a key sends to the shell (`None`: not the shell's to take).
fn key_bytes(keystroke: &gpui::Keystroke, app_cursor: bool) -> Option<Vec<u8>> {
    let m = &keystroke.modifiers;
    let arrow = |c: char| -> Vec<u8> {
        let lead = if app_cursor { 'O' } else { '[' };
        format!("\x1b{lead}{c}").into_bytes()
    };
    let named: Option<Vec<u8>> = match keystroke.key.as_str() {
        "enter" => Some(b"\r".to_vec()),
        "backspace" => Some(if m.control {
            b"\x08".to_vec()
        } else {
            b"\x7f".to_vec()
        }),
        "tab" if m.shift => Some(b"\x1b[Z".to_vec()),
        "tab" => Some(b"\t".to_vec()),
        "escape" => Some(b"\x1b".to_vec()),
        "up" => Some(arrow('A')),
        "down" => Some(arrow('B')),
        "right" => Some(arrow('C')),
        "left" => Some(arrow('D')),
        "home" => Some(b"\x1b[H".to_vec()),
        "end" => Some(b"\x1b[F".to_vec()),
        "pageup" => Some(b"\x1b[5~".to_vec()),
        "pagedown" => Some(b"\x1b[6~".to_vec()),
        "delete" => Some(b"\x1b[3~".to_vec()),
        "insert" => Some(b"\x1b[2~".to_vec()),
        "space" if m.control => Some(vec![0]),
        _ => None,
    };
    if named.is_some() {
        return named;
    }
    if m.platform || m.function {
        return None;
    }
    // ctrl-a … ctrl-z and the few punctuation controls.
    if m.control {
        let key = keystroke.key.as_str();
        let mut chars = key.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return None;
        };
        let byte = match c.to_ascii_lowercase() {
            c @ 'a'..='z' => c as u8 - b'a' + 1,
            '[' => 0x1b,
            '\\' => 0x1c,
            ']' => 0x1d,
            '^' | '6' => 0x1e,
            '_' | '-' => 0x1f,
            _ => return None,
        };
        return Some(if m.alt { vec![0x1b, byte] } else { vec![byte] });
    }
    let text = keystroke.key_char.clone().or_else(|| {
        (keystroke.key.chars().count() == 1).then(|| {
            if m.shift {
                keystroke.key.to_uppercase()
            } else {
                keystroke.key.clone()
            }
        })
    })?;
    let mut bytes = Vec::new();
    if m.alt {
        bytes.push(0x1b);
    }
    bytes.extend(text.into_bytes());
    Some(bytes)
}

/// A cell color from the terminal's palette (what programs set), else mage's.
fn color(color: Color, colors: &alacritty_terminal::term::color::Colors, fg: bool) -> Hsla {
    let rgb = |c: Rgb| -> Hsla {
        gpui::rgb(((c.r as u32) << 16) | ((c.g as u32) << 8) | c.b as u32).into()
    };
    match color {
        Color::Spec(c) => rgb(c),
        Color::Named(NamedColor::Foreground | NamedColor::BrightForeground) => theme::text(),
        Color::Named(NamedColor::DimForeground) => theme::muted(),
        Color::Named(NamedColor::Background) => theme::bg(),
        Color::Named(name) => colors[name as usize]
            .map(rgb)
            .unwrap_or_else(|| indexed(name as usize, fg)),
        Color::Indexed(i) => colors[i as usize]
            .map(rgb)
            .unwrap_or_else(|| indexed(i as usize, fg)),
    }
}

/// The standard 256-color palette.
fn indexed(i: usize, fg: bool) -> Hsla {
    const ANSI: [u32; 16] = [
        0x2B243D, 0xFF6B6B, 0x3DDC84, 0xFFB74D, 0x9ED3FF, 0xC4A9FF, 0x7FE3E0, 0xD7CCF4, 0x6E6789,
        0xFF8E8E, 0x6BF0A6, 0xFFCF8E, 0xBFE3FF, 0xDCCBFF, 0xA6F2EF, 0xFFFFFF,
    ];
    let hex = match i {
        0..=15 => ANSI[i],
        16..=231 => {
            let n = i - 16;
            let level = |v: usize| if v == 0 { 0 } else { 55 + v as u32 * 40 };
            (level(n / 36) << 16) | (level((n / 6) % 6) << 8) | level(n % 6)
        }
        232..=255 => {
            let v = 8 + (i as u32 - 232) * 10;
            (v << 16) | (v << 8) | v
        }
        _ => return if fg { theme::text() } else { theme::bg() },
    };
    gpui::rgb(hex).into()
}

impl Focusable for TerminalPane {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TerminalPane {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font = gpui::font(theme::font());
        let font_size = px(13.);
        // A run of glyphs as laid out, which a single glyph's advance can underestimate.
        let sample: SharedString = "m".repeat(100).into();
        let run = gpui::TextRun {
            len: sample.len(),
            font,
            color: theme::text(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let cell_width = f32::from(
            window
                .text_system()
                .shape_line(sample, font_size, &[run], None)
                .width,
        ) / 100.;
        let cell_width = if cell_width > 1. { cell_width } else { 8. };
        self.fit(f32::from(window.viewport_size().width), cell_width, cx);
        let lines = self.lines();
        let mut body = div()
            .id("terminal")
            .key_context("Terminal")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.on_key(event, cx)))
            .on_scroll_wheel(
                cx.listener(|this, event: &ScrollWheelEvent, _, cx| this.on_scroll(event, cx)),
            )
            .on_click(cx.listener(|this, _, window, _| window.focus(&this.focus)))
            .h(px(HEIGHT))
            .w_full()
            .flex_none()
            .p(px(PAD))
            .overflow_hidden()
            .bg(theme::bg())
            .border_t_1()
            .border_color(if self.focus.is_focused(window) {
                theme::primary()
            } else {
                theme::border()
            })
            .font_family(theme::font())
            .text_size(font_size)
            .line_height(px(LINE))
            .text_color(theme::text());
        for (text, runs) in lines {
            body = body.child(
                div()
                    .h(px(LINE))
                    .whitespace_nowrap()
                    .child(StyledText::new(text).with_highlights(runs)),
            );
        }
        if let Some(error) = &self.failed {
            body = body.child(
                div()
                    .text_color(theme::error())
                    .child(format!("Couldn't start a shell: {error}")),
            );
        } else if self.exited {
            body = body.child(
                div()
                    .text_color(theme::muted())
                    .child("The shell exited; ctrl-` starts a new one."),
            );
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::key_bytes;
    use gpui::Keystroke;

    fn keys(text: &str, app_cursor: bool) -> Vec<u8> {
        key_bytes(&Keystroke::parse(text).unwrap(), app_cursor).unwrap_or_default()
    }

    #[test]
    fn keys_become_what_a_terminal_sends() {
        assert_eq!(keys("ctrl-c", false), [3]);
        assert_eq!(keys("ctrl-d", false), [4]);
        assert_eq!(keys("enter", false), b"\r");
        assert_eq!(keys("backspace", false), [0x7f]);
        assert_eq!(keys("up", false), b"\x1b[A");
        assert_eq!(
            keys("up", true),
            b"\x1bOA",
            "application cursor mode (vim, less)"
        );
        assert_eq!(keys("shift-tab", false), b"\x1b[Z");
        assert_eq!(keys("alt-b", false), b"\x1bb");
        assert_eq!(keys("a", false), b"a");
        assert_eq!(keys("shift-a", false), b"A");
        assert_eq!(keys("ctrl-[", false), [0x1b]);
    }
}
