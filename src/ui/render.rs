//! Drawing the window: home screen, transcript, prompt, sidebar and overlays.

use super::picker::PickerKind;
use super::theme;
use super::view::MageView;
use super::*;
use crate::context;
use crate::providers::Effort;
use crate::session::{Entry, ToolState};
use crate::tools::{Agent, DisplayKind, ToolMeta};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Animation, AnimationExt as _, AnyElement, Context, FontWeight, Hsla, InteractiveElement,
    IntoElement, MouseButton, ParentElement, Render, ScrollWheelEvent, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};
use gpui::{ListOffset, list};
use std::time::{Duration, Instant};

/// Three pulsing dots, drawn rather than typed so they show in any font.
fn spinner(id: impl Into<gpui::ElementId>, color: Hsla) -> AnyElement {
    div()
        .flex_none()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(3.))
        .h(px(14.))
        .with_animation(
            id,
            Animation::new(Duration::from_millis(1200)).repeat(),
            move |mut el, delta| {
                for i in 0..3 {
                    // Each dot brightens in turn.
                    let phase = (delta * 3. - i as f32).rem_euclid(3.);
                    let mut dot = color;
                    dot.a = if phase < 1. { 1. - phase * 0.65 } else { 0.35 };
                    el = el.child(div().size(px(5.)).rounded_full().bg(dot));
                }
                el
            },
        )
        .into_any_element()
}

pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn tool_icon(name: &str) -> &'static str {
    match name {
        "read" | "list" | "skill" => "→",
        "glob" | "grep" => "✱",
        "webfetch" => "%",
        "write" | "edit" => "←",
        "bash" => "$",
        "todowrite" => "⚙",
        _ => "⚙",
    }
}

