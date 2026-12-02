//! Settings forms (single sign-on, services, Jira, board settings): a list of fields
//! filled from the API's JSON and saved back as JSON with the same names.

use super::{KanbanView, button};
use crate::ui::input::TextInput;
use crate::ui::theme;
use gpui::{
    App, Context, Entity, FontWeight, ParentElement, SharedString, Styled, div, prelude::*, px,
};
use serde_json::{Map, Value, json};

#[derive(Clone)]
pub enum Kind {
    Text,
    /// Never shown back: blank keeps what's stored.
    Secret,
    Multiline,
    Check,
    /// (value, label) choices.
    Choice(Vec<(String, String)>),
}

#[derive(Clone)]
pub struct Spec {
    pub key: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub kind: Kind,
}

pub const fn text(key: &'static str, label: &'static str, help: &'static str) -> Spec {
    Spec {
        key,
        label,
        help,
        kind: Kind::Text,
    }
}

pub const fn secret(key: &'static str, label: &'static str, help: &'static str) -> Spec {
    Spec {
        key,
        label,
        help,
        kind: Kind::Secret,
    }
}

pub const fn multiline(key: &'static str, label: &'static str, help: &'static str) -> Spec {
    Spec {
        key,
        label,
        help,
        kind: Kind::Multiline,
    }
}

pub const fn check(key: &'static str, label: &'static str, help: &'static str) -> Spec {
    Spec {
        key,
        label,
        help,
        kind: Kind::Check,
    }
}

pub fn choice(
    key: &'static str,
    label: &'static str,
    help: &'static str,
    options: &[(&str, &str)],
) -> Spec {
    Spec {
        key,
        label,
        help,
        kind: Kind::Choice(
            options
                .iter()
                .map(|(v, l)| (v.to_string(), l.to_string()))
                .collect(),
        ),
    }
}

enum State {
    Input(Entity<TextInput>),
    Check(bool),
    Choice(String),
}

pub struct Form {
    fields: Vec<(Spec, State)>,
}

impl Form {
    /// The form, filled from `values` (a JSON object; `has_<key>` says a secret is stored).
    pub fn new(specs: &[Spec], values: &Value, cx: &mut Context<KanbanView>) -> Form {
        let fields = specs
            .iter()
            .map(|spec| {
                let value = &values[spec.key];
                let text = match value {
                    Value::String(s) => s.clone(),
                    Value::Array(items) => items
                        .iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join("\n"),
                    Value::Null => String::new(),
                    other => other.to_string(),
                };
                let state = match &spec.kind {
                    Kind::Check => State::Check(value.as_bool().unwrap_or(false)),
                    Kind::Choice(options) => State::Choice(if text.is_empty() {
                        options.first().map(|o| o.0.clone()).unwrap_or_default()
                    } else {
                        text
                    }),
                    kind => {
                        let stored = values[format!("has_{}", spec.key)]
                            .as_bool()
                            .unwrap_or(false);
                        let placeholder = match kind {
                            Kind::Secret if stored => "•••••••• (leave blank to keep)".to_owned(),
                            Kind::Secret => "not set".to_owned(),
                            _ => spec.label.to_owned(),
                        };
                        let multiline = matches!(kind, Kind::Multiline);
                        let secret = matches!(kind, Kind::Secret);
                        State::Input(cx.new(|cx| {
                            let mut input = TextInput::new(multiline, placeholder, cx);
                            if !secret {
                                input.set_text(text, cx);
                            }
                            input.set_masked(secret, cx);
                            input
                        }))
                    }
                };
                (spec.clone(), state)
            })
            .collect();
        Form { fields }
    }

    /// What to send: text as strings, a ticked box as `"on"` (left out when not ticked).
    pub fn values(&self, cx: &App) -> Value {
        let mut out = Map::new();
        for (spec, state) in &self.fields {
            match state {
                State::Input(input) => {
                    out.insert(spec.key.into(), json!(input.read(cx).text()));
                }
                State::Check(true) => {
                    out.insert(spec.key.into(), json!("on"));
                }
                State::Check(false) => {}
                State::Choice(value) => {
                    out.insert(spec.key.into(), json!(value));
                }
            }
        }
        Value::Object(out)
    }

