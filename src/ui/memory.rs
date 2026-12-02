//! The Memory panel: view, review, pin, edit and delete what mage remembers about
//! this project, and review the skills it learned; `/remember`; and exporting to
//! `.mage/MEMORY.md`.

use gpui::*;

use super::picker::{PickerItem, PickerKind};
use super::view::MageView;

fn item(
    id: String,
    title: String,
    description: Option<String>,
    category: Option<&str>,
) -> PickerItem {
    PickerItem {
        id,
        title,
        description,
        category: category.map(str::to_owned),
        footer: None,
        current: false,
        disabled: false,
    }
}

impl MageView {
    fn project(&self) -> String {
        crate::memory::project_key(&self.ws.cwd)
    }

    /// Skills mage learned or changed, for this project and the user's own.
    fn learned_skills(&self) -> Vec<crate::learn::Learned> {
        crate::learn::log()
            .learned(&crate::learn::skill_roots(&self.ws.cwd))
            .unwrap_or_default()
    }

    fn learned_skill_items(&self) -> Vec<PickerItem> {
        self.learned_skills()
            .into_iter()
            .map(|s| {
                let mut notes = vec![match s.created_by.as_str() {
                    "review" => "learned in the background".to_owned(),
                    "agent" => "written in a turn".to_owned(),
                    _ => "changed by mage".to_owned(),
                }];
                if s.patches > 0 {
                    notes.push(format!(
                        "{} change{}",
                        s.patches,
                        if s.patches == 1 { "" } else { "s" }
                    ));
                }
                notes.push(format!("used {}\u{d7}", s.uses));
                if !s.reason.is_empty() {
                    notes.push(s.reason.clone());
                }
                let when = chrono::DateTime::from_timestamp(s.changed, 0)
                    .map(|d| d.with_timezone(&chrono::Local).format("%b %-d").to_string())
                    .unwrap_or_default();
                notes.push(when);
                item(
                    format!("skill:{}", s.path.display()),
                    format!("Skill: {}", s.name),
                    Some(notes.join(" \u{b7} ")),
                    Some(if s.reviewed {
                        "Learned skills"
                    } else {
                        "New: review these"
                    }),
                )
            })
            .collect()
    }

    pub(super) fn memory_items(&self) -> Vec<PickerItem> {
        let list = crate::memory::get()
            .list(&self.project())
            .unwrap_or_default();
        let skills = self.learned_skill_items();
        if list.is_empty() && skills.is_empty() {
            return vec![PickerItem {
                disabled: true,
                ..item(
                    "none".into(),
                    "Nothing remembered yet".into(),
                    Some(
                        "The model saves facts as it works; /remember <text> adds one yourself."
                            .into(),
                    ),
                    None,
                )
            }];
        }
        let (new_skills, old_skills): (Vec<_>, Vec<_>) = skills
            .into_iter()
            .partition(|i| i.category.as_deref() == Some("New: review these"));
        let memories = list.into_iter().map(|m| {
            let mut notes = vec![m.kind.clone()];
            if m.project.is_empty() {
                notes.push("global".into());
            }
            if m.pinned {
                notes.push("pinned".into());
            }
            let when = chrono::DateTime::from_timestamp(m.created, 0)
                .map(|d| d.with_timezone(&chrono::Local).format("%b %-d").to_string())
                .unwrap_or_default();
            notes.push(when);
            let category = if m.reviewed {
                "Remembered"
            } else {
                "New: review these"
            };
            item(
                format!("mem:{}", m.id),
                m.text,
                Some(notes.join(" \u{b7} ")),
                Some(category),
            )
        });
        // What needs review first: new skills, then memories (new ones lead), then the
        // skills already kept.
        new_skills
            .into_iter()
            .chain(memories)
            .chain(old_skills)
            .collect()
    }