impl MageView {
    fn model_label(&self) -> (String, String) {
        match self.selection.model.as_deref() {
            Some(model_ref) => {
                let (provider, model) = model_ref.split_once('/').unwrap_or(("", model_ref));
                let provider_name = self
                    .ws
                    .registry
                    .find(provider)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| provider.to_owned());
                (model.to_owned(), provider_name)
            }
            None if self.discovering => ("looking for models…".into(), String::new()),
            None => ("no model configured".into(), String::new()),
        }
    }

    fn location(&self) -> String {
        let mut cache = self.location_cache.borrow_mut();
        if let Some((at, dir, text)) = cache.as_ref()
            && *dir == self.ws.cwd
            && at.elapsed() < Duration::from_secs(2)
        {
            return text.clone();
        }
        let text = match context::git_branch(&self.ws.cwd) {
            Some(branch) => format!("{}:{branch}", self.ws.short_cwd()),
            None => self.ws.short_cwd(),
        };
        *cache = Some((Instant::now(), self.ws.cwd.clone(), text.clone()));
        text
    }

    /// The working directory (and branch), with a button that picks another folder.
    fn render_location(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id(id)
            .flex()
            .flex_row()
            .gap(px(6.))
            .min_w_0()
            .cursor_pointer()
            .text_color(theme::muted())
            .hover(|d| d.text_color(theme::text()))
            .child(div().min_w_0().truncate().child(self.location()))
            .child(
                div()
                    .flex_none()
                    .text_color(theme::secondary())
                    .child("change\u{2026}"),
            )
            .on_click(cx.listener(|this, _, _, cx| this.pick_working_dir(cx)))
            .into_any_element()
    }

    /// The logo: the M and the MAGE wordmark. Up to 260px tall, smaller on
    /// short windows so the prompt stays in view. The PNG is 2x for HiDPI screens.
    fn render_logo(&self, window: &Window) -> AnyElement {
        static LOGO: std::sync::LazyLock<std::sync::Arc<gpui::Image>> =
            std::sync::LazyLock::new(|| {
                std::sync::Arc::new(gpui::Image::from_bytes(
                    gpui::ImageFormat::Png,
                    include_bytes!("../../assets/logo.png").to_vec(),
                ))
            });
        // The asset is 701x520.
        // Smaller while the welcome needs the room.
        let share = if self.welcome { 0.16 } else { 0.32 };
        let height = (window.viewport_size().height * share).clamp(px(90.), px(260.));
        gpui::img(LOGO.clone())
            .h(height)
            .w(height * (701. / 520.))
            .into_any_element()
    }

    fn render_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let agent = self.selection.agent;
        let agent_color = theme::agent_color(agent);
        let (model, provider) = self.model_label();

        // Each part of the line is a button: agent cycles, model and effort open pickers.
        let has_model = self.selection.model.is_some();
        let mut meta = div()
            .flex()
            .flex_row()
            .gap(px(6.))
            .text_size(theme::SMALL_SIZE)
            .child(
                div()
                    .id("meta-agent")
                    .text_color(agent_color)
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child(agent.name())
                    .on_click(cx.listener(|this, _, _, cx| this.cycle_agent(cx))),
            )
            .child(div().text_color(theme::muted()).child("·"))
            .child(
                div()
                    .id("meta-model")
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child(
                        div()
                            .text_color(if has_model {
                                theme::text()
                            } else {
                                theme::warning()
                            })
                            .child(if has_model {
                                model
                            } else {
                                "Connect a provider…".into()
                            }),
                    )
                    .child(div().text_color(theme::muted()).child(provider))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if has_model {
                            this.open_picker(PickerKind::Model, window, cx)
                        } else {
                            this.open_providers(None, window, cx)
                        }
                    })),
            );
        // "default" means medium where the model has it; show what will be sent.
        let is_default = self.selection.effort == Effort::Default;
        let resolves_to_medium = is_default
            && self
                .selection
                .model
                .as_deref()
                .and_then(|m| self.ws.registry.resolve(m).ok())
                .is_some_and(|(p, _)| p.endpoint.has_medium_effort());
        let effort_label = if resolves_to_medium {
            "medium".to_owned()
        } else if is_default {
            "effort".to_owned()
        } else {
            self.selection.effort.as_str().to_owned()
        };
        meta = meta
            .child(div().text_color(theme::muted()).child("·"))
            .child(
                div()
                    .id("meta-effort")
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .when(is_default && !resolves_to_medium, |d| {
                        d.text_color(theme::muted())
                    })
                    // An effort that will be sent looks the same whether chosen or defaulted.
                    .when(!is_default || resolves_to_medium, |d| {
                        d.text_color(theme::warning()).font_weight(FontWeight::BOLD)
                    })
                    .child(effort_label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_picker(PickerKind::Effort, window, cx)
                    })),
            );

        // Talking: click to say a prompt (ctrl-x v); what the assistant is doing.
        let listening = self.voice.listening.is_some();
        meta = meta
            .child(div().text_color(theme::muted()).child("·"))
            .child(
                div()
                    .id("meta-voice")
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .text_color(if listening {
                        theme::error()
                    } else {
                        theme::muted()
                    })
                    .child(if listening { "listening…" } else { "talk" })
                    .on_click(cx.listener(|this, _, window, cx| this.listen(window, cx))),
            );
        if self.voice.assistant.is_some() {
            meta = meta.child(
                div()
                    .id("meta-voice-on")
                    .cursor_pointer()
                    .text_color(theme::success())
                    .child("voice on")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.voice_command("off", window, cx)),
                    ),
            );
        }

        // The permission mode, when it isn't the normal one.
        match self.selection.mode {
            crate::policy::Mode::Normal => {}
            crate::policy::Mode::AcceptEdits => {
                meta = meta
                    .child(div().text_color(theme::muted()).child("·"))
                    .child(div().text_color(theme::warning()).child("accept edits"));
            }
            crate::policy::Mode::Review => {
                meta = meta
                    .child(div().text_color(theme::muted()).child("·"))
                    .child(div().text_color(theme::secondary()).child("review edits"));
            }
            #[cfg(feature = "yolo")]
            crate::policy::Mode::Yolo => {
                meta = meta
                    .child(div().text_color(theme::muted()).child("·"))
                    .child(
                        div()
                            .text_color(theme::error())
                            .font_weight(FontWeight::BOLD)
                            .child("YOLO"),
                    );
            }
        }

        let mut column = div().flex().flex_col().w_full();

        if let Some(card) = self.render_approval(window, cx) {
            column = column.child(card);
        } else if let Some(status) = self.render_status_line() {
            column = column.child(status);
        }

        // Slash-command completion, above the prompt.
        if !self.autocomplete.is_empty() {
            let mut list = div()
                .flex()
                .flex_col()
                .bg(theme::raised_high())
                .py(px(4.))
                .mb(px(4.));
            for (i, item) in self.autocomplete.iter().take(10).enumerate() {
                let selected = i == self.ac_selected;
                list = list.child(
                    div()
                        .id(("ac", i))
                        .flex()
                        .flex_row()
                        .gap(px(12.))
                        .pr(px(16.))
                        .when(selected, |d| d.bg(theme::selected_bg()))
                        .child(
                            div()
                                .w(px(3.))
                                .h(px(20.))
                                .when(selected, |d| d.bg(theme::primary())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .min_w(px(160.))
                                .text_color(if item.skill {
                                    theme::secondary()
                                } else {
                                    theme::text()
                                })
                                .child(item.label.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::muted())
                                .child(item.description.clone()),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.ac_selected = i;
                            let item = this.autocomplete[i].clone();
                            this.autocomplete.clear();
                            this.input
                                .update(cx, |input, cx| input.set_text(item.insert.clone(), cx));
                            this.focus_prompt(window, cx);
                        })),
                );
            }
            column = column.child(list);
        }

        // Messages sent to the running turn that the model hasn't read yet.
        let pending: Vec<String> = self
            .running
            .as_ref()
            .map(|r| r.asides.lock().unwrap().clone())
            .unwrap_or_default();
        if !pending.is_empty() {
            let mut list = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .pb(px(6.))
                .text_size(theme::SMALL_SIZE)
                .child(div().text_color(theme::muted()).child(
                    "Sending: the model reads it before its next step (a running command finishes first)",
                ));
            for text in pending {
                list = list.child(
                    div()
                        .px(px(10.))
                        .py(px(3.))
                        .bg(theme::raised())
                        .text_color(theme::text_soft())
                        .truncate()
                        .child(text),
                );
            }
            column = column.child(list);
        }

        // Messages waiting for the running turn to end.
        if !self.queued.is_empty() {
            let mut list = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .pb(px(6.))
                .text_size(theme::SMALL_SIZE)
                .child(div().text_color(theme::muted()).child(
                    "Queued, sent when this turn ends (ctrl-enter on an empty prompt sends it now)",
                ));
            for (i, text) in self.queued.iter().enumerate() {
                list = list.child(
                    div()
                        .id(("queued", i))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .px(px(10.))
                        .py(px(3.))
                        .bg(theme::raised())
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme::text_soft())
                                .child(text.replace('\n', " ")),
                        )
                        .child(
                            div()
                                .id(("unqueue", i))
                                // Red and larger than the row's text, so it's easy to find.
                                .flex_none()
                                .px(px(6.))
                                .rounded(px(4.))
                                .text_size(px(18.))
                                .line_height(px(18.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme::error())
                                .hover(|d| d.bg(theme::raised_high()))
                                .cursor_pointer()
                                .child("\u{00d7}")
                                .on_click(cx.listener(move |this, _, _, cx| this.unqueue(i, cx))),
                        ),
                );
            }
            column = column.child(list);
        }

        column = column.child(
            div()
                .key_context("Prompt")
                .on_action(cx.listener(|this, _: &Tab, window, cx| {
                    if this.autocomplete.is_empty() {
                        this.cycle_agent(cx);
                    } else {
                        let item = this.autocomplete[this.ac_selected].clone();
                        this.autocomplete.clear();
                        this.input
                            .update(cx, |input, cx| input.set_text(item.insert.clone(), cx));
                        this.focus_prompt(window, cx);
                    }
                }))
                .flex()
                .flex_row()
                .bg(theme::prompt_bg())
                .border_l_2()
                .border_color(agent_color)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .px(px(16.))
                        .pt(px(12.))
                        .pb(px(10.))
                        .gap(px(10.))
                        .children(self.render_attachments(cx))
                        .children(self.render_goal())
                        .child(self.input.clone())
                        .child(meta),
                ),
        );

        // The line under the prompt.
        let left: AnyElement = if !self.session.is_empty() && self.session.context_tokens > 0 {
            let tokens = self.session.context_tokens;
            let percent = self
                .ws
                .registry
                .caps(self.selection.model.as_deref().unwrap_or(""))
                .context
                .map(|w| format!(" ({}%)", tokens * 100 / w))
                .unwrap_or_default();
            div()
                .text_color(theme::muted())
                .child(format!("{}{percent}", thousands(tokens)))
                .into_any_element()
        } else {
            // The directory is in the footer and sidebar; here it would crowd out the hints.
            div().flex_1().into_any_element()
        };
        let key = |k: &'static str, label: &'static str| {
            div()
                .id(k)
                .flex()
                .flex_row()
                .gap(px(6.))
                .cursor_pointer()
                .hover(|d| d.underline())
                .child(div().text_color(theme::text()).child(k))
                .child(div().text_color(theme::muted()).child(label))
        };
        column = column.child(
            div()
                .flex()
                .flex_row()
                .justify_between()
                .pt(px(8.))
                .gap(px(18.))
                .text_size(theme::SMALL_SIZE)
                .child(left)
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .flex_row()
                        .gap(px(18.))
                        .child(
                            key("tab", "agents")
                                .on_click(cx.listener(|this, _, _, cx| this.cycle_agent(cx))),
                        )
                        .child(key("ctrl+,", "settings").on_click(
                            cx.listener(|this, _, window, cx| this.open_settings_page(window, cx)),
                        ))
                        .child(key("ctrl+~", "terminal").on_click(
                            cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx)),
                        )),
                ),
        );
        let _ = window;
        column.into_any_element()
    }

    fn render_home(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut status = div()
            .flex_none()
            .flex()
            .flex_row()
            .gap(px(18.))
            .text_color(theme::muted());
        let agents_files = self.ws.instructions.len();
        status = status.child(
            div()
                .flex()
                .flex_row()
                .gap(px(6.))
                .child(
                    div()
                        .text_color(if agents_files > 0 {
                            theme::success()
                        } else {
                            theme::muted()
                        })
                        .child("⊙"),
                )
                .child(format!(
                    "{agents_files} instruction file{}",
                    if agents_files == 1 { "" } else { "s" }
                )),
        );
        status = status.child(format!(
            "{} skill{}",
            self.ws.skills.len(),
            if self.ws.skills.len() == 1 { "" } else { "s" }
        ));
        if let Some((label, color)) = self.mcp_summary() {
            status = status.child(
                div()
                    .id("mcp-status")
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.underline())
                    .child(div().text_color(color).child("⊙"))
                    .child(label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_picker(PickerKind::Mcp, window, cx)
                    })),
            );
        }

        // With nothing connected, the way forward is a button, not instructions.
        let mut hint = div()
            .min_h(px(40.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(10.));
        if self.selection.model.is_none() && !self.discovering {
            hint = hint
                .child(
                    div()
                        .text_color(theme::text_soft())
                        .child("Connect a model provider to get started."),
                )
                .child(
                    div()
                        .id("connect-cta")
                        .px(px(18.))
                        .py(px(7.))
                        .rounded(px(4.))
                        .bg(theme::chip())
                        .text_color(theme::on_chip())
                        .font_weight(FontWeight::BOLD)
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::selected_bg()))
                        .child("Connect a provider  →")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_providers(None, window, cx)
                        })),
                )
                .child(
                    div()
                        .text_size(theme::SMALL_SIZE)
                        .text_color(theme::muted())
                        .child(if cfg!(feature = "china") {
                            "Anthropic, OpenAI, Gemini, Bedrock, Vertex AI, Azure, Qwen, Kimi, Z.ai, Ollama, …"
                        } else if cfg!(feature = "cloud") {
                            "Anthropic, OpenAI, Gemini, Bedrock, Vertex AI, Azure, OpenRouter, Ollama, …"
                        } else {
                            "Air-gapped build: Ollama, LM Studio, or any self-hosted OpenAI-compatible server"
                        }),
                );
        }

        // No room for the logo in a short window.
        let short = window.viewport_size().height < px(620.);
        div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(24.))
            // The logo and what's under it sit just above the prompt. They get any
            // spare room first and scroll only when there isn't enough, so the prompt
            // below them always stays on screen.
            .child(
                div()
                    .id("home-top")
                    .flex_auto()
                    .w_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_none()
                            .w_full()
                            .flex()
                            .flex_col()
                            .when(!short, |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .justify_center()
                                        .child(self.render_logo(window)),
                                )
                                .child(div().h(px(32.)))
                            })
                            .child(if self.welcome {
                                self.render_welcome(cx)
                            } else {
                                self.render_recent(cx)
                            }),
                    ),
            )
            .child(
                div().flex_none().flex().flex_row().justify_center().child(
                    div()
                        .w_full()
                        .min_w_0()
                        .max_w(px(780.))
                        .overflow_hidden()
                        .child(self.render_prompt(window, cx)),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .pt(px(16.))
                    .child(div().max_w(px(780.)).child(hint)),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_between()
                    .gap(px(24.))
                    .py(px(12.))
                    .text_size(theme::SMALL_SIZE)
                    .child(status)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(18.))
                            .min_w_0()
                            .child(self.render_location("start-location", cx))
                            .child(div().text_color(theme::muted()).child(
                                if cfg!(feature = "china") {
                                    concat!("v", env!("CARGO_PKG_VERSION")).to_owned()
                                } else {
                                    format!(
                                        "v{} · {}",
                                        env!("CARGO_PKG_VERSION"),
                                        crate::providers::registry::build_flavor()
                                    )
                                },
                            )),
                    ),
            )
            .into_any_element()
    }

    fn render_tool(
        &self,
        index: usize,
        id: &str,
        name: &str,
        state: ToolState,
        meta: &ToolMeta,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let expanded = self.expanded.contains(id);
        let failed = state == ToolState::Error;
        let running = matches!(state, ToolState::Pending | ToolState::Running);

        let block = !failed
            && !running
            && matches!(
                meta.kind,
                DisplayKind::Shell | DisplayKind::Diff | DisplayKind::Write | DisplayKind::Todos
            );
        if !block {
            let color = if failed {
                theme::error()
            } else {
                theme::muted()
            };
            let icon: AnyElement = if state == ToolState::Waiting {
                // Waiting on the approval card above the prompt.
                div()
                    .text_color(theme::warning())
                    .font_weight(FontWeight::BOLD)
                    .child("?")
                    .into_any_element()
            } else if running {
                spinner(("tool-spin", index), theme::muted())
            } else if failed {
                div()
                    .text_color(theme::error())
                    .child("✗")
                    .into_any_element()
            } else {
                div().child(tool_icon(name)).into_any_element()
            };
            let mut row =
                div()
                    .id(("tool", index))
                    .flex()
                    .flex_col()
                    .pl(px(24.))
                    .text_color(color)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(div().w(px(22.)).flex_none().child(icon))
                            .child(
                                div().flex_1().min_w_0().truncate().child(
                                    self.text_selection.line((index, 0), meta.title.clone()),
                                ),
                            ),
                    );
            // A running subagent's live status; a finished one links to its transcript.
            if running
                && name == "task"
                && let Some(status) = &meta.detail
            {
                row = row.child(
                    div()
                        .pl(px(30.))
                        .text_size(theme::SMALL_SIZE)
                        .truncate()
                        .child(status.clone()),
                );
            }
            // Generated images, under their call; a click opens one full size.
            if meta.kind == DisplayKind::Media
                && !running
                && !failed
                && let Some(files) = &meta.detail
            {
                let mut gallery = div()
                    .pl(px(30.))
                    .pt(px(6.))
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap(px(8.));
                for (n, file) in files.lines().enumerate() {
                    let path = std::path::PathBuf::from(file);
                    if matches!(
                        path.extension().and_then(|e| e.to_str()),
                        Some("mp4" | "webm" | "mov")
                    ) {
                        let player = self
                            .players
                            .borrow_mut()
                            .entry(path.clone())
                            .or_insert_with(|| {
                                cx.new(|cx| super::video::VideoPlayer::new(path, cx))
                            })
                            .clone();
                        gallery = gallery.child(player);
                        continue;
                    }
                    let url = format!("file://{file}");
                    gallery = gallery.child(
                        div()
                            .id(("media", index * 8 + n))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| cx.open_url(&url))
                            .child(
                                gpui::StyledImage::object_fit(
                                    gpui::img(std::path::PathBuf::from(file)),
                                    gpui::ObjectFit::Contain,
                                )
                                .w(px(320.))
                                .h(px(320.)),
                            ),
                    );
                }
                row = row.child(gallery);
            }
            if !running && let Some(link) = meta.link.clone() {
                return row
                    .child(
                        div()
                            .pl(px(30.))
                            .text_size(theme::SMALL_SIZE)
                            .text_color(theme::secondary())
                            .child("open transcript \u{203a}"),
                    )
                    .cursor_pointer()
                    .hover(|d| d.text_color(theme::text()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_transcript(link.clone(), window, cx)
                    }))
                    .into_any_element();
            }
            if failed && let Some(detail) = &meta.detail {
                let shown: String = if expanded {
                    detail.clone()
                } else {
                    detail
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(200)
                        .collect()
                };
                row = row.child(
                    div()
                        .pl(px(24.))
                        .text_color(theme::error())
                        .child(self.text_selection.line((index, 1), shown)),
                );
            }
            let id = id.to_owned();
            return row
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.text_selection.is_empty() {
                        return;
                    }
                    if !this.expanded.remove(&id) {
                        this.expanded.insert(id.clone());
                    }
                    cx.notify();
                }))
                .into_any_element();
        }

        let detail = meta.detail.clone().unwrap_or_default();
        let is_diff = meta.kind == DisplayKind::Diff;
        let lines: Vec<&str> = detail
            .lines()
            .filter(|l| !(is_diff && (l.starts_with("---") || l.starts_with("+++"))))
            .collect();
        let limit = if expanded { usize::MAX } else { 10 };
        let header = match meta.kind {
            DisplayKind::Write => format!("# {}", meta.title),
            DisplayKind::Diff => format!("← {}", meta.title),
            DisplayKind::Todos => "# Todos".to_owned(),
            _ => meta.title.clone(),
        };
        let mut body = div().flex().flex_col().text_size(theme::SMALL_SIZE);
        let mut shown = 0;
        for line in lines.iter() {
            if shown >= limit {
                break;
            }
            shown += 1;
            let text = self.text_selection.line(
                (index, shown),
                if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.to_string()
                },
            );
            let el = match meta.kind {
                DisplayKind::Diff if line.starts_with('+') => div()
                    .bg(theme::diff_added_bg())
                    .text_color(theme::diff_added())
                    .child(text),
                DisplayKind::Diff if line.starts_with('-') => div()
                    .bg(theme::diff_removed_bg())
                    .text_color(theme::diff_removed())
                    .child(text),
                DisplayKind::Diff if line.starts_with("@@") => {
                    div().text_color(theme::diff_context()).child(text)
                }
                DisplayKind::Todos => {
                    let color = if line.starts_with("[✓]") {
                        theme::success()
                    } else if line.starts_with("[•]") {
                        theme::warning()
                    } else {
                        theme::text_soft()
                    };
                    div().text_color(color).child(text)
                }
                DisplayKind::Write => div().text_color(theme::text_soft()).child(text),
                _ => div().text_color(theme::muted()).child(text),
            };
            body = body.child(el);
        }
        let hidden = lines.len().saturating_sub(shown);
        if hidden > 0 && !expanded {
            body = body.child(
                div()
                    .text_color(theme::muted())
                    .child(format!("… {hidden} more lines (click to expand)")),
            );
        }
        let id = id.to_owned();
        div()
            .id(("tool", index))
            .flex()
            .flex_col()
            .gap(px(6.))
            .ml(px(24.))
            .bg(theme::raised())
            .px(px(16.))
            .py(px(10.))
            .cursor_pointer()
            .child(
                div()
                    .text_color(theme::muted())
                    .child(self.text_selection.line((index, 0), header)),
            )
            .when(!detail.is_empty(), |d| d.child(body))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.text_selection.is_empty() {
                    return;
                }
                if !this.expanded.remove(&id) {
                    this.expanded.insert(id.clone());
                }
                cx.notify();
            }))
            .into_any_element()
    }

    fn render_entry(&self, index: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        match entry {
            Entry::User {
                text,
                agent,
                skill,
                images,
            } => {
                let mut content = div().flex().flex_col().gap(px(8.));
                if let Some(skill) = skill {
                    content = content.child(
                        div()
                            .flex()
                            .flex_row()
                            .text_size(theme::SMALL_SIZE)
                            .child(
                                div()
                                    .px(px(6.))
                                    .bg(theme::chip())
                                    .text_color(theme::on_chip())
                                    .font_weight(FontWeight::BOLD)
                                    .child("skill"),
                            )
                            .child(
                                div()
                                    .px(px(6.))
                                    .bg(theme::raised_max())
                                    .text_color(theme::text_soft())
                                    .child(skill.clone()),
                            ),
                    );
                }
                if !images.is_empty() {
                    let mut chips = div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.))
                        .text_size(theme::SMALL_SIZE);
                    for name in images {
                        chips = chips.child(
                            div()
                                .px(px(6.))
                                .bg(theme::raised_max())
                                .text_color(theme::text_soft())
                                .child(format!("\u{25a3} {name}")),
                        );
                    }
                    content = content.child(chips);
                }
                let copy = text.clone();
                div()
                    .id(("user", index))
                    .bg(theme::raised())
                    .border_l_2()
                    .border_color(theme::agent_color(*agent))
                    .px(px(16.))
                    .py(px(10.))
                    .hover(|d| d.bg(theme::raised_high()))
                    .child(
                        content.child(
                            div()
                                .text_color(theme::text())
                                .child(self.text_selection.line((index, 0), text.clone())),
                        ),
                    )
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        // A drag that selected text isn't a click on the message.
                        if this.text_selection.is_empty() {
                            this.rewind_to(index, window, cx)
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| this.copy_text(copy.clone(), cx)),
                    )
                    .into_any_element()
            }
            Entry::Text { text } => div()
                .pl(px(24.))
                .child(super::markdown::render(
                    &self.markdown(text),
                    theme::md_text(),
                    &self.text_selection,
                    index,
                ))
                .into_any_element(),
            Entry::Thinking { text, done } => {
                let key = format!("thinking-{index}");
                let expanded = self.expanded.contains(&key);
                let color = theme::thinking();
                let summary: String = text
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .unwrap_or("")
                    .trim_matches('*')
                    .to_owned();
                let mut column = div()
                    .id(("thinking", index))
                    .flex()
                    .flex_col()
                    .pl(px(24.))
                    .gap(px(6.));
                let head = if *done {
                    // The first line of the reasoning, wrapped; click shows all of it.
                    div()
                        .flex()
                        .flex_row()
                        .text_color(color)
                        .child(div().flex_1().min_w_0().child(if expanded {
                            "- Thought".to_owned()
                        } else {
                            format!("+ Thought: {summary}")
                        }))
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .text_color(color)
                        .child(spinner(("think-spin", index), color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(format!("Thinking: {summary}")),
                        )
                        .into_any_element()
                };
                column = column.child(head);
                if expanded && !text.trim().is_empty() {
                    column = column.child(
                        div()
                            .border_l_2()
                            .border_color(theme::raised_high())
                            .pl(px(12.))
                            .child(super::markdown::render(
                                &self.markdown(text),
                                theme::muted(),
                                &self.text_selection,
                                index,
                            )),
                    );
                }
                column
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.text_selection.is_empty() {
                            return;
                        }
                        if !this.expanded.remove(&key) {
                            this.expanded.insert(key.clone());
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            Entry::Tool {
                id,
                name,
                state,
                meta,
                ..
            } => self.render_tool(index, id, name, *state, meta, cx),
            Entry::Footer {
                agent,
                model,
                seconds,
                interrupted,
            } => {
                let model_name = model
                    .split_once('/')
                    .map_or(model.as_str(), |(_, m)| m)
                    .to_owned();
                div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .pl(px(24.))
                    .text_size(theme::SMALL_SIZE)
                    .child(
                        div()
                            .text_color(theme::agent_color(*agent))
                            .child(format!("▣ {}", agent.name())),
                    )
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(format!("· {model_name} · {seconds:.1}s")),
                    )
                    .when(*interrupted, |d| {
                        d.child(div().text_color(theme::warning()).child("· interrupted"))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id(("copy", index))
                            .text_color(theme::muted())
                            .cursor_pointer()
                            .hover(|d| d.text_color(theme::text()))
                            .child("copy")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // The response this footer closes: the assistant text before it.
                                let text: Vec<String> = this.session.entries[..index]
                                    .iter()
                                    .rev()
                                    .take_while(|e| !matches!(e, Entry::User { .. }))
                                    .filter_map(|e| match e {
                                        Entry::Text { text } => Some(text.clone()),
                                        _ => None,
                                    })
                                    .collect();
                                let text: Vec<String> = text.into_iter().rev().collect();
                                this.copy_text(text.join("\n\n"), cx);
                            })),
                    )
                    .child(
                        div()
                            .id(("branch", index))
                            .pl(px(10.))
                            .text_color(theme::muted())
                            .cursor_pointer()
                            .hover(|d| d.text_color(theme::text()))
                            .child("branch")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                // The turn this footer closes starts at the user message before it.
                                let start = this.session.entries[..index]
                                    .iter()
                                    .rposition(|e| matches!(e, Entry::User { .. }));
                                if let Some(start) = start {
                                    this.branch_session(Some(start), window, cx);
                                }
                            })),
                    )
                    .into_any_element()
            }
            Entry::Aside { text } => div()
                .id(("aside", index))
                .ml(px(24.))
                .flex()
                .flex_row()
                .gap(px(8.))
                .border_l_2()
                .border_color(theme::border())
                .px(px(10.))
                .py(px(4.))
                .child(
                    div()
                        .flex_none()
                        .text_size(theme::SMALL_SIZE)
                        .text_color(theme::muted())
                        .child("btw"),
                )
                .child(
                    div()
                        .text_color(theme::text_soft())
                        .child(self.text_selection.line((index, 0), text.clone())),
                )
                .into_any_element(),
            Entry::Notice { text } => div()
                .pl(px(24.))
                .text_color(theme::muted())
                .child(self.text_selection.line((index, 0), text.clone()))
                .into_any_element(),
            Entry::Error { text } => div()
                .pl(px(24.))
                .text_color(theme::error())
                .child(
                    self.text_selection
                        .line((index, 0), format!("Error: {text}")),
                )
                .into_any_element(),
        }
    }

    fn render_session(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // Background subagents change without events reaching the window: look again
        // every second while any of them work.
        if !self.team_tick
            && crate::delegate::list_all(&self.session.id)
                .iter()
                .any(|i| i.state.busy())
        {
            self.team_tick = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.team_tick = false;
                    // Idle, and a subagent finished or asked something: let the model act on it.
                    if view.running.is_none()
                        && view.ws.config.wake_on_background.unwrap_or(true)
                        && crate::delegate::needs_attention(&crate::delegate::main_team(
                            &view.session.id,
                        ))
                    {
                        view.start_turn(
                            "Background work you started has news (below). Continue with it."
                                .into(),
                            cx,
                        );
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        // Keep the list in step with the session: a different session (or a shorter one,
        // after a rewind) starts over; new entries are added at the end.
        // The row count comes from the list itself, so a list swapped in from another tab (or
        // a fresh one) is never mistaken for being up to date.
        let count = self.session.entries.len();
        let had = self.scroll.item_count();
        if self.transcript_for.0 != self.session.id || count < had {
            self.scroll.reset(count);
        } else if count > had {
            self.scroll.splice(had..had, count - had);
        }
        self.transcript_for = (self.session.id.clone(), count);
        self.text_selection.show(&self.session.id);
        if self.follow && count > 0 {
            // Past the end: the list settles with the last entry at the bottom.
            self.scroll.scroll_to(ListOffset {
                item_ix: count,
                offset_in_item: px(0.),
            });
        }
        let view = cx.entity();
        let transcript = div()
            .id("transcript")
            // A press anywhere in the transcript starts over (shift extends); a piece of
            // text under the pointer then begins the new selection.
            .capture_any_mouse_down(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                if event.button == MouseButton::Left && !event.modifiers.shift {
                    this.text_selection.clear();
                    this.input
                        .update(cx, |input, cx| input.collapse_selection(cx));
                    cx.notify();
                }
            }))
            .flex_1()
            .min_h_0()
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let delta = event.delta.pixel_delta(px(20.));
                if delta.y > px(0.) {
                    this.follow = false;
                } else {
                    this.follow = this.transcript_at_end();
                }
                cx.notify();
            }))
            .child(
                list(self.scroll.clone(), move |ix, _window, cx| {
                    view.update(cx, |this, cx| {
                        let Some(entry) = this.session.entries.get(ix).cloned() else {
                            return div().into_any_element();
                        };
                        let last = ix + 1 == this.session.entries.len();
                        div()
                            .px(px(24.))
                            .pt(px(if ix == 0 { 20. } else { 14. }))
                            .when(last, |d| d.pb(px(12.)))
                            .child(this.render_entry(ix, &entry, cx))
                            .into_any_element()
                    })
                })
                .size_full(),
            );
        let jump = div()
            .h(px(20.))
            .px(px(24.))
            .flex()
            .flex_row()
            .justify_end()
            .when(!self.follow, |d| {
                d.child(
                    div()
                        .id("jump")
                        .text_color(theme::muted())
                        .text_size(theme::SMALL_SIZE)
                        .cursor_pointer()
                        .hover(|d| d.text_color(theme::text()))
                        .child("Jump to latest ↓")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.follow = true;
                            cx.notify();
                        })),
                )
            });
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(transcript)
            .child(jump)
            .child(
                div()
                    .px(px(24.))
                    .pb(px(12.))
                    .child(self.render_prompt(window, cx)),
            )
            .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let section = |title: &str| {
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(theme::text())
                .child(title.to_owned())
        };
        let mut column = div()
            .min_h_full()
            .px(px(20.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(18.))
            .text_size(theme::SMALL_SIZE)
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(theme::TEXT_SIZE)
                    .child(self.session.title.clone()),
            );

        let tokens = self.session.context_tokens;
        let mut context_section = div()
            .flex()
            .flex_col()
            .text_color(theme::muted())
            .child(section("Context"))
            .child(format!("{} tokens", thousands(tokens)));
        if let Some(window) = self
            .ws
            .registry
            .caps(self.selection.model.as_deref().unwrap_or(""))
            .context
        {
            context_section = context_section.child(format!("{}% used", tokens * 100 / window));
        }
        let usage = self.session.usage;
        let input = usage.input_tokens + usage.cache_write_tokens + usage.cache_read_tokens;
        context_section = context_section.child(format!(
            "in {} · out {} · cached {}{}",
            thousands(usage.input_tokens + usage.cache_write_tokens),
            thousands(usage.output_tokens),
            thousands(usage.cache_read_tokens),
            (usage.cache_read_tokens * 100)
                .checked_div(input)
                .map(|p| format!(" ({p}%)"))
                .unwrap_or_default()
        ));
        // From the usage log: every request at its own model's price, subagents included.
        if self.session.cost > 0.0 {
            context_section = context_section.child(format!("${:.2} spent", self.session.cost));
        }
        column = column.child(context_section);

        let todos = self.todos.lock().unwrap().clone();
        if !todos.is_empty() {
            let remaining = todos
                .iter()
                .filter(|t| t.status == "pending" || t.status == "in_progress")
                .count();
            let mut list = div()
                .flex()
                .flex_col()
                .child(section(&format!("▼ Todo ({remaining} remaining)")));
            for todo in todos {
                let (mark, color) = match todo.status.as_str() {
                    "completed" => ("[✓]", theme::success()),
                    "in_progress" => ("[•]", theme::warning()),
                    "cancelled" => ("[✗]", theme::muted()),
                    _ => ("[ ]", theme::text_soft()),
                };
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .text_color(color)
                        .child(div().flex_none().child(mark))
                        .child(div().flex_1().min_w_0().child(todo.content)),
                );
            }
            column = column.child(list);
        }

        let mut instructions = div()
            .flex()
            .flex_col()
            .text_color(theme::muted())
            .child(section("Instructions"));
        if self.ws.instructions.is_empty() {
            instructions = instructions.child("No AGENTS.md found");
        }
        for instruction in &self.ws.instructions {
            let shown = crate::tools::display_path(&self.ws.cwd, &instruction.path);
            let shown = match dirs::home_dir() {
                Some(home)
                    if instruction.path.starts_with(&home)
                        && !instruction.path.starts_with(&self.ws.cwd) =>
                {
                    format!(
                        "~/{}",
                        instruction.path.strip_prefix(&home).unwrap().display()
                    )
                }
                _ => shown,
            };
            instructions = instructions.child(shown);
        }
        column = column.child(instructions);

        // Safety: the permission mode and the sandbox.
        let configured = crate::policy::Sandbox::resolve(&self.ws.config.permissions);
        let sandbox = configured.clone().for_mode(self.selection.mode);
        let (sandbox_text, sandbox_color) = match (sandbox.wanted, sandbox.available) {
            (true, true) => (
                format!(
                    "on ({}) · network {}",
                    sandbox.backend(),
                    if sandbox.network {
                        "allowed"
                    } else {
                        "blocked"
                    }
                ),
                theme::success(),
            ),
            (true, false) if sandbox.forced => (
                format!("required, but {}", sandbox.missing()),
                theme::error(),
            ),
            (true, false) => (
                format!("{}: commands ask", sandbox.missing()),
                theme::warning(),
            ),
            (false, _) if configured.wanted => ("off in YOLO mode".to_owned(), theme::warning()),
            (false, _) => ("off".to_owned(), theme::warning()),
        };
        let mode_color = match self.selection.mode {
            crate::policy::Mode::Normal => theme::text_soft(),
            crate::policy::Mode::AcceptEdits => theme::warning(),
            crate::policy::Mode::Review => theme::secondary(),
            #[cfg(feature = "yolo")]
            crate::policy::Mode::Yolo => theme::error(),
        };
        if let Some(git) = &self.git {
            let mut line = div().flex().flex_row().gap(px(6.)).child(
                div()
                    .text_color(theme::text_soft())
                    .child(git.branch.clone()),
            );
            if git.ahead > 0 {
                line = line.child(
                    div()
                        .text_color(theme::success())
                        .child(format!("\u{2191}{}", git.ahead)),
                );
            }
            if git.behind > 0 {
                line = line.child(
                    div()
                        .text_color(theme::warning())
                        .child(format!("\u{2193}{}", git.behind)),
                );
            }
            let changed = git.changed();
            line = line.child(if changed == 0 {
                "clean".to_owned()
            } else {
                format!("{changed} changed")
            });
            column = column.child(
                div()
                    .flex()
                    .flex_col()
                    .text_color(theme::muted())
                    .child(section(if crate::hg::is_hg_repo(&self.ws.cwd) {
                        "Mercurial"
                    } else {
                        "Git"
                    }))
                    .child(line),
            );
        }
        // Subagents this session started: state, activity, notes; click for the transcript.
        let team = crate::delegate::list_all(&self.session.id);
        if !team.is_empty() {
            let busy = team.iter().filter(|i| i.state.busy()).count();
            let mut list = div()
                .flex()
                .flex_col()
                .text_color(theme::muted())
                .child(section(&format!("Agents ({busy} working)")));
            for (i, agent) in team.iter().rev().take(15).enumerate() {
                let color = match agent.state {
                    crate::delegate::State::Running => theme::success(),
                    crate::delegate::State::Queued => theme::warning(),
                    crate::delegate::State::Failed(_) => theme::error(),
                    _ => theme::text_soft(),
                };
                let what = if agent.state.busy() {
                    agent.activity.clone()
                } else {
                    agent.description.clone()
                };
                let notes = if agent.notes.is_empty() {
                    String::new()
                } else {
                    format!(" \u{b7} {} note(s)", agent.notes.len())
                };
                let link = agent.session_id.clone();
                list = list.child(
                    div()
                        .id(("agent", i))
                        .flex()
                        .flex_col()
                        .cursor_pointer()
                        .hover(|d| d.bg(theme::raised_high()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.open_transcript(link.clone(), window, cx)
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .gap(px(6.))
                                .child(div().text_color(theme::text_soft()).child(agent.label()))
                                .child(div().text_color(color).child(format!(
                                    "{} \u{b7} {} steps{notes}",
                                    agent.status(),
                                    agent.steps
                                ))),
                        )
                        .child(div().truncate().child(what)),
                );
            }
            column = column.child(list);
        }

        // Background shell commands this session started, with a stop button.
        let shells = crate::background::list(&self.session.id);
        if !shells.is_empty() {
            let mut list = div()
                .flex()
                .flex_col()
                .text_color(theme::muted())
                .child(section("Background"));
            for (i, shell) in shells.into_iter().take(8).enumerate() {
                let running = shell.status == crate::background::Status::Running;
                // Yellow while running, green when done, red when it failed.
                let (state, color) = match shell.status {
                    crate::background::Status::Running => (
                        format!("{}s", shell.started.elapsed().as_secs()),
                        theme::warning(),
                    ),
                    crate::background::Status::Exited(Some(0)) => {
                        ("done".to_owned(), theme::success())
                    }
                    crate::background::Status::Exited(Some(code)) => {
                        (format!("exit {code}"), theme::error())
                    }
                    crate::background::Status::Exited(None) => {
                        ("ended".to_owned(), theme::text_soft())
                    }
                    crate::background::Status::Killed => ("stopped".to_owned(), theme::text_soft()),
                };
                // Commands can run to many lines, so the row leaves them out; a click
                // shows the whole command and the end of its output.
                let opened = shell.clone();
                let mut row = div()
                    .id(("bg-row", i))
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::raised_high()))
                    .child(div().text_color(theme::text_soft()).child(shell.id.clone()))
                    .child(div().flex_1().text_color(color).child(state.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.show_background_shell(&opened, &state, cx)
                    }));
                if running {
                    let id = shell.id.clone();
                    let session = self.session.id.clone();
                    row = row.child(
                        div()
                            .id(("bg-stop", i))
                            .text_color(theme::secondary())
                            .cursor_pointer()
                            .hover(|d| d.text_color(theme::text()))
                            .child("stop")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                // Stopping it doesn't also open it.
                                cx.stop_propagation();
                                let _ = crate::background::kill(&id, &session);
                                this.show_toast(format!("Stopped {id}."), false, cx);
                                cx.notify();
                            })),
                    );
                }
                list = list.child(row);
            }
            column = column.child(list);
        }

        // Language servers this project uses: running, idle, failed, or one click to install.
        let servers = crate::lsp::relevant(&self.ws.root);
        if !servers.is_empty() && self.ws.config.lsp.unwrap_or(true) {
            let hub = crate::lsp::Hub::for_project(&self.ws.cwd, None);
            let mut list = div()
                .flex()
                .flex_col()
                .text_color(theme::muted())
                .child(section("Language servers"));
            for (i, (name, status)) in hub.statuses().into_iter().enumerate() {
                let (text, color) = match &status {
                    crate::lsp::Status::Running => ("running".to_owned(), theme::success()),
                    crate::lsp::Status::Idle => ("ready".to_owned(), theme::text_soft()),
                    crate::lsp::Status::Failed(why) => (format!("failed: {why}"), theme::error()),
                    crate::lsp::Status::NotInstalled => {
                        ("not installed".to_owned(), theme::warning())
                    }
                };
                let mut row = div()
                    .flex()
                    .flex_row()
                    .gap(px(6.))
                    .child(div().text_color(theme::text_soft()).child(name))
                    .child(div().text_color(color).truncate().child(text));
                let install = crate::lsp::SERVERS
                    .iter()
                    .find(|s| s.name == name)
                    .and_then(|s| s.install);
                if status == crate::lsp::Status::NotInstalled
                    && let Some(command) = install
                {
                    row = row.child(
                        div()
                            .id(("lsp-install", i))
                            .text_color(theme::secondary())
                            .cursor_pointer()
                            .hover(|d| d.text_color(theme::text()))
                            .child("install")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.offer_install(name.to_owned(), command.to_owned(), window, cx)
                            })),
                    );
                }
                list = list.child(row);
            }
            column = column.child(list);
        }
        column = column.child(
            div()
                .flex()
                .flex_col()
                .text_color(theme::muted())
                .child(section("Safety"))
                .child(
                    div().flex().flex_row().gap(px(6.)).child("mode").child(
                        div()
                            .text_color(mode_color)
                            .child(self.selection.mode.label()),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .child("sandbox")
                        .child(div().text_color(sandbox_color).child(sandbox_text)),
                )
                .when(self.ws.config.shell.remote(), |d| {
                    d.child(
                        div().flex().flex_row().gap(px(6.)).child("shell").child(
                            div()
                                .text_color(theme::secondary())
                                .child(self.ws.config.shell.summary()),
                        ),
                    )
                }),
        );

        let servers = self.ws.mcp.snapshot();
        if !servers.is_empty() {
            let mut list = div()
                .flex()
                .flex_col()
                .text_color(theme::muted())
                .child(section("MCP"));
            for server in servers {
                let (dot, color, detail) = match &server.status {
                    crate::mcp::Status::Connected => {
                        ("●", theme::success(), format!("{} tools", server.tools))
                    }
                    crate::mcp::Status::Connecting => ("○", theme::warning(), "connecting".into()),
                    crate::mcp::Status::NeedsAuth => {
                        ("●", theme::warning(), "needs sign-in".into())
                    }
                    crate::mcp::Status::Failed(_) => ("●", theme::error(), "failed".into()),
                    crate::mcp::Status::Disabled => ("○", theme::muted(), "disabled".into()),
                };
                list = list.child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(6.))
                        .child(div().text_color(color).child(dot))
                        .child(div().text_color(theme::text_soft()).child(server.name))
                        .child(detail),
                );
            }
            column = column.child(list);
        }

        if !self.ws.skills.is_empty() {
            let mut skills = div()
                .flex()
                .flex_col()
                .text_color(theme::muted())
                .child(section(&format!("Skills ({})", self.ws.skills.len())));
            for skill in self.ws.skills.iter().take(10) {
                skills = skills.child(div().truncate().child(skill.name.clone()));
            }
            column = column.child(skills);
        }

        let column = column
            .child(div().flex_1())
            .child(self.render_location("sidebar-location", cx));
        // Scrolls when its sections don't fit; the handle keeps the position across refreshes.
        div()
            .id("sidebar")
            .w(px(340.))
            .flex_none()
            .h_full()
            .bg(theme::raised())
            .overflow_y_scroll()
            .track_scroll(&self.sidebar_scroll)
            .child(column)
            .into_any_element()
    }
}

