//! The Settings page (ctrl-, or /settings): providers, models and every other setting
//! by section, each with what it does and a control to change it: a switch, a row of
//! choices, a list that opens for long ones (fonts, models), or a button for things
//! that open or run (MCP servers, memory, reloading). The Providers section is the
//! providers view itself. A search box finds a setting by name. Changes apply at once,
//! as in `settings.rs`. Things done in a conversation (`/goal`, `/review`, `/export`…)
//! are slash commands, not settings.

use super::input::TextInput;
use super::picker::PickerItem;
use super::theme;
use super::view::MageView;
use gpui::{
    AnyElement, Context, Entity, Focusable, FontWeight, IntoElement, MouseButton, ParentElement,
    ScrollHandle, SharedString, Styled, Window, div, prelude::*, px,
};

/// How a setting is changed.
enum Control {
    Switch(bool),
    /// A few choices side by side.
    Choices(Vec<PickerItem>),
    /// Many choices: the current one, opening into the list.
    List(Vec<PickerItem>),
    /// Opens or runs something; the label says what.
    Button(&'static str),
    /// Nothing to change: a fact (a shortcut's keys).
    Info(&'static str),
}

struct Row {
    key: &'static str,
    pub(super) section: &'static str,
    title: &'static str,
    help: &'static str,
    control: Control,
}

/// The sections, in order.
const SECTIONS: &[(&str, &str)] = &[
    ("Providers", "Accounts, keys and servers"),
    ("Agent", "The model and how it works"),
    ("Appearance", "How mage looks"),
    ("Permissions", "What runs without asking"),
    ("Sandbox", "Where shell commands run"),
    ("Extensions", "Skills, plugins, MCP servers"),
    ("Project", "This project's files and memory"),
    ("Voice", "Talking and listening"),
    ("Access", "Other ways in"),
    ("Usage", "What mage has spent"),
    ("Keyboard", "Shortcuts"),
];

pub struct Page {
    pub(super) section: &'static str,
    /// The list that's open, if any.
    pub(super) open: Option<&'static str>,
    search: Entity<TextInput>,
    scroll: ScrollHandle,
}

/// The part of a choice's title before a colon ("Normal: ask before…" → "Normal").
fn short(item: &PickerItem) -> String {
    item.title
        .split(':')
        .next()
        .unwrap_or(&item.title)
        .trim()
        .to_owned()
}

/// What a choice means: its description, or the part of its title after a colon.
fn meaning(item: &PickerItem) -> Option<String> {
    item.description
        .clone()
        .filter(|d| !d.trim().is_empty())
        .or_else(|| {
            item.title
                .split_once(':')
                .map(|(_, rest)| rest.trim().to_owned())
        })
        .map(|text| {
            let mut chars = text.chars();
            chars
                .next()
                .map(|first| first.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        })
}

impl MageView {
    pub(super) fn open_settings_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings_page.is_some() {
            return;
        }
        self.picker = None;
        let search = cx.new(|cx| TextInput::new(false, "Search settings", cx));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        window.focus(&search.read(cx).focus_handle(cx));
        self.settings_page = Some(Page {
            section: "Agent",
            open: None,
            search,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    /// Settings on a section, ready to open it (Providers needs its view made).
    pub(super) fn show_settings_section(
        &mut self,
        name: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if name == "Providers" && self.providers.is_none() {
            self.open_providers(None, window, cx);
            return;
        }
        if let Some(page) = self.settings_page.as_mut() {
            page.section = name;
            page.open = None;
            page.search.update(cx, |s, cx| s.set_text("", cx));
        }
        cx.notify();
    }

    /// A button on the page: close it and do what the command does.
    fn settings_button(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            "providers" => self.show_settings_section("Providers", window, cx),
            // These only say what happened, so the page stays.
            "reload" | "trust-hooks" | "export-memory" => {
                self.run_command(key, "", window, cx);
            }
            _ => {
                self.close_settings_page(window, cx);
                self.run_command(key, "", window, cx);
            }
        }
    }

    fn settings_rows(&self, window: &Window, cx: &gpui::App) -> Vec<Row> {
        let sandbox = crate::policy::Sandbox::resolve(&self.ws.config.permissions);
        let state = crate::state::State::load();
        let choices = |key: &str| self.setting_choices(key, cx);
        let mut rows = vec![
            Row {
                key: "providers",
                section: "Providers",
                title: "Providers",
                help: "Connect model providers: API keys, cloud sign-in (Bedrock, Vertex, Azure) and local servers.",
                control: Control::Button("Open"),
            },
            Row {
                key: "sidebar",
                section: "Appearance",
                title: "Sidebar",
                help: "The panel beside the conversation: the session's files, todos, context and costs. ctrl-x b also toggles it.",
                control: Control::Switch(self.sidebar_visible(window)),
            },
            Row {
                key: "theme",
                section: "Appearance",
                title: "Theme",
                help: "Colours for the whole window. Your own themes (in the themes folder of mage's config) are listed too.",
                control: {
                    let list = choices("theme");
                    if list.len() <= 4 {
                        Control::Choices(list)
                    } else {
                        Control::List(list)
                    }
                },
            },
            Row {
                key: "font",
                section: "Appearance",
                title: "Font",
                help: "The monospace font for the transcript and the prompt. Only fonts installed on this computer are offered.",
                control: Control::List(choices("font")),
            },
        ];
        #[cfg(feature = "kanban")]
        rows.push(Row {
            key: "kanban",
            section: "Appearance",
            title: "Kanban",
            help: "A bar down the left side to switch between mage and your kanban boards.",
            control: Control::Switch(self.kanban_bar()),
        });
        rows.extend([
            Row {
                key: "model",
                section: "Agent",
                title: "Model",
                help: "The model this tab uses. Connect more providers in Providers; ctrl-x m switches from the prompt.",
                control: Control::List(choices("model")),
            },
            Row {
                key: "agent",
                section: "Agent",
                title: "Agent",
                help: "Build has every tool; Plan only reads, to investigate and plan. Tab switches from the prompt.",
                control: Control::Choices(choices("agent")),
            },
            Row {
                key: "effort",
                section: "Agent",
                title: "Reasoning effort",
                help: "How hard the model thinks before it answers. More effort is slower and costs more.",
                control: Control::Choices(choices("effort")),
            },
            Row {
                key: "mode",
                section: "Agent",
                title: "Mode",
                help: "How much mage does before asking you. /normal, /accept-edits, /review-edits and /yolo switch from the prompt.",
                control: Control::Choices(choices("mode")),
            },
            Row {
                key: "explorer_model",
                section: "Agent",
                title: "Explorer model",
                help: "The model explore subagents use to search the code. Auto picks a smaller, faster one from the main model's provider.",
                control: Control::List(choices("explorer_model")),
            },
            Row {
                key: "learning",
                section: "Agent",
                title: "Learn from sessions",
                help: "Now and then after a turn, the model looks back over the conversation and saves memories and skills for you to review. Cheap on a hosted model; minutes on a slow local one.",
                control: Control::Switch(self.ws.config.learning.unwrap_or(true)),
            },
            Row {
                key: "learning_skill_steps",
                section: "Agent",
                title: "Skill review every",
                help: "Model requests without a skill saved before the model looks for one. More means rarer reviews.",
                control: Control::Choices(choices("learning_skill_steps")),
            },
            Row {
                key: "learning_memory_turns",
                section: "Agent",
                title: "Memory review every",
                help: "Your messages without a memory saved before the model looks for one. More means rarer reviews.",
                control: Control::Choices(choices("learning_memory_turns")),
            },
            Row {
                key: "goal_max_turns",
                section: "Agent",
                title: "Goal turn limit",
                help: "Turns /goal works before it stops and hands back to you, done or not. Any number can be set as goal_max_turns in the config file.",
                control: Control::Choices(choices("goal_max_turns")),
            },
        ]);
        if cfg!(feature = "cloud") {
            rows.extend([
                Row {
                    key: "server_compaction",
                    section: "Agent",
                    title: "Claude: server-side compaction (beta)",
                    help: "Lets Anthropic's servers shorten a long conversation instead of mage.",
                    control: Control::Switch(self.ws.config.server_compaction.unwrap_or(false)),
                },
                Row {
                    key: "clear_tool_results",
                    section: "Agent",
                    title: "Claude: clear old tool results (beta)",
                    help: "Drops the output of old tool calls from long conversations to save tokens.",
                    control: Control::Switch(self.ws.config.clear_tool_results.unwrap_or(false)),
                },
            ]);
        }
        rows.extend([
            Row {
                key: "edits",
                section: "Permissions",
                title: "File edits in the project",
                help: "Whether the model may change files inside the project without asking. Files outside it always ask.",
                control: Control::Choices(choices("edits")),
            },
            Row {
                key: "bash",
                section: "Permissions",
                title: "Shell commands not on the safe list",
                help: "Commands mage doesn't know to be harmless. With the sandbox on, they can't reach outside the project.",
                control: Control::Choices(choices("bash")),
            },
        ]);
        if cfg!(feature = "cloud") {
            rows.push(Row {
                key: "webfetch",
                section: "Permissions",
                title: "Web fetches",
                help: "Whether the model may open web pages without asking.",
                control: Control::Choices(choices("webfetch")),
            });
        }
        if !cfg!(feature = "force-sandbox") {
            rows.push(Row {
                key: "sandbox",
                section: "Sandbox",
                title: "Sandbox",
                help: "Runs shell commands so they can only change the project and temporary files.",
                control: Control::Switch(sandbox.wanted),
            });
        }
        rows.push(Row {
            key: "network",
            section: "Sandbox",
            title: "Network inside the sandbox",
            help: "Whether sandboxed commands can reach the network (to install packages, say).",
            control: Control::Switch(sandbox.network),
        });
        rows.push(Row {
            key: "speak_replies",
            section: "Voice",
            title: "Speak replies",
            help: "Reads every answer aloud. ctrl-x v talks to mage; /voice on starts the hands-free assistant. [voice] in the config picks the voices.",
            control: Control::Switch(state.speak_replies.unwrap_or(false)),
        });
        rows.push(Row {
            key: "voice_assistant",
            section: "Voice",
            title: "Voice assistant",
            help: "Hands-free: say the wake word (\"hey mage\"), pause, then ask; the answer is read aloud. Listens on this machine only.",
            control: Control::Switch(self.voice.assistant.is_some()),
        });
        rows.extend([
            Row {
                key: "mcp",
                section: "Extensions",
                title: "MCP servers",
                help: "The tool servers mage is connected to: their status, their tools, and reconnecting one.",
                control: Control::Button("Manage…"),
            },
            Row {
                key: "extensions",
                section: "Extensions",
                title: "Extensions and plugins",
                help: "Install, update and remove skill packs, plugins and MCP servers from marketplaces.",
                control: Control::Button("Browse…"),
            },
            Row {
                key: "skills",
                section: "Extensions",
                title: "Skills",
                help: "The skills mage has for this project, to read or run one.",
                control: Control::Button("Browse…"),
            },
            Row {
                key: "init",
                section: "Project",
                title: "AGENTS.md",
                help: "Has the model write or update this project's instructions file, read at the start of every session.",
                control: Control::Button("Create or update"),
            },
            Row {
                key: "reload",
                section: "Project",
                title: "Reload",
                help: "Rereads AGENTS.md, skills and the config after you've changed them outside mage.",
                control: Control::Button("Reload"),
            },
            Row {
                key: "trust-hooks",
                section: "Project",
                title: "Project hooks",
                help: "Hooks this project's own config defines stay off until you trust them.",
                control: Control::Button("Trust"),
            },
            Row {
                key: "memory",
                section: "Project",
                title: "Memory",
                help: "What mage remembers about this project: review, pin, edit or delete each memory.",
                control: Control::Button("Open"),
            },
            Row {
                key: "export-memory",
                section: "Project",
                title: "Export memories",
                help: "Writes them to .mage/MEMORY.md, for your team to review and commit.",
                control: Control::Button("Export"),
            },
            Row {
                key: "stats",
                section: "Usage",
                title: "Usage dashboard",
                help: "Spending and tokens by day, model and project, over 7, 30 or 90 days.",
                control: Control::Button("Open"),
            },
        ]);
        for (keys, what) in super::KEYMAP {
            rows.push(Row {
                key: "keymap",
                section: "Keyboard",
                title: what,
                help: "",
                control: Control::Info(keys),
            });
        }
        #[cfg(feature = "web-ui")]
        rows.push(Row {
            key: "web_ui",
            section: "Access",
            title: "Web UI",
            help: "Serves mage in a browser on this machine while the window is open. /web copies its link.",
            control: Control::Switch(self.web.is_some()),
        });
        rows
    }

    pub(super) fn render_settings_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let size = window.viewport_size();
        let Some(page) = self.settings_page.as_ref() else {
            return div().into_any_element();
        };
        let (section, open, search, scroll) = (
            page.section,
            page.open,
            page.search.clone(),
            page.scroll.clone(),
        );
        let query = search.read(cx).text().trim().to_lowercase();
        let providers = self.providers.as_ref().map(|(dialog, _)| dialog.clone());
        let all = self.settings_rows(window, cx);
        // Only sections this build has settings in.
        let sections: Vec<&(&str, &str)> = SECTIONS
            .iter()
            .filter(|(name, _)| all.iter().any(|r| r.section == *name))
            .collect();
        let rows: Vec<Row> = all
            .into_iter()
            .filter(|r| {
                if query.is_empty() {
                    r.section == section
                } else {
                    format!("{} {} {}", r.title, r.help, r.section)
                        .to_lowercase()
                        .contains(&query)
                }
            })
            .collect();

        // The sections, down the left.
        let mut nav = div()
            .id("settings-nav")
            .flex_none()
            .w(px(190.))
            .h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.))
            .py(px(12.))
            .px(px(8.))
            .border_r_1()
            .border_color(theme::border());
        for (name, _) in &sections {
            let chosen = query.is_empty() && *name == section;
            nav = nav.child(
                div()
                    .id(SharedString::from(format!("settings-section-{name}")))
                    .px(px(12.))
                    .py(px(6.))
                    .cursor_pointer()
                    .border_l_2()
                    .border_color(if chosen {
                        theme::primary()
                    } else {
                        theme::raised()
                    })
                    .bg(if chosen {
                        theme::selected_bg()
                    } else {
                        theme::raised()
                    })
                    .hover(|d| d.bg(theme::raised_high()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.show_settings_section(name, window, cx)
                    }))
                    .child(
                        div()
                            .text_color(if chosen {
                                theme::text()
                            } else {
                                theme::text_soft()
                            })
                            .font_weight(if chosen {
                                FontWeight::BOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .child(*name),
                    ),
            );
        }

        // The settings.
        let heading = if query.is_empty() {
            section.to_owned()
        } else {
            format!("Settings matching “{}”", search.read(cx).text().trim())
        };
        // Under the section's name, what it's about.
        let about = sections
            .iter()
            .find(|(name, _)| query.is_empty() && *name == section)
            .map(|(_, about)| *about);
        let mut list = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(24.))
                    .pt(px(20.))
                    .text_size(px(18.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(heading),
            )
            .child(
                div()
                    .px(px(24.))
                    .pb(px(8.))
                    .text_color(theme::muted())
                    .child(about.unwrap_or("")),
            );
        if rows.is_empty() {
            list = list.child(
                div()
                    .px(px(24.))
                    .py(px(12.))
                    .text_color(theme::muted())
                    .child("No setting matches that."),
            );
        }
        let mut last_section = "";
        for row in rows {
            if !query.is_empty() && row.section != last_section {
                list = list.child(
                    div()
                        .px(px(24.))
                        .pt(px(14.))
                        .pb(px(2.))
                        .text_size(theme::SMALL_SIZE)
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::muted())
                        .child(row.section.to_uppercase()),
                );
                last_section = row.section;
            }
            list = list.child(self.render_setting_row(row, open, cx));
        }
        list = list.child(div().h(px(24.)));

        let config = crate::config::global_dir().map(|d| d.join("config.toml"));
        let header = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(16.))
            .px(px(20.))
            .py(px(12.))
            .border_b_1()
            .border_color(theme::border())
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child("Settings"),
            )
            .child(
                div()
                    .flex_1()
                    .max_w(px(420.))
                    .px(px(10.))
                    .py(px(5.))
                    .bg(theme::prompt_bg())
                    .border_1()
                    .border_color(theme::border())
                    .child(search),
            )
            .child(div().flex_1())
            .when_some(config, |d, path| {
                d.child(
                    div()
                        .id("settings-open-config")
                        .cursor_pointer()
                        .text_color(theme::secondary())
                        .hover(|d| d.underline())
                        .child("Open config file")
                        .on_click(move |_, _, cx| cx.open_with_system(&path)),
                )
            })
            .child(
                div()
                    .id("settings-close")
                    .cursor_pointer()
                    .text_color(theme::muted())
                    .hover(|d| d.text_color(theme::text()))
                    .child("Close (esc)")
                    .on_click(
                        cx.listener(|this, _, window, cx| this.close_settings_page(window, cx)),
                    ),
            );