    fn skill_action_items(&self, path: &std::path::Path) -> Vec<PickerItem> {
        let Some(skill) = self.learned_skills().into_iter().find(|s| s.path == path) else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if !skill.reviewed {
            items.push(item(
                "keep".into(),
                "Keep".into(),
                Some("Mark it reviewed".into()),
                None,
            ));
        }
        items.push(item(
            "open".into(),
            "Open SKILL.md".into(),
            Some(skill.path.display().to_string()),
            None,
        ));
        if !skill.session.is_empty() {
            items.push(item(
                "source".into(),
                "Open the session it came from".into(),
                None,
                None,
            ));
        }
        items.push(item(
            "delete".into(),
            "Archive".into(),
            Some("Move it into .archive beside it; move it back to restore".into()),
            None,
        ));
        items
    }

    pub(super) fn memory_action_items(&self) -> Vec<PickerItem> {
        if let Some(path) = &self.skill_target {
            return self.skill_action_items(path);
        }
        let Some(memory) = self
            .memory_target
            .and_then(|id| crate::memory::get().get(id).ok().flatten())
        else {
            return Vec::new();
        };
        let mut items = Vec::new();
        if !memory.reviewed {
            items.push(item(
                "keep".into(),
                "Keep".into(),
                Some("Mark it reviewed".into()),
                None,
            ));
        }
        items.push(if memory.pinned {
            item(
                "unpin".into(),
                "Unpin".into(),
                Some("Recall it only when relevant".into()),
                None,
            )
        } else {
            item(
                "pin".into(),
                "Pin".into(),
                Some("Remind the model of it every time".into()),
                None,
            )
        });
        items.push(item(
            "edit".into(),
            "Edit".into(),
            Some("Put it in the prompt to change and save again".into()),
            None,
        ));
        if !memory.session.is_empty() {
            items.push(item(
                "source".into(),
                "Open the session it came from".into(),
                memory
                    .reason
                    .is_empty()
                    .then_some(String::new())
                    .or(Some(format!("why: {}", memory.reason))),
                None,
            ));
        }
        items.push(item("delete".into(), "Delete".into(), None, None));
        items
    }

    /// Enter on a memory: what to do with it.
    pub(super) fn open_memory(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = id.strip_prefix("skill:") {
            self.memory_target = None;
            self.skill_target = Some(path.into());
            self.open_picker(PickerKind::MemoryAction, window, cx);
            return;
        }
        self.skill_target = None;
        let Some(id) = id.strip_prefix("mem:").and_then(|n| n.parse().ok()) else {
            return;
        };
        self.memory_target = Some(id);
        self.open_picker(PickerKind::MemoryAction, window, cx);
    }

    pub(super) fn memory_action(
        &mut self,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(path) = self.skill_target.take() {
            self.skill_action(&path, action, window, cx);
            return;
        }
        let Some(id) = self.memory_target.take() else {
            return;
        };
        let memories = crate::memory::get();
        let result = match action {
            "keep" => memories.mark_reviewed(id),
            "pin" => memories.set_pinned(id, true),
            "unpin" => memories.set_pinned(id, false),
            "delete" => memories.delete(id),
            "edit" => {
                if let Ok(Some(memory)) = memories.get(id) {
                    let _ = memories.delete(id);
                    let text = format!("/remember {}", memory.text);
                    self.input.update(cx, |input, cx| input.set_text(text, cx));
                    self.show_toast("Edit it and press enter to save it again.", false, cx);
                }
                return;
            }
            "source" => {
                if let Ok(Some(memory)) = memories.get(id) {
                    match crate::session::Session::load(&memory.session) {
                        Ok(session) => {
                            if !self.new_tab(window, cx) {
                                return;
                            }
                            self.session = session;
                            self.follow = true;
                        }
                        Err(_) => self.show_toast("That session was deleted.", true, cx),
                    }
                }
                return;
            }
            _ => return,
        };
        if let Err(error) = result {
            self.show_toast(format!("{error:#}"), true, cx);
        }
        // Back to the list, so several can be reviewed in a row.
        self.open_picker(PickerKind::Memory, window, cx);
    }

