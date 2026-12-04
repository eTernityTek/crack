//! Settings: theme, font, default effort, mode, permissions and the rest. What each
//! setting can be and how a choice is applied live here, shared by the Settings page
//! (`ui/settings_page.rs`, ctrl-, and /settings) and the keyboard list it replaced.
//! Choices apply at once; theme and font are remembered in mage's state, the rest is
//! written to the user's own config file.

use gpui::*;

use super::picker::{PickerItem, PickerKind};
use super::theme;
use super::view::MageView;

fn item(id: &str, title: &str, value: String, current: bool) -> PickerItem {
    PickerItem {
        id: id.into(),
        title: title.into(),
        description: Some(value),
        category: None,
        footer: None,
        current,
        disabled: false,
    }
}

impl MageView {
    fn permission(&self, key: &str) -> &str {
        let p = &self.ws.config.permissions;
        let value = match key {
            "edits" => p.edits.as_deref(),
            "bash" => p.bash.as_deref(),
            _ => p.webfetch.as_deref(),
        };
        value.unwrap_or(if key == "bash" { "ask" } else { "allow" })
    }

    pub(super) fn settings_items(&self) -> Vec<PickerItem> {
        let sandbox = crate::policy::Sandbox::resolve(&self.ws.config.permissions);
        let effort = self.selection.effort.as_str().to_owned();
        let mut items = vec![
            item("theme", "Theme", theme::theme_name(), false),
            item("font", "Font", theme::font().to_string(), false),
            item("effort", "Reasoning effort", effort, false),
            item(
                "explorer_model",
                "Explorer model (explore subagents)",
                self.ws
                    .config
                    .explorer_model
                    .clone()
                    .unwrap_or_else(|| "auto: a smaller model from the same provider".into()),
                false,
            ),
            item("mode", "Mode", self.selection.mode.label().into(), false),
            item(
                "edits",
                "File edits in the project",
                self.permission("edits").into(),
                false,
            ),
            item(
                "bash",
                "Shell commands not on the safe list",
                format!("{} (the sandbox lets them run)", self.permission("bash")),
                false,
            ),
        ];
        #[cfg(feature = "kanban")]
        items.push(item(
            "kanban",
            "Kanban (a left bar to switch between mage and your boards)",
            if self.kanban_bar() {
                "on".into()
            } else {
                "off".into()
            },
            false,
        ));
        items.push(item(
            "speak_replies",
            "Speak replies (read every answer aloud; [voice] in the config picks the voice)",
            if crate::state::State::load().speak_replies.unwrap_or(false) {
                "on".into()
            } else {
                "off".into()
            },
            false,
        ));
        #[cfg(feature = "web-ui")]
        items.push(item(
            "web_ui",
            "Web UI (mage in a browser, on this machine)",
            if self.web.is_some() {
                "on".into()
            } else {
                "off".into()
            },
            false,
        ));
        if cfg!(feature = "cloud") {
            items.push(item(
                "webfetch",
                "Web fetches",
                self.permission("webfetch").into(),
                false,
            ));
        }
        if cfg!(feature = "cloud") {
            let on_off = |v: Option<bool>| if v.unwrap_or(false) { "on" } else { "off" };
            items.push(item(
                "server_compaction",
                "Claude: server-side compaction (beta)",
                on_off(self.ws.config.server_compaction).into(),
                false,
            ));
            items.push(item(
                "clear_tool_results",
                "Claude: clear old tool results (beta)",
                on_off(self.ws.config.clear_tool_results).into(),
                false,
            ));
        }
        items.push(item(
            "learning",
            "Learn from sessions",
            if self.ws.config.learning.unwrap_or(true) {
                "on".into()
            } else {
                "off".into()
            },
            false,
        ));
        if !cfg!(feature = "force-sandbox") {
            items.push(item(
                "sandbox",
                "Sandbox",
                if sandbox.wanted {
                    "on".into()
                } else {
                    "off".into()
                },
                false,
            ));
        }
        items.push(item(
            "network",
            "Network inside the sandbox",
            if sandbox.network {
                "allowed".into()
            } else {
                "blocked".into()
            },
            false,
        ));
        for i in &mut items {
            i.category = Some(match i.id.as_str() {
                "theme" | "font" => "Appearance".into(),
                "web_ui" => "Access".into(),
                "kanban" => "Appearance".into(),
                "speak_replies" => "Voice".into(),
                "effort" | "explorer_model" | "mode" | "server_compaction"
                | "clear_tool_results" | "learning" => "Agent".into(),
                _ => "Permissions".into(),
            });
        }
        items
    }