        div()
            .id("settings-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(theme::backdrop())
            .flex()
            .items_center()
            .justify_center()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_settings_page(window, cx)),
            )
            .child(
                div()
                    .id("settings-frame")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w((size.width * 0.9).min(px(1100.)))
                    .h(size.height * 0.88)
                    .bg(theme::raised())
                    .border_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(
                        div().flex_1().min_h_0().flex().flex_row().child(nav).child(
                            match providers.filter(|_| query.is_empty() && section == "Providers") {
                                Some(dialog) => div()
                                    .id("settings-providers")
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .child(dialog),
                                None => div()
                                    .id("settings-list")
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_y_scroll()
                                    .track_scroll(&scroll)
                                    .child(list),
                            },
                        ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn close_settings_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings_page = None;
        self.providers = None;
        self.focus_prompt(window, cx);
        cx.notify();
    }

    fn render_setting_row(
        &mut self,
        row: Row,
        open: Option<&'static str>,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let key = row.key;
        let mut text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .text_color(theme::text())
                    .font_weight(FontWeight::BOLD)
                    .child(row.title),
            )
            .when(!row.help.is_empty(), |d| {
                d.child(
                    div()
                        .text_size(theme::SMALL_SIZE)
                        .text_color(theme::muted())
                        .child(row.help),
                )
            });
        let compact = row.help.is_empty();
        let control: AnyElement = match &row.control {
            Control::Switch(on) => {
                let on = *on;
                div()
                    .id(SharedString::from(format!("setting-{key}")))
                    .flex_none()
                    .w(px(40.))
                    .h(px(22.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if on {
                        theme::primary()
                    } else {
                        theme::raised_high()
                    })
                    .border_1()
                    .border_color(if on {
                        theme::primary()
                    } else {
                        theme::border()
                    })
                    .flex()
                    .items_center()
                    .when(on, |d| d.justify_end())
                    .px(px(2.))
                    .child(div().size(px(16.)).rounded_full().bg(if on {
                        theme::bg()
                    } else {
                        theme::muted()
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| match key {
                        "sandbox" | "network" | "server_compaction" | "clear_tool_results"
                        | "learning" => this.toggle_setting(key, cx),
                        "sidebar" => this.toggle_sidebar(window, cx),
                        "voice_assistant" => {
                            this.voice_command(if on { "off" } else { "on" }, window, cx)
                        }
                        _ => this.set_setting(key, if on { "off" } else { "on" }, window, cx),
                    }))
                    .into_any_element()
            }
            Control::Choices(items) => {
                // What the chosen one means, under the help.
                if let Some(meaning) = items.iter().find(|i| i.current).and_then(meaning) {
                    text = text.child(
                        div()
                            .text_size(theme::SMALL_SIZE)
                            .text_color(theme::text_soft())
                            .child(meaning),
                    );
                }
                let mut group = div()
                    .flex_none()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .justify_end()
                    .max_w(px(460.))
                    .border_1()
                    .border_color(theme::border());
                for (n, item) in items.iter().enumerate() {
                    let (value, chosen) = (item.id.clone(), item.current);
                    group = group.child(
                        div()
                            .id(SharedString::from(format!("setting-{key}-{n}")))
                            .px(px(10.))
                            .py(px(4.))
                            .cursor_pointer()
                            .bg(if chosen {
                                theme::selected_bg()
                            } else {
                                theme::raised()
                            })
                            .text_color(if chosen {
                                theme::text()
                            } else {
                                theme::muted()
                            })
                            .when(chosen, |d| d.font_weight(FontWeight::BOLD))
                            .hover(|d| d.bg(theme::raised_high()))
                            .child(short(item))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_setting(key, &value, window, cx)
                            })),
                    );
                }
                group.into_any_element()
            }
            Control::Button(label) => div()
                .id(SharedString::from(format!("setting-{key}")))
                .flex_none()
                .px(px(14.))
                .py(px(5.))
                .cursor_pointer()
                .bg(theme::selected_bg())
                .text_color(theme::text())
                .hover(|d| d.bg(theme::raised_high()))
                .child(*label)
                .on_click(
                    cx.listener(move |this, _, window, cx| this.settings_button(key, window, cx)),
                )
                .into_any_element(),
            Control::Info(text) => div()
                .flex_none()
                .px(px(8.))
                .py(px(2.))
                .bg(theme::raised_high())
                .text_color(theme::text_soft())
                .child(*text)
                .into_any_element(),
            Control::List(items) => {
                let current = items
                    .iter()
                    .find(|i| i.current)
                    .map(short)
                    .unwrap_or_else(|| "Choose…".into());
                div()
                    .id(SharedString::from(format!("setting-{key}")))
                    .flex_none()
                    .min_w(px(220.))
                    .max_w(px(340.))
                    .px(px(10.))
                    .py(px(5.))
                    .cursor_pointer()
                    .bg(theme::prompt_bg())
                    .border_1()
                    .border_color(if open == Some(key) {
                        theme::primary()
                    } else {
                        theme::border()
                    })
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(theme::text())
                            .child(current),
                    )
                    .child(
                        div()
                            .text_color(theme::muted())
                            .child(if open == Some(key) { "▴" } else { "▾" }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(page) = this.settings_page.as_mut() {
                            page.open = if page.open == Some(key) {
                                None
                            } else {
                                Some(key)
                            };
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
        };
        let mut block = div()
            .mx(px(16.))
            .px(px(8.))
            .py(px(if compact { 7. } else { 14. }))
            .border_b_1()
            .border_color(theme::border())
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(24.))
                    .child(text)
                    .child(control),
            );
        // An open list: every choice, with what it means.
        if let (Control::List(items), true) = (&row.control, open == Some(key)) {
            let mut options = div()
                .id(SharedString::from(format!("setting-{key}-options")))
                .max_h(px(280.))
                .overflow_y_scroll()
                .bg(theme::prompt_bg())
                .border_1()
                .border_color(theme::border())
                .flex()
                .flex_col();
            for (n, item) in items.iter().enumerate() {
                let (value, chosen) = (item.id.clone(), item.current);
                let mut line = div()
                    .id(SharedString::from(format!("setting-{key}-option-{n}")))
                    .px(px(12.))
                    .py(px(6.))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .gap(px(10.))
                    .bg(if chosen {
                        theme::selected_bg()
                    } else {
                        theme::prompt_bg()
                    })
                    .hover(|d| d.bg(theme::raised_high()))
                    .child(
                        div()
                            .w(px(14.))
                            .text_color(theme::success())
                            .child(if chosen { "✓" } else { "" }),
                    )
                    .child(div().text_color(theme::text()).child(short(item)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_setting(key, &value, window, cx);
                        if let Some(page) = this.settings_page.as_mut() {
                            page.open = None;
                        }
                    }));
                if let Some(meaning) = meaning(item) {
                    line = line.child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::SMALL_SIZE)
                            .text_color(theme::muted())
                            .child(meaning),
                    );
                }
                if let Some(category) = item.category.clone().filter(|c| !c.is_empty()) {
                    line = line.child(
                        div()
                            .text_size(theme::SMALL_SIZE)
                            .text_color(theme::muted())
                            .child(category),
                    );
                }
                options = options.child(line);
            }
            block = block.child(options);
        }
        block
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_read_as_a_short_name_and_a_meaning() {
        let item = PickerItem {
            id: "normal".into(),
            title: "Normal: ask before risky actions".into(),
            ..Default::default()
        };
        assert_eq!(short(&item), "Normal");
        assert_eq!(meaning(&item).as_deref(), Some("Ask before risky actions"));
        let effort = PickerItem {
            id: "high".into(),
            title: "high".into(),
            description: Some("Thorough".into()),
            ..Default::default()
        };
        assert_eq!(
            (short(&effort), meaning(&effort).as_deref()),
            ("high".into(), Some("Thorough"))
        );
    }

    #[test]
    fn every_section_listed_is_one_settings_use() {
        // The sections a setting can name are the ones on the left.
        for name in [
            "Appearance",
            "Agent",
            "Permissions",
            "Sandbox",
            "Voice",
            "Access",
        ] {
            assert!(SECTIONS.iter().any(|(s, _)| *s == name), "{name}");
        }
    }
}