    fn skill_action(
        &mut self,
        path: &std::path::Path,
        action: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let log = crate::learn::log();
        let result = match action {
            "keep" => log.mark_reviewed(path),
            "open" => {
                let _ = log.mark_reviewed(path);
                cx.open_url(&format!("file://{}", path.display()));
                return;
            }
            "delete" => self.archive_skill(path),
            "source" => {
                let session = self
                    .learned_skills()
                    .into_iter()
                    .find(|s| s.path == path)
                    .map(|s| s.session)
                    .unwrap_or_default();
                match crate::session::Session::load(&session) {
                    Ok(session) => {
                        if !self.new_tab(window, cx) {
                            return;
                        }
                        self.session = session;
                        self.follow = true;
                    }
                    Err(_) => self.show_toast("That session was deleted.", true, cx),
                }
                return;
            }
            _ => return,
        };
        if let Err(error) = result {
            self.show_toast(format!("{error:#}"), true, cx);
        }
        self.open_picker(PickerKind::Memory, window, cx);
    }

    fn archive_skill(&mut self, path: &std::path::Path) -> anyhow::Result<()> {
        let skill =
            crate::skills::at(path).ok_or_else(|| anyhow::anyhow!("{} is gone", path.display()))?;
        crate::skills::archive(&skill)?;
        // The model stops seeing it.
        self.ws.refresh_skills();
        Ok(())
    }

    /// `/remember <text>`: the user's own memory, reviewed already.
    pub(super) fn remember(&mut self, text: &str, cx: &mut Context<Self>) {
        let text = text.trim();
        if text.is_empty() {
            self.show_toast("Write what to remember: /remember <text>", true, cx);
            return;
        }
        if crate::policy::looks_secret(text) {
            self.show_toast(
                "That looks like a secret; memories aren't the place for credentials.",
                true,
                cx,
            );
            return;
        }
        match crate::memory::get().add(
            &self.project(),
            "project",
            text,
            "",
            &self.session.id,
            false,
        ) {
            Ok(_) => self.show_toast("Remembered.", false, cx),
            Err(error) => self.show_toast(format!("{error:#}"), true, cx),
        }
    }

    /// Writes `.mage/MEMORY.md` for the team to review and commit.
    pub(super) fn export_memory(&mut self, cx: &mut Context<Self>) {
        let root = crate::context::project_root(&self.ws.cwd);
        let path = root.join(".mage/MEMORY.md");
        let result = crate::memory::get()
            .export(&self.project())
            .and_then(|text| {
                std::fs::create_dir_all(root.join(".mage"))?;
                std::fs::write(&path, text)?;
                Ok(())
            });
        match result {
            Ok(()) => self.show_toast(
                format!(
                    "Wrote {}",
                    path.strip_prefix(&root).unwrap_or(&path).display()
                ),
                false,
                cx,
            ),
            Err(error) => self.show_toast(format!("Couldn't export: {error:#}"), true, cx),
        }
    }

    /// ctrl-d twice on a memory in the panel.
    pub(super) fn delete_memory(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(path) = id.strip_prefix("skill:") {
            match self.archive_skill(std::path::Path::new(path)) {
                Ok(()) => {
                    if let Some((picker, _)) = &self.picker {
                        let id = id.to_owned();
                        picker.update(cx, |picker, cx| picker.remove_item(&id, cx));
                    }
                }
                Err(error) => self.show_toast(format!("{error:#}"), true, cx),
            }
            return;
        }
        if let Some(n) = id.strip_prefix("mem:").and_then(|n| n.parse().ok()) {
            let _ = crate::memory::get().delete(n);
            if let Some((picker, _)) = &self.picker {
                let id = id.to_owned();
                picker.update(cx, |picker, cx| picker.remove_item(&id, cx));
            }
        }
    }
}