    pub(super) fn settings_value_items(&self, cx: &App) -> Vec<PickerItem> {
        match self.settings_target.clone() {
            Some(key) => self.setting_choices(&key, cx),
            None => Vec::new(),
        }
    }

    /// What setting `key` can be set to, the current one marked.
    pub(super) fn setting_choices(&self, key: &str, cx: &App) -> Vec<PickerItem> {
        let choice = |id: &str, title: &str, current: bool| item(id, title, String::new(), current);
        match Some(key) {
            Some("effort") => self.effort_items(),
            Some("agent") => self.agent_items(),
            // The models of connected providers (Providers connects more).
            Some("model") => self
                .model_items()
                .into_iter()
                .filter(|m| {
                    m.category.as_deref() != Some("Recent") && !m.id.starts_with("connect:")
                })
                .collect(),
            Some("theme") => {
                let current = theme::theme_name();
                [
                    ("dark".to_owned(), "Dark".to_owned()),
                    ("light".to_owned(), "Light".to_owned()),
                ]
                .into_iter()
                .chain(theme::user_themes().into_iter().map(|n| (n.clone(), n)))
                .map(|(id, title)| choice(&id, &title, current == id))
                .collect()
            }
            Some("speak_replies") => {
                let on = crate::state::State::load().speak_replies.unwrap_or(false);
                vec![choice("off", "Off", !on), choice("on", "On", on)]
            }
            #[cfg(feature = "kanban")]
            Some("kanban") => vec![
                choice("off", "Off", !self.kanban_bar()),
                choice(
                    "on",
                    "On: a left bar with mage and the kanban",
                    self.kanban_bar(),
                ),
            ],
            #[cfg(feature = "web-ui")]
            Some("web_ui") => vec![
                choice("off", "Off", self.web.is_none()),
                choice(
                    "on",
                    "On: serve it on this machine while the window is open",
                    self.web.is_some(),
                ),
            ],
            Some("font") => {
                let installed = cx.text_system().all_font_names();
                let current = theme::font();
                theme::MONOSPACE_FONTS
                    .iter()
                    .filter(|f| installed.iter().any(|i| i == *f))
                    .map(|f| choice(f, f, current.as_ref() == *f))
                    .chain(std::iter::once(choice(
                        "monospace",
                        "System monospace",
                        current.as_ref() == "monospace",
                    )))
                    .collect()
            }
            Some(key @ ("learning_skill_steps" | "learning_memory_turns")) => {
                let config = &self.ws.config;
                let now = if key == "learning_skill_steps" {
                    config.learning_skill_steps
                } else {
                    config.learning_memory_turns
                }
                .unwrap_or(10);
                let unit = if key == "learning_skill_steps" {
                    "requests"
                } else {
                    "messages"
                };
                [5, 10, 20, 50]
                    .iter()
                    .map(|n| choice(&n.to_string(), &format!("{n} {unit}"), *n == now))
                    .collect()
            }
            Some("goal_max_turns") => {
                let now = self
                    .ws
                    .config
                    .goal_max_turns
                    .unwrap_or(crate::goal::DEFAULT_MAX_TURNS);
                let mut list: Vec<_> = [10, 25, 50, 100]
                    .iter()
                    .map(|n| choice(&n.to_string(), &format!("{n} turns"), *n == now))
                    .collect();
                // A number set in the config file shows as picked too.
                if ![10, 25, 50, 100].contains(&now) {
                    list.push(choice(&now.to_string(), &format!("{now} turns"), true));
                }
                list
            }
            Some("mode") => {
                let mode = self.selection.mode;
                #[allow(unused_mut)]
                let mut list = vec![
                    choice(
                        "normal",
                        "Normal: ask before risky actions",
                        mode == crate::policy::Mode::Normal,
                    ),
                    choice(
                        "accept-edits",
                        "Accept edits: file edits never ask",
                        mode == crate::policy::Mode::AcceptEdits,
                    ),
                    choice(
                        "review",
                        "Review edits: see each change and keep it hunk by hunk",
                        mode == crate::policy::Mode::Review,
                    ),
                ];
                #[cfg(feature = "yolo")]
                list.push(choice(
                    "yolo",
                    "YOLO: run everything except deny rules",
                    mode == crate::policy::Mode::Yolo,
                ));
                list
            }
            Some(key @ ("edits" | "webfetch")) => {
                let now = self.permission(key);
                vec![
                    choice("allow", "Allow", now == "allow"),
                    choice("ask", "Ask first", now == "ask"),
                ]
            }
            Some("explorer_model") => {
                let now = self.ws.config.explorer_model.clone();
                let mut list = vec![item(
                    "auto",
                    "Auto",
                    "a smaller, faster model from the main model's provider".into(),
                    now.is_none(),
                )];
                list.extend(
                    self.model_items()
                        .into_iter()
                        .filter(|m| {
                            m.category.as_deref() != Some("Recent") && !m.id.starts_with("connect:")
                        })
                        .map(|mut m| {
                            m.current = now.as_deref() == Some(m.id.as_str());
                            m
                        }),
                );
                list
            }
            Some("bash") => {
                let now = self.permission("bash");
                vec![
                    choice("ask", "Ask first", now == "ask"),
                    choice("allow", "Allow", now == "allow"),
                ]
            }
            _ => Vec::new(),
        }
    }