impl Render for MageView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_window_title(window);
        self.window_active = window.is_window_active();
        if self.focus_approval && self.approvals.contains_key(&self.tab_id) {
            window.focus(&self.approval_focus);
            self.focus_approval = false;
        }
        let sidebar = self.sidebar_visible(window);
        let main = if self.session.is_empty() {
            self.render_home(window, cx)
        } else {
            self.render_session(window, cx)
        };

        let mut root = div()
            .key_context("Workspace")
            .on_drop(
                cx.listener(|this, paths: &gpui::ExternalPaths, window, cx| {
                    this.on_drop_paths(paths, window, cx)
                }),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .text_color(theme::text())
            .font_family(theme::font())
            .text_size(theme::TEXT_SIZE)
            .line_height(theme::LINE_HEIGHT)
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                this.new_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                let id = this.tab_id;
                this.close_tab(id, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| this.cycle_tab(1, window, cx)))
            .on_action(cx.listener(|this, _: &PrevTab, window, cx| this.cycle_tab(-1, window, cx)))
            .on_action(cx.listener(|this, _: &SelectTab1, w, cx| this.select_tab(0, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab2, w, cx| this.select_tab(1, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab3, w, cx| this.select_tab(2, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab4, w, cx| this.select_tab(3, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab5, w, cx| this.select_tab(4, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab6, w, cx| this.select_tab(5, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab7, w, cx| this.select_tab(6, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab8, w, cx| this.select_tab(7, w, cx)))
            .on_action(cx.listener(|this, _: &SelectTab9, w, cx| this.select_tab(8, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent1, w, cx| this.open_recent(0, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent2, w, cx| this.open_recent(1, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent3, w, cx| this.open_recent(2, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent4, w, cx| this.open_recent(3, w, cx)))
            .on_action(cx.listener(|this, _: &OpenRecent5, w, cx| this.open_recent(4, w, cx)))
            .on_action(cx.listener(|this, _: &ModelPicker, window, cx| {
                this.open_picker(PickerKind::Model, window, cx)
            }))
            .on_action(cx.listener(|this, _: &EffortPicker, window, cx| {
                this.open_picker(PickerKind::Effort, window, cx)
            }))
            .on_action(cx.listener(|this, _: &AgentPicker, window, cx| {
                this.open_picker(PickerKind::Agent, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SessionPicker, window, cx| {
                this.open_picker(PickerKind::Session, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SkillPicker, window, cx| {
                this.open_picker(PickerKind::Skill, window, cx)
            }))
            .on_action(cx.listener(|this, _: &Help, window, cx| {
                this.open_picker(PickerKind::Help, window, cx)
            }))
            .on_action(cx.listener(|this, _: &NewSession, _, cx| this.new_session(cx)))
            .on_action(
                cx.listener(|this, _: &ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)),
            )
            .on_action(cx.listener(|this, _: &CycleAgent, _, cx| this.cycle_agent(cx)))
            .on_action(cx.listener(|this, _: &CycleEffort, _, cx| this.cycle_effort(cx)))
            .on_action(cx.listener(|this, _: &CycleRecentModel, _, cx| this.cycle_recent_model(cx)))
            .on_action(cx.listener(|this, _: &Interrupt, _, cx| this.interrupt(cx)))
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.undo(window, cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.redo(cx)))
            .on_action(cx.listener(|this, _: &ShowDiff, _, cx| this.show_session_diff(cx)))
            .on_action(
                cx.listener(|this, _: &OpenSettings, window, cx| {
                    this.open_settings_page(window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &CopyLast, _, cx| this.copy_last(cx)))
            .on_action(cx.listener(|this, _: &Listen, window, cx| this.listen(window, cx)))
            .on_action(cx.listener(|this, _: &super::OpenEditor, _, cx| this.open_editor(cx)))
            .on_action(cx.listener(|this, _: &super::StashPrompt, _, cx| this.stash_prompt("", cx)))
            .on_action(cx.listener(|this, _: &super::ToggleTerminal, window, cx| {
                this.toggle_terminal(window, cx)
            }))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.scroll_by(1., cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.scroll_by(-1., cx)))
            .on_action(cx.listener(|this, _: &ScrollTop, _, cx| this.scroll_by(1_000., cx)))
            .on_action(cx.listener(|this, _: &ScrollBottom, _, cx| {
                this.follow = true;
                cx.notify();
            }))
            // ctrl-c copies selected text; with nothing selected it only ever clears the
            // prompt. Quitting is ctrl-x q or the close button.
            .on_action(cx.listener(|this, _: &ClearPrompt, _, cx| {
                if let Some(text) = this.input.read(cx).selected_text() {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                } else if !this.copy_selection(cx) {
                    this.input.update(cx, |input, cx| input.set_text("", cx));
                }
            }))
            .on_action(
                cx.listener(|this, _: &CloseTabArmed, window, cx| this.close_tab_armed(window, cx)),
            )
            .child(self.render_title_bar(window, cx));
        // Below the title bar: the conversation, and the sidebar beside it (or the kanban),
        // with the left bar when it's on.
        let mut body = div().flex_1().min_h_0().flex().flex_row();
        if self.kanban_bar() {
            body = body.child(self.render_app_bar(cx));
        }
        #[cfg(feature = "kanban")]
        let kanban = self.showing_kanban.then(|| self.kanban.clone()).flatten();
        #[cfg(not(feature = "kanban"))]
        let kanban: Option<()> = None;
        match kanban {
            #[cfg(feature = "kanban")]
            Some(view) => body = body.child(div().flex_1().min_w_0().h_full().child(view)),
            _ => {
                body = body.child(div().flex_1().min_w_0().h_full().child(main));
                if sidebar {
                    body = body.child(self.render_sidebar(cx));
                }
            }
        }
        root = root.child(body);
        if self.terminal_open
            && let Some(terminal) = &self.terminal
        {
            root = root.child(terminal.clone());
        }

        if let Some((picker, _)) = &self.picker {
            root = root.child(
                div()
                    .id("backdrop")
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .bg(theme::backdrop())
                    .flex()
                    .flex_col()
                    .items_center()
                    .pt(window.viewport_size().height / 6.)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| this.close_picker(window, cx)),
                    )
                    .child(
                        div()
                            .id("picker-frame")
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(picker.clone()),
                    ),
            );
        }

        if let Some(view) = &self.diff_view {
            root = root.child(self.render_diff_view(view, window, cx));
        }
        if let Some(stats) = &self.stats {
            root = root.child(self.render_stats(stats, window, cx));
        }
        if self.settings_page.is_some() {
            root = root.child(self.render_settings_page(window, cx));
        }

        if let Some((text, _, error)) = &self.toast {
            root = root.child(
                div()
                    .absolute()
                    .top(px(super::titlebar::HEIGHT + 12.))
                    .right(px(16.))
                    .max_w(px(480.))
                    .bg(theme::raised_high())
                    .border_l_2()
                    .border_color(if *error {
                        theme::error()
                    } else {
                        theme::primary()
                    })
                    .px(px(14.))
                    .py(px(8.))
                    .shadow_lg()
                    .child(text.clone()),
            );
        }
        let _ = Agent::Build;
        // Resize edges last, so they sit above everything along the window's border.
        root.children(super::titlebar::resize_handles(window))
    }
}

impl MageView {
    /// The line above the prompt while a turn runs: what the model is doing, for how
    /// long, and how to stop it.
    fn render_status_line(&self) -> Option<AnyElement> {
        // /compact: the model writes a summary, a minute or more on a local model.
        if self.running.is_none()
            && let Some((started, _)) = &self.compacting
        {
            return Some(self.status_row(
                "Compacting the conversation (the model is writing a summary)".to_owned(),
                *started,
                None,
                "esc cancel",
            ));
        }
        let running = self.running.as_ref()?;
        // The turn compacting by itself (the context filled up).
        if let Some(since) = running.compacting {
            return Some(self.status_row(
                "Compacting the conversation (the model is writing a summary)".to_owned(),
                running.started,
                Some(since),
                "esc interrupt",
            ));
        }
        let model = self
            .selection
            .model
            .as_deref()
            .map(|m| m.split_once('/').map_or(m, |(_, name)| name))
            .unwrap_or("the model")
            .to_owned();
        let tool_running = matches!(
            self.session.entries.last(),
            Some(Entry::Tool {
                state: ToolState::Pending | ToolState::Running,
                ..
            })
        );
        let step = running.step_started;
        let label = match self.session.entries.last() {
            Some(Entry::Thinking { done: false, .. }) => "Thinking".to_owned(),
            Some(Entry::Tool {
                state: ToolState::Pending | ToolState::Running,
                meta,
                ..
            }) => {
                let title: String = meta.title.chars().take(60).collect();
                format!("Running {title}")
            }
            Some(Entry::Text { .. }) if running.last_event.elapsed() < Duration::from_secs(2) => {
                "Writing".to_owned()
            }
            Some(Entry::Text { .. }) => format!("{model} is working"),
            _ => format!("Waiting for {model}"),
        };
        let started = running.started;
        Some(self.status_row(
            label,
            started,
            tool_running.then_some(step),
            "esc interrupt",
        ))
    }

    /// The status line: a spinner, `label` with the seconds since `started` (and since
    /// `step`, the current tool, when given), and the Esc hint.
    fn status_row(
        &self,
        label: String,
        started: std::time::Instant,
        step: Option<std::time::Instant>,
        hint: &'static str,
    ) -> AnyElement {
        let color = theme::agent_color(self.selection.agent);
        let armed = self.esc_armed.is_some();
        {
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .pb(px(8.))
                .text_size(theme::SMALL_SIZE)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(10.))
                        .min_w_0()
                        .child(spinner("status-spinner", color))
                        .child(
                            div()
                                .id("status-label")
                                .min_w_0()
                                .truncate()
                                .text_color(theme::text_soft())
                                // Redrawn every frame by the animation, so the seconds count up.
                                .with_animation(
                                    "status-clock",
                                    Animation::new(Duration::from_secs(1)).repeat(),
                                    move |el, _| {
                                        // A tool shows its own time: a command that never
                                        // returns is plain to see, not a quiet turn.
                                        el.child(match step {
                                            Some(step) => format!(
                                                "{label}… {}s (turn {}s)",
                                                step.elapsed().as_secs(),
                                                started.elapsed().as_secs()
                                            ),
                                            None => {
                                                format!("{label}… {}s", started.elapsed().as_secs())
                                            }
                                        })
                                    },
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(if armed {
                            theme::warning()
                        } else {
                            theme::muted()
                        })
                        .child(if armed { "esc again to stop" } else { hint }),
                )
                .into_any_element()
        }
    }
}

impl MageView {
    /// "2 MCP" with a color: green when all are up, amber while connecting, red if any failed.
    fn mcp_summary(&self) -> Option<(String, Hsla)> {
        let servers = self.ws.mcp.snapshot();
        if servers.is_empty() {
            return None;
        }
        let failed = servers
            .iter()
            .filter(|s| matches!(s.status, crate::mcp::Status::Failed(_)))
            .count();
        let connecting = servers
            .iter()
            .any(|s| s.status == crate::mcp::Status::Connecting);
        Some(if failed > 0 {
            (
                format!("{} MCP ({failed} failed)", servers.len()),
                theme::error(),
            )
        } else if connecting {
            (
                format!("{} MCP connecting", servers.len()),
                theme::warning(),
            )
        } else {
            (format!("{} MCP", servers.len()), theme::success())
        })
    }
}

impl MageView {
    /// One tab per open session; click to switch, × or middle-click to close.
    /// The tabs, sized like a browser's: full width while they fit in `room`, then
    /// shrinking together (the active one keeps room for its close button), dropping
    /// titles and close buttons as they get narrow.
    pub(super) fn render_tab_bar(&self, room: f32, cx: &mut Context<Self>) -> AnyElement {
        const FULL: f32 = 220.;
        const GAP: f32 = 2.;
        const ACTIVE_MIN: f32 = 120.;
        let accent = theme::agent_color(self.selection.agent);
        let tabs = self.tab_summaries();
        let count = tabs.len().max(1) as f32;
        let room = (room - GAP * count).max(0.);
        let even = (room / count).min(FULL);
        let (active_width, other_width) = if even >= ACTIVE_MIN || count <= 1. {
            (even.max(ACTIVE_MIN.min(room)), even)
        } else {
            (ACTIVE_MIN, ((room - ACTIVE_MIN) / (count - 1.)).max(24.))
        };
        // Inside the title bar, which supplies the background and the border.
        let mut bar = div()
            .id("tab-bar")
            .flex()
            .flex_row()
            .items_end()
            .h_full()
            .px(px(4.))
            .gap(px(GAP))
            .overflow_hidden()
            .text_size(theme::SMALL_SIZE);
        for (index, (id, title, running, active)) in tabs.into_iter().enumerate() {
            let width = if active { active_width } else { other_width };
            let show_title = width >= 64.;
            let show_close = active || width >= 72.;
            let roomy = width >= 90.;
            let mut tab = div()
                .id(("tab", id as usize))
                .flex()
                .flex_row()
                .flex_none()
                .items_center()
                .when(!show_title, |d| d.justify_center())
                .gap(px(if roomy { 8. } else { 4. }))
                .h(px(30.))
                .w(px(width))
                .overflow_hidden()
                .pl(px(if roomy { 12. } else { 6. }))
                .pr(px(if roomy { 6. } else { 3. }))
                .rounded_t(px(4.))
                .cursor_pointer()
                .border_t_2();
            tab = if active {
                tab.bg(theme::raised())
                    .border_color(accent)
                    .text_color(theme::text())
            } else {
                tab.border_color(gpui::transparent_black())
                    .text_color(theme::muted())
                    .hover(|d| d.bg(theme::raised_high()).text_color(theme::text_soft()))
            };
            if self.approvals.contains_key(&id) {
                // This tab needs you.
                tab = tab.child(
                    div()
                        .text_color(theme::warning())
                        .font_weight(FontWeight::BOLD)
                        .child("!"),
                );
            } else if running {
                tab = tab.child(spinner(("tab-spin", id as usize), accent));
            } else if index < 9 || !show_title {
                tab = tab.child(
                    div()
                        .text_color(theme::muted())
                        .child(format!("{}", index + 1)),
                );
            }
            tab = tab
                .when(show_title, |t| {
                    t.child(div().flex_1().min_w_0().truncate().child(title))
                })
                .when(show_close, |t| {
                    t.child(
                        div()
                            .id(("tab-close", id as usize))
                            .flex_none()
                            .px(px(4.))
                            .rounded(px(3.))
                            .text_color(theme::muted())
                            .hover(|d| d.bg(theme::raised_max()).text_color(theme::text()))
                            .child("×")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.close_tab(id, window, cx);
                            })),
                    )
                })
                .on_click(cx.listener(move |this, _, window, cx| this.switch_tab(id, window, cx)))
                .on_mouse_down(
                    MouseButton::Middle,
                    cx.listener(move |this, _, window, cx| this.close_tab(id, window, cx)),
                );
            bar = bar.child(tab);
        }
        bar.child(
            div()
                .id("tab-new")
                .h(px(30.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded_t(px(4.))
                .text_color(theme::muted())
                .cursor_pointer()
                .hover(|d| d.bg(theme::raised_high()).text_color(theme::text()))
                .child("+")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.new_tab(window, cx);
                })),
        )
        .into_any_element()
    }
}

impl MageView {
    /// The approval card above the prompt: what the model wants to do, why it asks,
    /// and the four answers.
    /// The goal (and loop) this tab is working on, above the prompt.
    fn render_goal(&self) -> Option<AnyElement> {
        let goal = self.goals.get(&self.tab_id);
        let looping = self.loops.get(&self.tab_id);
        if goal.is_none() && looping.is_none() {
            return None;
        }
        let mut row = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .text_size(theme::SMALL_SIZE)
            .text_color(theme::text_soft());
        if let Some(goal) = goal {
            row = row.child(format!(
                "\u{25ce} Goal: {} \u{b7} turn {} of {}{} \u{b7} /goal pause, /goal clear",
                goal.objective,
                goal.turns,
                goal.max_turns,
                if goal.paused { " (paused)" } else { "" }
            ));
        }
        if let Some((every, prompt, _)) = looping {
            row = row.child(format!(
                "\u{21bb} Every {}: {prompt} \u{b7} /loop stop",
                super::view::humantime(*every)
            ));
        }
        Some(row.into_any_element())
    }

    /// The model's questions: each with its options to click, and the prompt for an
    /// answer in the user's own words.
    fn render_question(
        &self,
        request: &crate::agent::ApprovalRequest,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let picks = self
            .question_picks
            .get(&self.tab_id)
            .cloned()
            .unwrap_or_default();
        let mut body = div().flex().flex_col().gap(px(12.));
        for (q, (question, options, multiple)) in crate::tools::questions(&request.input)
            .into_iter()
            .enumerate()
        {
            let mut row = div().flex().flex_row().flex_wrap().gap(px(8.));
            for (k, (label, description)) in options.into_iter().enumerate() {
                let on = picks.get(q).is_some_and(|p| p.contains(&k));
                row = row.child(
                    div()
                        .id(("pick", q * 16 + k))
                        .flex()
                        .flex_col()
                        .px(px(10.))
                        .py(px(5.))
                        .rounded(px(4.))
                        .border_1()
                        .cursor_pointer()
                        .when(on, |d| {
                            d.bg(theme::chip())
                                .border_color(theme::chip())
                                .text_color(theme::on_chip())
                        })
                        .when(!on, |d| {
                            d.border_color(theme::selected_bg())
                                .text_color(theme::text())
                        })
                        .hover(|d| d.border_color(theme::primary()))
                        .child(div().font_weight(FontWeight::BOLD).child(label))
                        .when(!description.is_empty(), |d| {
                            d.child(
                                div()
                                    .text_size(theme::SMALL_SIZE)
                                    .text_color(if on { theme::on_chip() } else { theme::muted() })
                                    .child(description),
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_pick(q, k, cx))),
                );
            }
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_color(theme::text()).child(question))
                    .when(multiple, |d| {
                        d.child(
                            div()
                                .text_size(theme::SMALL_SIZE)
                                .text_color(theme::muted())
                                .child("Pick any that apply."),
                        )
                    })
                    .child(row),
            );
        }
        let button = |id: &'static str, key: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .gap(px(8.))
                .px(px(12.))
                .py(px(4.))
                .rounded(px(4.))
                .border_1()
                .cursor_pointer()
                .when(primary, |d| {
                    d.bg(theme::chip())
                        .border_color(theme::chip())
                        .text_color(theme::on_chip())
                })
                .when(!primary, |d| {
                    d.border_color(theme::selected_bg())
                        .text_color(theme::text())
                })
                .hover(|d| d.bg(theme::selected_bg()))
                .child(div().font_weight(FontWeight::BOLD).child(key))
                .child(label)
        };
        div()
            .id("question")
            .key_context("Approval")
            .track_focus(&self.approval_focus)
            .on_action(cx.listener(|this, _: &ApproveOnce, window, cx| {
                this.answer_approval(super::view::ApprovalChoice::Once, window, cx)
            }))
            .on_action(cx.listener(|this, _: &DenyApproval, window, cx| {
                this.answer_approval(super::view::ApprovalChoice::Deny, window, cx)
            }))
            .mb(px(8.))
            .p(px(14.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .bg(theme::raised())
            .border_1()
            .rounded(px(6.))
            .border_color(theme::primary())
            .child(
                div()
                    .text_color(theme::primary())
                    .font_weight(FontWeight::BOLD)
                    .child("The model has a question"),
            )
            .child(body)
            .child(
                div()
                    .text_size(theme::SMALL_SIZE)
                    .text_color(theme::muted())
                    .child("Click your answers, or write one in the prompt; enter sends."),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        button("answer", "enter", "Send", true).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.answer_approval(super::view::ApprovalChoice::Once, window, cx)
                            },
                        )),
                    )
                    .child(button("skip", "esc", "Skip", false).on_click(cx.listener(
                        |this, _, window, cx| {
                            this.answer_approval(super::view::ApprovalChoice::Deny, window, cx)
                        },
                    ))),
            )
            .into_any_element()
    }

    fn render_approval(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let request = self.approvals.get(&self.tab_id)?;
        if request.tool == "question" {
            return Some(self.render_question(request, cx));
        }
        let input = &request.input;
        let (heading, preview): (&str, Vec<(String, Hsla)>) = match request.tool.as_str() {
            "bash" => (
                "Run this command?",
                format!("$ {}", input["command"].as_str().unwrap_or_default())
                    .lines()
                    .map(|line| (line.to_owned(), theme::text()))
                    .collect(),
            ),
            "edit" => {
                let mut lines = vec![(
                    input["path"].as_str().unwrap_or_default().to_owned(),
                    theme::text_soft(),
                )];
                for line in input["old_string"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .take(6)
                {
                    lines.push((format!("- {line}"), theme::diff_removed()));
                }
                for line in input["new_string"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .take(6)
                {
                    lines.push((format!("+ {line}"), theme::diff_added()));
                }
                ("Make this edit?", lines)
            }
            "write" => {
                let mut lines = vec![(
                    input["path"].as_str().unwrap_or_default().to_owned(),
                    theme::text_soft(),
                )];
                for line in input["content"]
                    .as_str()
                    .unwrap_or_default()
                    .lines()
                    .take(8)
                {
                    lines.push((format!("+ {line}"), theme::diff_added()));
                }
                ("Write this file?", lines)
            }
            "review_batch" => ("Make these changes?", Vec::new()),
            tool if tool.starts_with("mcp__") => (
                "Use this MCP tool?",
                vec![
                    (crate::tools::title(tool, input), theme::text()),
                    (
                        input.to_string().chars().take(300).collect(),
                        theme::muted(),
                    ),
                ],
            ),
            tool => (
                "Allow this?",
                vec![(crate::tools::title(tool, input), theme::text())],
            ),
        };
        let button = |id: &'static str, key: &'static str, label: String, primary: bool| {
            div()
                .id(id)
                .flex()
                .flex_row()
                .gap(px(8.))
                .px(px(12.))
                .py(px(4.))
                .rounded(px(4.))
                .border_1()
                .cursor_pointer()
                .when(primary, |d| {
                    d.bg(theme::chip())
                        .border_color(theme::chip())
                        .text_color(theme::on_chip())
                })
                .when(!primary, |d| {
                    d.border_color(theme::selected_bg())
                        .text_color(theme::text())
                })
                .hover(|d| d.bg(theme::selected_bg()))
                .child(div().font_weight(FontWeight::BOLD).child(key))
                .child(label)
        };
        let mut code = div()
            .flex()
            .flex_col()
            .bg(theme::bg())
            .rounded(px(4.))
            .px(px(12.))
            .py(px(8.))
            .text_size(theme::SMALL_SIZE);
        // A long preview shows its first lines, so the buttons stay on screen; a click
        // opens the rest in a scrolling box (up to 80% of the window) and closes it again.
        const SHOWN: usize = 4;
        let long = preview.len() > SHOWN;
        let expanded = long && self.approval_expanded.contains(&self.tab_id);
        let hidden = preview.len().saturating_sub(SHOWN);
        let mut lines = div().flex().flex_col();
        for (line, color) in
            preview
                .into_iter()
                .take(if expanded || !long { usize::MAX } else { SHOWN })
        {
            let row = div().text_color(color).child(line);
            lines = lines.child(if long && !expanded {
                row.truncate()
            } else {
                row
            });
        }
        if long {
            let tab = self.tab_id;
            let toggle = move |this: &mut Self, cx: &mut Context<Self>| {
                if !this.approval_expanded.remove(&tab) {
                    this.approval_expanded.insert(tab);
                }
                cx.notify();
            };
            code = code
                .child(
                    div()
                        .id("approval-preview")
                        .cursor_pointer()
                        .when(expanded, |d| {
                            d.max_h(window.viewport_size().height * 0.8)
                                .overflow_y_scroll()
                        })
                        .child(lines)
                        .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx))),
                )
                .child(
                    div()
                        .id("approval-preview-toggle")
                        .pt(px(4.))
                        .cursor_pointer()
                        .text_color(theme::muted())
                        .hover(|d| d.text_color(theme::text()))
                        .child(if expanded {
                            "Click to show less".to_owned()
                        } else {
                            format!(
                                "\u{2026} {hidden} more line{}, click to show all",
                                if hidden == 1 { "" } else { "s" }
                            )
                        })
                        .on_click(cx.listener(move |this, _, _, cx| toggle(this, cx))),
                );
        } else {
            code = code.child(lines);
        }
        // A file change: each hunk with a tick box, so parts can be kept or rejected.
        let review = self.review_hunks.get(&self.tab_id).cloned();
        if let Some((hunks, ticked)) = &review {
            code = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .bg(theme::bg())
                .rounded(px(4.))
                .px(px(12.))
                .py(px(8.))
                .text_size(theme::SMALL_SIZE);
            let mut shown_path = String::new();
            for (i, (path, hunk)) in hunks.iter().enumerate().take(30) {
                // The file name above its first hunk.
                if *path != shown_path {
                    shown_path = path.clone();
                    code = code.child(
                        div()
                            .font_weight(FontWeight::BOLD)
                            .text_color(theme::text_soft())
                            .child(path.clone()),
                    );
                }
                let on = ticked.get(i).copied().unwrap_or(true);
                let mut block = div().flex().flex_col().child(
                    div()
                        .id(("hunk", i))
                        .cursor_pointer()
                        .text_color(if on { theme::text() } else { theme::muted() })
                        .hover(|d| d.text_color(theme::primary()))
                        .child(format!(
                            "{} change {} \u{b7} line {}{}",
                            if on { "[x]" } else { "[ ]" },
                            i + 1,
                            hunk.line,
                            if on { "" } else { " \u{b7} rejected" }
                        ))
                        .on_click(cx.listener(move |this, _, _, cx| this.toggle_hunk(i, cx))),
                );
                for (kind, text) in hunk.lines.iter().take(14) {
                    let color = match (kind, on) {
                        (_, false) => theme::muted(),
                        ('-', _) => theme::diff_removed(),
                        ('+', _) => theme::diff_added(),
                        _ => theme::diff_context(),
                    };
                    block = block.child(div().text_color(color).child(format!("{kind} {text}")));
                }
                code = code.child(block);
            }
        }
        let partial = review
            .as_ref()
            .map(|(_, t)| (t.iter().filter(|x| **x).count(), t.len()))
            .filter(|(_, n)| *n > 1);
        let rule = request.suggestion.clone();
        Some(
            div()
                .id("approval")
                .key_context("Approval")
                .track_focus(&self.approval_focus)
                .on_action(cx.listener(|this, _: &ApproveOnce, window, cx| {
                    this.answer_approval(super::view::ApprovalChoice::Once, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ApproveSession, window, cx| {
                    this.answer_approval(super::view::ApprovalChoice::Session, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ApproveAlways, window, cx| {
                    this.answer_approval(super::view::ApprovalChoice::Always, window, cx)
                }))
                .on_action(cx.listener(|this, _: &ApprovePartial, window, cx| {
                    if this.review_hunks.contains_key(&this.tab_id) {
                        this.answer_approval(super::view::ApprovalChoice::Partial, window, cx)
                    }
                }))
                .on_action(cx.listener(|this, _: &DenyApproval, window, cx| {
                    this.answer_approval(super::view::ApprovalChoice::Deny, window, cx)
                }))
                .mb(px(8.))
                .p(px(14.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .bg(theme::raised())
                .border_1()
                .rounded(px(6.))
                .border_color(theme::warning())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_color(theme::warning())
                                .font_weight(FontWeight::BOLD)
                                .child(heading),
                        )
                        .child(
                            div()
                                .text_color(theme::muted())
                                .child(format!("({})", request.reason)),
                        ),
                )
                .child(code)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            button("approve-once", "y", "Allow once".into(), true).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.answer_approval(
                                        super::view::ApprovalChoice::Once,
                                        window,
                                        cx,
                                    )
                                }),
                            ),
                        )
                        .when(!rule.is_empty(), |row| {
                            row.child(
                                button(
                                    "approve-session",
                                    "a",
                                    format!("Allow `{rule}` this session"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.answer_approval(
                                            super::view::ApprovalChoice::Session,
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .child(
                                button("approve-always", "A", "Always allow".into(), false)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.answer_approval(
                                            super::view::ApprovalChoice::Always,
                                            window,
                                            cx,
                                        )
                                    })),
                            )
                        })
                        .when_some(partial, |row, (kept, total)| {
                            row.child(
                                button(
                                    "approve-partial",
                                    "p",
                                    format!("Apply selected ({kept} of {total})"),
                                    false,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.answer_approval(
                                            super::view::ApprovalChoice::Partial,
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                        })
                        .child(
                            button("deny", "n", "Deny".into(), false).on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.answer_approval(
                                        super::view::ApprovalChoice::Deny,
                                        window,
                                        cx,
                                    )
                                },
                            )),
                        ),
                )
                .into_any_element(),
        )
    }
}

impl MageView {
    /// The `/diff` viewer: a scrollable, colored unified diff over the transcript.
    /// The left bar: mage, and the kanban, one above the other.
    fn render_app_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let item =
            |id: &'static str, image: std::sync::Arc<gpui::Image>, on: bool, tip: &'static str| {
                div()
                    .id(id)
                    .w(px(36.))
                    .h(px(36.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .border_l_2()
                    .border_color(if on { theme::primary() } else { theme::bg() })
                    .bg(if on {
                        theme::raised_high()
                    } else {
                        theme::bg()
                    })
                    .hover(|d| d.bg(theme::raised_high()))
                    .tooltip(move |_, cx| cx.new(|_| super::view::BarTip(tip.into())).into())
                    .child(gpui::img(image).size(px(22.)))
            };
        let mut bar = div()
            .w(px(44.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .pt(px(8.))
            .bg(theme::raised())
            .border_r_1()
            .border_color(theme::border());
        bar = bar.child(
            item(
                "bar-mage",
                super::titlebar::icon(),
                !self.showing_kanban,
                "mage",
            )
            .on_click(cx.listener(|this, _, window, cx| {
                #[cfg(feature = "kanban")]
                this.show_kanban(false, window, cx);
                let _ = (this, window, cx);
            })),
        );
        #[cfg(feature = "kanban")]
        {
            bar = bar.child(
                item(
                    "bar-kanban",
                    super::kanban::icon(),
                    self.showing_kanban,
                    "Kanban (autokan)",
                )
                .on_click(cx.listener(|this, _, window, cx| this.show_kanban(true, window, cx))),
            );
        }
        bar
    }

    fn render_diff_view(
        &self,
        view: &super::undo::DiffView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut body = div().flex().flex_col().font_family(theme::font());
        for (i, line) in view.lines.iter().enumerate() {
            let text = if line.is_empty() {
                SharedString::from(" ")
            } else {
                line.clone()
            };
            let el = div().id(("diff-line", i)).px(px(12.)).child(text);
            let el = if line.starts_with("+++")
                || line.starts_with("---")
                || line.starts_with("diff --git")
            {
                el.text_color(theme::text()).font_weight(FontWeight::BOLD)
            } else if line.starts_with('+') {
                el.bg(theme::diff_added_bg())
                    .text_color(theme::diff_added())
            } else if line.starts_with('-') {
                el.bg(theme::diff_removed_bg())
                    .text_color(theme::diff_removed())
            } else if line.starts_with("@@") {
                el.text_color(theme::diff_context())
            } else {
                el.text_color(theme::text_soft())
            };
            body = body.child(el);
        }
        let size = window.viewport_size();
        div()
            .id("diff-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme::backdrop())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.diff_view = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("diff-frame")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(size.width * 0.85)
                    .h(size.height * 0.8)
                    .bg(theme::raised())
                    .border_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .px(px(16.))
                            .py(px(10.))
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(theme::text())
                                    .child(view.title.clone()),
                            )
                            .child(div().text_color(theme::muted()).child("esc")),
                    )
                    .child(
                        div()
                            .id("diff-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&view.scroll)
                            .text_size(theme::SMALL_SIZE)
                            .pb(px(12.))
                            .child(body),
                    ),
            )
    }
}

impl MageView {
    /// The last few sessions above the prompt on the start screen; click one to resume it.
    fn render_recent(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let sessions = self.recent_sessions();
        if sessions.is_empty() {
            return div().into_any_element();
        }
        let today = chrono::Local::now().date_naive();
        let mut list = div()
            .w_full()
            .max_w(px(780.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .pb(px(16.))
            .child(
                div()
                    .px(px(10.))
                    .pb(px(4.))
                    .text_size(theme::SMALL_SIZE)
                    .text_color(theme::muted())
                    .child("Recent sessions"),
            );
        for (i, s) in sessions.into_iter().enumerate() {
            let when = chrono::DateTime::from_timestamp(s.updated, 0)
                .map(|d| d.with_timezone(&chrono::Local))
                .unwrap_or_else(chrono::Local::now);
            let when = if when.date_naive() == today {
                when.format("%H:%M").to_string()
            } else {
                when.format("%b %d").to_string()
            };
            let title = if s.title.trim().is_empty() {
                "Untitled".to_owned()
            } else {
                s.title.clone()
            };
            let id = s.id.clone();
            list = list.child(
                div()
                    .id(("recent-session", i))
                    .flex()
                    .flex_row()
                    .justify_between()
                    .gap(px(16.))
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(4.))
                    .cursor_pointer()
                    .hover(|d| d.bg(theme::selected_bg()))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme::text_soft())
                            .child(title),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_row()
                            .gap(px(12.))
                            .text_size(theme::SMALL_SIZE)
                            .text_color(theme::muted())
                            .when(s.pinned, |d| {
                                d.child(div().text_color(theme::primary()).child("pinned"))
                            })
                            .child(when)
                            .child(
                                div()
                                    .text_color(theme::text_soft())
                                    .child(format!("alt-{}", i + 1)),
                            ),
                    )
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.open_session(&id, window, cx)),
                    ),
            );
        }
        div()
            .flex()
            .flex_row()
            .justify_center()
            .child(list)
            .into_any_element()
    }
}
