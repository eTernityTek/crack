//! A board: its columns side by side, cards dragged between them, and Send To Agent,
//! which hands a column's cards to mage in a new tab. And the board's settings.

use super::form::{self, Spec};
use super::style;
use super::{KanbanView, Page, button, field, field_block, heading, link};
use crate::ui::theme;
use autokan::actions::boards::{CardView, ColumnView};
use gpui::{
    Context, FontWeight, IntoElement, ParentElement, SharedString, Styled, Window, div, prelude::*,
    px,
};
use serde_json::{Value, json};

/// A card being dragged.
#[derive(Clone)]
pub struct DraggedCard {
    pub id: i64,
    pub title: String,
}

/// A column being dragged (to reorder).
#[derive(Clone)]
pub struct DraggedColumn {
    pub id: i64,
    pub name: String,
}

/// What follows the pointer while dragging.
pub struct DragPreview(SharedString);

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(10.))
            .py(px(6.))
            .bg(theme::selected_bg())
            .text_color(theme::text())
            .border_l_2()
            .border_color(theme::primary())
            .child(self.0.clone())
    }
}

/// The board's settings page.
pub struct Settings {
    pub labels: Vec<autokan::actions::boards::LabelView>,
    pub label_colors: Vec<(String, String)>,
    pub can_link: bool,
    pub sync: Option<Value>,
    /// Picked colour for a new label.
    pub new_label_color: String,
}

const SETTINGS: &[Spec] = &[
    form::text("name", "Board name", ""),
    form::multiline(
        "agent_system_prompt",
        "Instructions for the agent on this board",
        "Added to every Send To Agent from this board.",
    ),
];

const COLUMN: &[Spec] = &[
    form::text("name", "Column name", ""),
    form::multiline(
        "agent_prompt",
        "Send To Agent prompt",
        "What mage is asked to do with this column's cards.",
    ),
];

impl KanbanView {
    pub(crate) fn set_board_settings(&mut self, s: Value, cx: &mut Context<Self>) {
        self.set_form("board-settings", SETTINGS, &s, cx);
        let sync_specs = [
            form::choice(
                "provider",
                "Service",
                "",
                &s["sync_providers"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|p| Some((p[0].as_str()?, p[1].as_str()?)))
                    .collect::<Vec<_>>(),
            ),
            form::text(
                "base_url",
                "Server address",
                "Leave empty for github.com or gitlab.com.",
            ),
            form::secret(
                "token",
                "Access token",
                "GitHub: the `project` scope (and `repo` to edit issues). GitLab: `api`.",
            ),
            form::text("github_owner", "GitHub owner (user or organisation)", ""),
            form::text("github_number", "GitHub project number (in its URL)", ""),
            form::text("gitlab_project", "GitLab project path (group/project)", ""),
            form::text(
                "gitlab_board",
                "GitLab board (empty: the project's first)",
                "",
            ),
        ];
        self.set_form("board-sync", &sync_specs, &json!({}), cx);
        self.board_settings = Some(Settings {
            labels: serde_json::from_value(s["labels"].clone()).unwrap_or_default(),
            label_colors: serde_json::from_value(s["label_colors"].clone()).unwrap_or_default(),
            can_link: s["can_link"] == true,
            sync: s.get("sync").filter(|v| !v.is_null()).cloned(),
            new_label_color: "blue".into(),
        });
    }