    /// Settings that are flipped rather than chosen from a list.
    pub(super) fn toggle_setting(&mut self, key: &str, cx: &mut Context<Self>) {
        match key {
            "sandbox" => self.toggle_sandbox(false, cx),
            "network" => self.toggle_sandbox(true, cx),
            "learning" => {
                // On unless turned off (see crate::learn::Settings::from_config).
                let on = !self.ws.config.learning.unwrap_or(true);
                self.ws.config.learning = Some(on);
                match crate::config::set_user_top_value(key, on.into()) {
                    Ok(path) => self.show_toast(format!("Saved to {}", path.display()), false, cx),
                    Err(error) => self.show_toast(format!("Couldn't save: {error:#}"), true, cx),
                }
            }
            "server_compaction" | "clear_tool_results" => {
                let config = &mut self.ws.config;
                let slot = if key == "server_compaction" {
                    &mut config.server_compaction
                } else {
                    &mut config.clear_tool_results
                };
                let on = !slot.unwrap_or(false);
                *slot = Some(on);
                match crate::config::set_user_top_value(key, on.into()) {
                    Ok(path) => self.show_toast(format!("Saved to {}", path.display()), false, cx),
                    Err(error) => self.show_toast(format!("Couldn't save: {error:#}"), true, cx),
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Enter on a setting: open its choices (or toggle it).
    pub(super) fn open_setting(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        match id {
            "effort" => self.open_picker(PickerKind::Effort, window, cx),
            "sandbox" | "network" | "server_compaction" | "clear_tool_results" | "learning" => {
                self.toggle_setting(id, cx);
                self.open_picker(PickerKind::Settings, window, cx);
            }
            other => {
                self.settings_target = Some(other.to_owned());
                self.open_picker(PickerKind::SettingsValue, window, cx);
            }
        }
    }

    pub(super) fn apply_setting(
        &mut self,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.settings_target.take() else {
            return;
        };
        self.set_setting(&key, value, window, cx);
        self.open_picker(PickerKind::Settings, window, cx);
    }

    /// Sets `key` to `value` (one of its [`setting_choices`](Self::setting_choices)).
    pub(super) fn set_setting(
        &mut self,
        key: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match key {
            "effort" => {
                if let Some(effort) = crate::providers::Effort::parse(value) {
                    self.set_effort(effort, cx);
                }
            }
            "learning_skill_steps" | "learning_memory_turns" | "goal_max_turns" => {
                if let Ok(n) = value.parse::<u32>() {
                    if key == "learning_skill_steps" {
                        self.ws.config.learning_skill_steps = Some(n);
                    } else if key == "goal_max_turns" {
                        self.ws.config.goal_max_turns = Some(n);
                    } else {
                        self.ws.config.learning_memory_turns = Some(n);
                    }
                    match crate::config::set_user_top_value(key, i64::from(n).into()) {
                        Ok(path) => {
                            self.show_toast(format!("Saved to {}", path.display()), false, cx)
                        }
                        Err(error) => {
                            self.show_toast(format!("Couldn't save: {error:#}"), true, cx)
                        }
                    }
                }
                cx.notify();
            }
            "agent" => {
                if let Some(agent) = crate::tools::Agent::parse(value) {
                    self.selection.agent = agent;
                }
            }
            "model" => self.set_model(value.to_owned(), cx),
            "theme" => {
                theme::set_theme(value);
                crate::state::State::update(|s| s.theme = Some(value.to_owned()));
                cx.refresh_windows();
            }
            "speak_replies" => {
                let on = value == "on";
                crate::state::State::update(|s| s.speak_replies = Some(on));
                if !on {
                    self.stop_speaking();
                }
                cx.notify();
            }
            #[cfg(feature = "kanban")]
            "kanban" => {
                let on = value == "on";
                crate::state::State::update(|s| s.kanban = Some(on));
                if !on {
                    self.show_kanban(false, window, cx);
                }
                cx.notify();
            }
            #[cfg(feature = "web-ui")]
            "web_ui" => {
                let on = value == "on";
                crate::state::State::update(|s| s.web_ui = Some(on));
                self.set_web_ui(on, true, cx);
            }
            "font" => {
                theme::set_font(value);
                crate::state::State::update(|s| s.font = Some(value.to_owned()));
                cx.refresh_windows();
            }
            "mode" => match value {
                "accept-edits" => self.set_mode(crate::policy::Mode::AcceptEdits, cx),
                "review" => self.set_mode(crate::policy::Mode::Review, cx),
                #[cfg(feature = "yolo")]
                "yolo" => self.set_mode(crate::policy::Mode::Yolo, cx),
                _ => self.set_mode(crate::policy::Mode::Normal, cx),
            },
            "explorer_model" => {
                let saved = if value == "auto" {
                    self.ws.config.explorer_model = None;
                    crate::config::remove_user_top_value(&["explorer_model", "subagent_model"])
                } else {
                    self.ws.config.explorer_model = Some(value.to_owned());
                    crate::config::remove_user_top_value(&["subagent_model"]).and_then(|_| {
                        crate::config::set_user_top_value("explorer_model", value.into())
                    })
                };
                match saved {
                    Ok(path) => self.show_toast(format!("Saved to {}", path.display()), false, cx),
                    Err(error) => self.show_toast(format!("Couldn't save: {error:#}"), true, cx),
                }
            }
            key @ ("edits" | "bash" | "webfetch") => {
                let permissions = &mut self.ws.config.permissions;
                let slot = match key {
                    "edits" => &mut permissions.edits,
                    "bash" => &mut permissions.bash,
                    _ => &mut permissions.webfetch,
                };
                *slot = Some(value.to_owned());
                match crate::config::set_user_value("permissions", key, value.into()) {
                    Ok(path) => self.show_toast(format!("Saved to {}", path.display()), false, cx),
                    Err(error) => self.show_toast(format!("Couldn't save: {error:#}"), true, cx),
                }
            }
            _ => {}
        }
        let _ = window;
        cx.notify();
    }
}