    fn toggle(&mut self, index: usize) {
        if let Some((_, State::Check(on))) = self.fields.get_mut(index) {
            *on = !*on;
        }
    }

    fn pick(&mut self, index: usize, value: String) {
        if let Some((_, State::Choice(current))) = self.fields.get_mut(index) {
            *current = value;
        }
    }
}

impl KanbanView {
    /// Sets up form `name` from `specs` and `values`.
    pub(crate) fn set_form(
        &mut self,
        name: &str,
        specs: &[Spec],
        values: &Value,
        cx: &mut Context<Self>,
    ) {
        let form = Form::new(specs, values, cx);
        self.forms.insert(name.to_owned(), form);
    }

    /// Form `name`'s fields, with a button that sends them (`method` to `path`).
    pub(crate) fn render_form(
        &mut self,
        name: &str,
        save_label: &'static str,
        method: &'static str,
        path: String,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let Some(form) = self.forms.get(name) else {
            return div().text_color(theme::muted()).child("Loading…");
        };
        let mut body = div().flex().flex_col().gap(px(8.)).max_w(px(760.));
        for (index, (spec, state)) in form.fields.iter().enumerate() {
            let mut row = div().flex().flex_col().gap(px(2.));
            let label = div()
                .text_size(theme::SMALL_SIZE)
                .font_weight(FontWeight::BOLD)
                .text_color(theme::text_soft())
                .child(spec.label);
            let id: SharedString = format!("{name}-{}", spec.key).into();
            match state {
                State::Input(input) => {
                    row = row.child(label).child(super::field_block(input));
                }
                State::Check(on) => {
                    let form_name = name.to_owned();
                    row = row.child(
                        div()
                            .id(id)
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(form) = this.forms.get_mut(&form_name) {
                                    form.toggle(index);
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_color(if *on {
                                        theme::success()
                                    } else {
                                        theme::muted()
                                    })
                                    .child(if *on { "☑" } else { "☐" }),
                            )
                            .child(div().text_color(theme::text()).child(spec.label)),
                    );
                }
                State::Choice(current) => {
                    let Kind::Choice(options) = &spec.kind else {
                        continue;
                    };
                    let mut choices = div().flex().flex_row().flex_wrap().gap(px(6.));
                    for (n, (value, text)) in options.iter().enumerate() {
                        let picked = value == current;
                        let (form_name, value) = (name.to_owned(), value.clone());
                        choices = choices.child(
                            div()
                                .id(SharedString::from(format!("{id}-{n}")))
                                .px(px(8.))
                                .py(px(3.))
                                .cursor_pointer()
                                .bg(if picked {
                                    theme::selected_bg()
                                } else {
                                    theme::raised_high()
                                })
                                .text_color(if picked {
                                    theme::text()
                                } else {
                                    theme::muted()
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(form) = this.forms.get_mut(&form_name) {
                                        form.pick(index, value.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(text.clone()),
                        );
                    }
                    row = row.child(label).child(choices);
                }
            }
            if !spec.help.is_empty() {
                row = row.child(
                    div()
                        .text_size(theme::SMALL_SIZE)
                        .text_color(theme::muted())
                        .child(spec.help),
                );
            }
            body = body.child(row);
        }
        let form_name = name.to_owned();
        body.child(div().pt(px(6.)).child(
            button(SharedString::from(format!("{name}-save")), save_label).on_click(cx.listener(
                move |this, _, _, cx| {
                    let Some(form) = this.forms.get(&form_name) else {
                        return;
                    };
                    let body = form.values(cx);
                    this.act(method, path.clone(), body, cx);
                },
            )),
        ))
    }
}