    pub(crate) fn render_board(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(board) = self.board.clone() else {
            return div()
                .p(px(20.))
                .text_color(theme::muted())
                .child("Loading…")
                .into_any_element();
        };
        let (board_id, project_id, team_id) = (board.id, board.project_id, board.team_id);
        let mut crumbs = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .px(px(20.))
            .py(px(10.))
            .border_b_1()
            .border_color(theme::border())
            .child(
                link("crumb-team", board.team_name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.go(Page::Team(team_id), cx))),
            )
            .child(
                div()
                    .text_color(theme::muted())
                    .text_size(px(16.))
                    .child("›"),
            )
            .child(link("crumb-project", board.project_name.clone()).on_click(
                cx.listener(move |this, _, _, cx| this.go(Page::Project(project_id), cx)),
            ))
            .child(
                div()
                    .text_color(theme::muted())
                    .text_size(px(16.))
                    .child("›"),
            )
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(board.name.clone()),
            );
        if board.synced {
            crumbs = crumbs.child(div().child(style::pill(
                "⟳ synced",
                theme::raised_high(),
                theme::secondary(),
            )));
        }
        crumbs = crumbs.child(div().flex_1());
        if board.access.manage {
            crumbs = crumbs.child(link("board-settings", "Settings").on_click(
                cx.listener(move |this, _, _, cx| this.go(Page::BoardSettings(board_id), cx)),
            ));
        }
        let mut columns = div()
            .id("board-columns")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(14.))
            .px(px(20.))
            .pt(px(16.))
            .pb(px(16.))
            .overflow_x_scroll();
        for column in &board.columns {
            columns = columns.child(self.render_column(&board, column, cx));
        }
        if board.access.manage && self.adding != Some(0) {
            columns = columns.child(
                div()
                    .id("add-column-open")
                    .w(px(220.))
                    .flex_none()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(style::RADIUS))
                    .border_1()
                    .border_dashed()
                    .border_color(theme::raised_max())
                    .cursor_pointer()
                    .text_color(theme::muted())
                    .hover(|d| d.text_color(theme::text()).border_color(theme::primary()))
                    .child("+ Add a column")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.adding = Some(0);
                        cx.notify();
                    })),
            );
        }
        if board.access.manage && self.adding == Some(0) {
            let new_column = self.input("new-column", "Column name", cx);
            columns = columns.child(
                style::panel(false)
                    .w(px(260.))
                    .flex_none()
                    .p(px(10.))
                    .gap(px(8.))
                    .child(field_block(&new_column))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(10.))
                            .items_center()
                            .child(button("add-column", "Add column").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    let name = this.take_input("new-column", cx);
                                    if !name.is_empty() {
                                        this.act(
                                            "POST",
                                            format!("/api/v1/boards/{board_id}/columns"),
                                            json!({"name": name}),
                                            cx,
                                        );
                                    }
                                    this.adding = None;
                                },
                            )))
                            .child(link("add-column-cancel", "Cancel").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.adding = None;
                                    cx.notify();
                                },
                            ))),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(crumbs)
            .child(columns)
            .into_any_element()
    }

    fn render_column(
        &mut self,
        board: &autokan::actions::boards::BoardView,
        column: &ColumnView,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let column_id = column.id;
        let cards: Vec<&CardView> = board
            .cards
            .iter()
            .filter(|c| c.column_id == column.id)
            .collect();
        let editing = self.forms.contains_key(&format!("column-{column_id}"));
        let mut header = div()
            .id(("column-head", column_id as usize))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .px(px(12.))
            .pt(px(10.))
            .pb(px(4.))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(column.name.to_uppercase()),
            )
            .child(div().flex_1())
            .child(style::count(cards.len()));
        if board.access.manage {
            let name = column.name.clone();
            header = header
                .on_drag(
                    DraggedColumn {
                        id: column_id,
                        name: name.clone(),
                    },
                    |dragged, _, _, cx| cx.new(|_| DragPreview(dragged.name.clone().into())),
                )
                .child(
                    link(("column-edit", column_id as usize), "⋯")
                        .px(px(4.))
                        .text_color(theme::muted())
                        .on_click(cx.listener({
                            let column = column.clone();
                            move |this, _, _, cx| {
                                let key = format!("column-{}", column.id);
                                if this.forms.remove(&key).is_none() {
                                    this.set_form(
                                        &key,
                                        COLUMN,
                                        &serde_json::to_value(&column).unwrap_or_default(),
                                        cx,
                                    );
                                }
                                cx.notify();
                            }
                        })),
                );
        }
        // Send To Agent, as a quiet chip under the header.
        let agent = (!cards.is_empty() && board.access.participant()).then(|| {
            div().flex().flex_row().px(px(12.)).pb(px(6.)).child(
                div()
                    .id(("column-agent", column_id as usize))
                    .flex_none()
                    .px(px(8.))
                    .py(px(2.))
                    .rounded(px(6.))
                    .border_1()
                    .border_dashed()
                    .border_color(theme::raised_max())
                    .text_size(theme::SMALL_SIZE)
                    .text_color(theme::muted())
                    .cursor_pointer()
                    .hover(|d| {
                        d.text_color(theme::primary())
                            .border_color(theme::primary())
                    })
                    .child("✦ Send to agent")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.send_column_to_agent(column_id, window, cx)
                    })),
            )
        });
        let list = style::panel(true)
            .id(("column", column_id as usize))
            .w(px(280.))
            .flex_none()
            .max_h_full()
            // Dropped on the column itself: to its end.
            .drag_over::<DraggedCard>(|style, _, _, _| style.bg(theme::raised_high()))
            .on_drop(cx.listener(move |this, dragged: &DraggedCard, _, cx| {
                this.act(
                    "POST",
                    format!("/api/v1/cards/{}/move", dragged.id),
                    json!({"column_id": column_id}),
                    cx,
                );
            }))
            .drag_over::<DraggedColumn>(|style, _, _, _| {
                style.border_l_2().border_color(theme::primary())
            })
            .on_drop(cx.listener(move |this, dragged: &DraggedColumn, _, cx| {
                this.reorder_column(dragged.id, column_id, cx)
            }))
            .child(header)
            .children(agent);
        // The cards, scrolling when the column is taller than the window.
        let mut body = div()
            .id(("column-cards", column_id as usize))
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(8.))
            .pb(px(8.))
            .min_h_0()
            .overflow_y_scroll();
        if editing {
            let path = format!("/api/v1/columns/{column_id}");
            body = body
                .child(self.render_form(
                    &format!("column-{column_id}"),
                    "Save column",
                    "PUT",
                    path,
                    cx,
                ))
                .child(
                    link(
                        ("column-delete", column_id as usize),
                        "Delete this column (and its cards)",
                    )
                    .text_color(theme::error())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(
                            "DELETE",
                            format!("/api/v1/columns/{column_id}"),
                            json!({}),
                            cx,
                        )
                    })),
                );
        }
        for (position, card) in cards.iter().enumerate() {
            body = body.child(self.render_card_tile(card, column_id, position, cx));
        }
        if board.access.create_cards && self.adding != Some(column_id) {
            body = body.child(
                div()
                    .id(("add-card-open", column_id as usize))
                    .px(px(4.))
                    .py(px(4.))
                    .cursor_pointer()
                    .text_color(theme::muted())
                    .hover(|d| d.text_color(theme::text()))
                    .child("+ Add a card")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.adding = Some(column_id);
                        cx.notify();
                    })),
            );
        }
        if board.access.create_cards && self.adding == Some(column_id) {
            let key = format!("new-card-{column_id}");
            let input = self.input(&key, "Card title", cx);
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(field_block(&input))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(10.))
                            .child(
                                button(("add-card", column_id as usize), "Add card").on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        let title =
                                            this.take_input(&format!("new-card-{column_id}"), cx);
                                        if !title.is_empty() {
                                            this.act(
                                                "POST",
                                                format!("/api/v1/columns/{column_id}/cards"),
                                                json!({"title": title}),
                                                cx,
                                            );
                                        }
                                        this.adding = None;
                                    }),
                                ),
                            )
                            .child(
                                link(("add-card-cancel", column_id as usize), "Cancel").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.adding = None;
                                        cx.notify();
                                    }),
                                ),
                            ),
                    ),
            );
        }
        list.child(body)
    }

    fn render_card_tile(
        &mut self,
        card: &CardView,
        column_id: i64,
        position: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let card_id = card.id;
        let mut tile = style::tile()
            .id(("card", card.id as usize))
            .cursor_pointer()
            .hover(|d| d.border_color(theme::primary()))
            .on_click(cx.listener(move |this, _, _, cx| this.open_card(card_id, cx)));
        if !card.labels.is_empty() {
            let mut labels = div().flex().flex_row().flex_wrap().gap(px(4.));
            for label in &card.labels {
                labels = labels.child(label_chip(&label.name, &label.color));
            }
            tile = tile.child(labels);
        }
        tile = tile.child(div().text_color(theme::text()).child(card.title.clone()));
        let mut meta = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(10.))
            .text_size(theme::SMALL_SIZE)
            .text_color(theme::muted());
        if !card.description.trim().is_empty() {
            meta = meta.child("≡");
        }
        if card.comment_count > 0 {
            meta = meta.child(format!("💬 {}", card.comment_count));
        }
        if let Some(key) = &card.jira {
            meta = meta.child(div().text_color(theme::secondary()).child(key.clone()));
        }
        if !card.assignees.is_empty() {
            meta = meta.child(div().flex_1()).child(
                div().flex().flex_row().gap(px(2.)).children(
                    card.assignees
                        .iter()
                        .map(|a| style::avatar(&a.display_name, 22.)),
                ),
            );
        }
        // An empty meta line would only add space.
        if !card.description.trim().is_empty()
            || card.comment_count > 0
            || card.jira.is_some()
            || !card.assignees.is_empty()
        {
            tile = tile.child(meta);
        }
        if card.editable {
            tile = tile
                .on_drag(
                    DraggedCard {
                        id: card.id,
                        title: card.title.clone(),
                    },
                    |dragged, _, _, cx| cx.new(|_| DragPreview(dragged.title.clone().into())),
                )
                // Dropped on a card: just above it.
                .drag_over::<DraggedCard>(|style, _, _, _| {
                    style.border_t_2().border_color(theme::primary())
                })
                .on_drop(cx.listener(move |this, dragged: &DraggedCard, _, cx| {
                    if dragged.id != card_id {
                        this.act(
                            "POST",
                            format!("/api/v1/cards/{}/move", dragged.id),
                            json!({"column_id": column_id, "position": position}),
                            cx,
                        );
                    }
                }));
        }
        tile
    }

    fn reorder_column(&mut self, moved: i64, before: i64, cx: &mut Context<Self>) {
        let Some(board) = &self.board else { return };
        if moved == before {
            return;
        }
        let mut ids: Vec<i64> = board
            .columns
            .iter()
            .map(|c| c.id)
            .filter(|id| *id != moved)
            .collect();
        let at = ids.iter().position(|id| *id == before).unwrap_or(ids.len());
        ids.insert(at, moved);
        self.act(
            "PUT",
            format!("/api/v1/boards/{}/columns/order", board.id),
            json!({"ids": ids}),
            cx,
        );
    }

    /// Send To Agent: a new mage tab works on the column's cards, with the column's prompt.
    fn send_column_to_agent(
        &mut self,
        column_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(board) = &self.board else { return };
        let Some(column) = board.columns.iter().find(|c| c.id == column_id) else {
            return;
        };
        let cards: Vec<&CardView> = board
            .cards
            .iter()
            .filter(|c| c.column_id == column_id)
            .collect();
        let instructions = if column.agent_prompt.trim().is_empty() {
            "Work on these cards.".to_owned()
        } else {
            column.agent_prompt.trim().to_owned()
        };
        let mut prompt = format!(
            "{instructions}\n\nThese are the cards in the \"{}\" column of the kanban board \"{}\" (board id {}). \
             Use the kanban tools to read them in full, comment on them and move them as the work progresses.\n",
            column.name, board.name, board.id
        );
        for card in cards {
            prompt.push_str(&format!("\n## #{} {}\n", card.id, card.title));
            if !card.description.trim().is_empty() {
                prompt.push_str(&format!("{}\n", card.description.trim()));
            }
        }
        let _ = self.workspace.update(cx, |workspace, cx| {
            workspace.start_from_kanban(prompt, window, cx)
        });
    }

    pub(crate) fn render_board_settings(&mut self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Page::BoardSettings(board_id) = self.page else {
            return div().into_any_element();
        };
        let mut page =
            div()
                .id("board-settings")
                .size_full()
                .overflow_y_scroll()
                .p(px(20.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(link("back-to-board", "‹ Back to the board").on_click(
                    cx.listener(move |this, _, _, cx| this.go(Page::Board(board_id), cx)),
                ))
                .child(heading("Board"))
                .child(self.render_form(
                    "board-settings",
                    "Save",
                    "PUT",
                    format!("/api/v1/boards/{board_id}/settings"),
                    cx,
                ));
        let Some(settings) = &self.board_settings else {
            return page.into_any_element();
        };
        let (labels, colors, picked) = (
            settings.labels.clone(),
            settings.label_colors.clone(),
            settings.new_label_color.clone(),
        );
        page = page.child(heading("Labels"));
        let mut list = div().flex().flex_row().flex_wrap().gap(px(8.));
        for label in labels {
            let id = label.id;
            list = list.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(4.))
                    .child(label_chip(&label.name, &label.color))
                    .child(
                        link(("label-delete", id as usize), "✕").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.act("DELETE", format!("/api/v1/labels/{id}"), json!({}), cx)
                            },
                        )),
                    ),
            );
        }
        page = page.child(list);
        let new_label = self.input("new-label", "New label", cx);
        let mut swatches = div().flex().flex_row().flex_wrap().gap(px(4.));
        for (color, name) in colors {
            let chosen = color == picked;
            let c = color.clone();
            swatches = swatches.child(
                div()
                    .id(SharedString::from(format!("swatch-{color}")))
                    .px(px(6.))
                    .py(px(2.))
                    .cursor_pointer()
                    .bg(label_color(&color))
                    .border_1()
                    .border_color(if chosen { theme::text() } else { theme::bg() })
                    .text_color(theme::bg())
                    .text_size(theme::SMALL_SIZE)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(s) = this.board_settings.as_mut() {
                            s.new_label_color = c.clone();
                        }
                        cx.notify();
                    }))
                    .child(name),
            );
        }
        page = page.child(swatches).child(
            div()
                .flex()
                .flex_row()
                .gap(px(8.))
                .max_w(px(520.))
                .child(field(&new_label))
                .child(button("add-label", "Add label").on_click(cx.listener(
                    move |this, _, _, cx| {
                        let name = this.take_input("new-label", cx);
                        let color = this
                            .board_settings
                            .as_ref()
                            .map(|s| s.new_label_color.clone())
                            .unwrap_or_default();
                        if !name.is_empty() {
                            this.act(
                                "POST",
                                format!("/api/v1/boards/{board_id}/labels"),
                                json!({"name": name, "color": color}),
                                cx,
                            );
                        }
                    },
                ))),
        );
        page = page.child(heading("Sync with GitHub or GitLab"));
        let Some(settings) = &self.board_settings else {
            return page.into_any_element();
        };
        match settings.sync.clone() {
            Some(sync) => {
                page = page
                    .child(
                        div()
                            .text_color(theme::text())
                            .child(sync["describe"].as_str().unwrap_or("").to_owned()),
                    )
                    .child(
                        div()
                            .text_size(theme::SMALL_SIZE)
                            .text_color(theme::muted())
                            .child(format!(
                                "Last synced: {}{}",
                                sync["last_sync"].as_str().unwrap_or("never"),
                                sync["last_error"]
                                    .as_str()
                                    .filter(|e| !e.is_empty())
                                    .map(|e| format!(" · last error: {e}"))
                                    .unwrap_or_default()
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.))
                            .child(button("sync-now", "Sync now").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.act(
                                        "POST",
                                        format!("/api/v1/boards/{board_id}/sync/now"),
                                        json!({}),
                                        cx,
                                    )
                                },
                            )))
                            .when(settings.can_link, |d| {
                                d.child(button("sync-unlink", "Unlink").on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.act(
                                            "DELETE",
                                            format!("/api/v1/boards/{board_id}/sync"),
                                            json!({}),
                                            cx,
                                        )
                                    },
                                )))
                            }),
                    );
            }
            None if settings.can_link => {
                page = page
                    .child(div().text_color(theme::muted()).child(
                        "Columns with the same name are paired; everything else is copied across both ways, then kept the same on both sides.",
                    ))
                    .child(self.render_form("board-sync", "Link and sync", "POST", format!("/api/v1/boards/{board_id}/sync"), cx));
            }
            None => {
                page = page.child(
                    div()
                        .text_color(theme::muted())
                        .child("A team admin can link this board."),
                )
            }
        }
        page.into_any_element()
    }
}

trait Participant {
    fn participant(&self) -> bool;
}

impl Participant for autokan::actions::org::MyAccess {
    fn participant(&self) -> bool {
        self.member || self.manage
    }
}

/// A label's colour (autokan's palette names).
pub fn label_color(name: &str) -> gpui::Hsla {
    let hex = match name {
        "red" => 0xE5484D,
        "orange" => 0xF76B15,
        "amber" | "yellow" => 0xFFC53D,
        "green" => 0x30A46C,
        "teal" => 0x12A594,
        "cyan" => 0x00A2C7,
        "blue" => 0x0090FF,
        "indigo" => 0x3E63DD,
        "violet" | "purple" => 0x8E4EC6,
        "pink" => 0xD6409F,
        "gray" | "grey" | "neutral" => 0x8B8D98,
        _ => 0x6E56CF,
    };
    gpui::rgb(hex).into()
}

pub fn label_chip(name: &str, color: &str) -> gpui::Div {
    style::pill(
        name.to_owned(),
        label_color(color),
        gpui::rgb(0xFFFFFF).into(),
    )
    .font_weight(FontWeight::BOLD)
}
