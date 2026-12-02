//! A card, open over its board: title, description (Markdown), labels, assignees, its
//! column, comments and its Jira issue.

use super::board::label_chip;
use super::{KanbanView, button, heading, link};
use crate::ui::input::TextInput;
use crate::ui::theme;
use autokan::actions::cards::{CardDetail, JiraPanel};
use gpui::{
    Context, Entity, FontWeight, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    Window, div, prelude::*, px,
};
use serde_json::json;

/// A copy of what the modal draws (cheap: entities and small values).
struct ModalParts {
    title: Entity<TextInput>,
    description: Entity<TextInput>,
    editing_description: bool,
    comment: Entity<TextInput>,
    editing_comment: Option<(i64, Entity<TextInput>)>,
    jira: Option<JiraPanel>,
}

pub struct CardModal {
    pub detail: CardDetail,
    title: Entity<TextInput>,
    description: Entity<TextInput>,
    editing_description: bool,
    comment: Entity<TextInput>,
    /// The comment being edited, and its text.
    editing_comment: Option<(i64, Entity<TextInput>)>,
    jira: Option<JiraPanel>,
}

impl KanbanView {
    pub(crate) fn open_card(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.client.is_none() {
            self.pending_card = Some(id);
            return;
        }
        self.load(
            format!("/api/v1/cards/{id}"),
            cx,
            |view, detail: CardDetail, cx| {
                let keep = view
                    .card
                    .as_ref()
                    .filter(|c| c.detail.id == detail.id)
                    .map(|c| c.editing_description)
                    .unwrap_or(false);
                let title = cx.new(|cx| {
                    let mut i = TextInput::new(false, "Title", cx);
                    i.set_text(detail.title.clone(), cx);
                    i
                });
                let description = cx.new(|cx| {
                    let mut i = TextInput::new(true, "Describe this card (Markdown)", cx);
                    i.set_text(detail.description.clone(), cx);
                    i
                });
                let comment = cx.new(|cx| TextInput::new(true, "Write a comment…", cx));
                view.card = Some(CardModal {
                    detail,
                    title,
                    description,
                    editing_description: keep,
                    comment,
                    editing_comment: None,
                    jira: None,
                });
            },
        );
        self.load(
            format!("/api/v1/cards/{id}/jira"),
            cx,
            |view, jira: JiraPanel, _| {
                if let Some(card) = view.card.as_mut() {
                    card.jira = Some(jira);
                }
            },
        );
    }

    fn close_card(&mut self, cx: &mut Context<Self>) {
        self.card = None;
        self.refresh(cx);
    }

    pub(crate) fn render_card(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let size = window.viewport_size();
        let Some(modal) = self.card.as_ref() else {
            return div().into_any_element();
        };
        // What this draws from the modal, so `self` is free for the parts that need it.
        let card = ModalParts {
            title: modal.title.clone(),
            description: modal.description.clone(),
            editing_description: modal.editing_description,
            comment: modal.comment.clone(),
            editing_comment: modal.editing_comment.clone(),
            jira: modal.jira.clone(),
        };
        let d = modal.detail.clone();
        let id = d.id;
        // The content, in a column of its own that never shrinks; the scrolling box
        // around it is added at the end. (Shrinking rows of wrapped text to fit the
        // dialog sent the layout into a loop.)
        let mut body = div()
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(6.))
            .px(px(20.))
            .pb(px(20.));

        // Title.
        if d.can_edit {
            let title = card.title.clone();
            body = body.child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(super::field(&title).text_size(px(17.)))
                    .child(
                        button("card-save-title", "Save title").on_click(cx.listener(
                            move |this, _, _, cx| {
                                let text = title.read(cx).text().trim().to_owned();
                                if !text.is_empty() {
                                    this.act(
                                        "PUT",
                                        format!("/api/v1/cards/{id}"),
                                        json!({"title": text}),
                                        cx,
                                    );
                                }
                            },
                        )),
                    ),
            );
        } else {
            body = body.child(
                div()
                    .text_size(px(17.))
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child(d.title.clone()),
            );
        }
        body = body.child(
            div()
                .text_size(theme::SMALL_SIZE)
                .text_color(theme::muted())
                .child(format!(
                    "#{} · in {} · by {} · {}",
                    d.id,
                    d.column_name,
                    d.author.clone().unwrap_or_else(|| "a former user".into()),
                    d.created_at
                )),
        );

        // Its column.
        if d.can_edit
            && let Some(board) = &self.board
        {
            let mut columns = div().flex().flex_row().flex_wrap().gap(px(6.));
            for column in &board.columns {
                let (here, column_id) = (column.id == d.column_id, column.id);
                columns = columns.child(
                    div()
                        .id(("card-column", column.id as usize))
                        .px(px(10.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .bg(if here {
                            theme::selected_bg()
                        } else {
                            theme::raised_high()
                        })
                        .text_color(if here { theme::text() } else { theme::muted() })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(
                                "POST",
                                format!("/api/v1/cards/{id}/move"),
                                json!({"column_id": column_id}),
                                cx,
                            )
                        }))
                        .child(column.name.clone()),
                );
            }
            body = body.child(heading("Column")).child(columns);
        }

        // Labels and assignees.
        body = body.child(heading("Labels"));
        let mut labels = div().flex().flex_row().flex_wrap().gap(px(6.));
        if d.can_edit {
            for label in &d.all_labels {
                let on = d.labels.iter().any(|l| l.id == label.id);
                let label_id = label.id;
                labels = labels.child(
                    div()
                        .id(("card-label", label.id as usize))
                        .cursor_pointer()
                        .opacity(if on { 1.0 } else { 0.35 })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act(
                                if on { "DELETE" } else { "PUT" },
                                format!("/api/v1/cards/{id}/labels/{label_id}"),
                                json!({}),
                                cx,
                            )
                        }))
                        .child(label_chip(&label.name, &label.color)),
                );
            }
            if d.all_labels.is_empty() {
                labels = labels.child(
                    div()
                        .text_color(theme::muted())
                        .child("This board has no labels yet (board settings)."),
                );
            }
        } else {
            for label in &d.labels {
                labels = labels.child(label_chip(&label.name, &label.color));
            }
        }
        body = body.child(labels).child(heading("Assigned to"));
        let mut people = div().flex().flex_row().flex_wrap().gap(px(6.));
        let list = if d.can_edit { &d.members } else { &d.assignees };
        for person in list {
            let on = d.assignees.iter().any(|a| a.id == person.id);
            let uid = person.id;
            let mut chip = div()
                .id(("card-person", person.id as usize))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .pl(px(3.))
                .pr(px(10.))
                .py(px(3.))
                .rounded_full()
                .border_1()
                .border_color(if on {
                    theme::primary()
                } else {
                    theme::raised_max()
                })
                .bg(if on {
                    theme::selected_bg()
                } else {
                    theme::raised_high()
                })
                .text_color(if on { theme::text() } else { theme::muted() })
                .opacity(if on { 1.0 } else { 0.75 })
                .child(super::style::avatar(&person.display_name, 20.))
                .child(person.display_name.clone());
            if d.can_edit {
                chip = chip
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.act(
                            if on { "DELETE" } else { "PUT" },
                            format!("/api/v1/cards/{id}/assignees/{uid}"),
                            json!({}),
                            cx,
                        )
                    }));
            }
            people = people.child(chip);
        }
        if list.is_empty() {
            people = people.child(div().text_color(theme::muted()).child(if d.can_edit {
                "Nobody has joined this project yet."
            } else {
                "Nobody."
            }));
        }
        body = body.child(people);

        // The Jira issue.
        if let Some(jira) = card.jira.clone().filter(|j| j.enabled) {
            body = body
                .child(heading("Jira"))
                .child(self.render_jira(id, &jira, cx));
        }

        // Description.
        body = body.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.))
                .child(heading("Description"))
                .when(d.can_edit && !card.editing_description, |row| {
                    row.child(link("card-edit-description", "edit").on_click(cx.listener(
                        |this, _, _, cx| {
                            if let Some(c) = this.card.as_mut() {
                                c.editing_description = true;
                            }
                            cx.notify();
                        },
                    )))
                }),
        );
        if card.editing_description {
            let description = card.description.clone();
            let attach_to = description.clone();
            body = body.child(super::field_block(&description)).child(
                div()
                    .flex()
                    .flex_row()
                    .gap(px(8.))
                    .child(
                        button("card-save-description", "Save description").on_click(cx.listener(
                            move |this, _, _, cx| {
                                let text = description.read(cx).text().to_owned();
                                if let Some(c) = this.card.as_mut() {
                                    c.editing_description = false;
                                }
                                this.act(
                                    "PUT",
                                    format!("/api/v1/cards/{id}"),
                                    json!({"description": text}),
                                    cx,
                                );
                            },
                        )),
                    )
                    .child({
                        let (board, input) = (d.board_id, attach_to);
                        link("card-attach-description", "Attach files…").on_click(cx.listener(
                            move |this, _, _, cx| this.attach_files(board, input.clone(), cx),
                        ))
                    })
                    .child(
                        link("card-cancel-description", "Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                if let Some(c) = this.card.as_mut() {
                                    c.editing_description = false;
                                }
                                cx.notify();
                            },
                        )),
                    ),
            );
        } else if d.description.trim().is_empty() {
            body = body.child(div().text_color(theme::muted()).child("No description."));
        } else {
            body = body.child(crate::ui::markdown::render(
                &crate::ui::markdown::parse(&super::files::without_media(&d.description)),
                theme::text(),
                &Default::default(),
                0,
            ));
            if let Some(files) = self.render_attachments("description", &d.description, cx) {
                body = body.child(files);
            }
        }

        // Comments.
        body = body.child(heading("Comments"));
        for comment in &d.comments {
            let cid = comment.id;
            let mut block = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(theme::raised_high())
                .border_1()
                .border_color(theme::raised_max())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .gap(px(8.))
                        .text_size(theme::SMALL_SIZE)
                        .child(
                            div()
                                .font_weight(FontWeight::BOLD)
                                .text_color(theme::text())
                                .child(
                                    comment
                                        .author
                                        .clone()
                                        .unwrap_or_else(|| "Former user".into()),
                                ),
                        )
                        .child(div().text_color(theme::muted()).child(format!(
                            "{}{}",
                            comment.created_at,
                            if comment.edited_at.is_some() {
                                " · edited"
                            } else {
                                ""
                            }
                        )))
                        .child(div().flex_1())
                        .when(comment.mine && d.can_comment, |row| {
                            let body = comment.body.clone();
                            row.child(link(("comment-edit", cid as usize), "edit").on_click(
                                cx.listener(move |this, _, _, cx| {
                                    let input = cx.new(|cx| {
                                        let mut i = TextInput::new(true, "Comment", cx);
                                        i.set_text(body.clone(), cx);
                                        i
                                    });
                                    if let Some(c) = this.card.as_mut() {
                                        c.editing_comment = Some((cid, input));
                                    }
                                    cx.notify();
                                }),
                            ))
                        })
                        .when(comment.can_delete, |row| {
                            row.child(
                                link(("comment-delete", cid as usize), "delete")
                                    .text_color(theme::error())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.act(
                                            "DELETE",
                                            format!("/api/v1/comments/{cid}"),
                                            json!({}),
                                            cx,
                                        )
                                    })),
                            )
                        }),
                );
            match card.editing_comment.as_ref().filter(|(e, _)| *e == cid) {
                Some((_, input)) => {
                    let input = input.clone();
                    block = block.child(super::field_block(&input)).child(
                        button(("comment-save", cid as usize), "Save").on_click(cx.listener(
                            move |this, _, _, cx| {
                                let text = input.read(cx).text().to_owned();
                                if let Some(c) = this.card.as_mut() {
                                    c.editing_comment = None;
                                }
                                this.act(
                                    "PUT",
                                    format!("/api/v1/comments/{cid}"),
                                    json!({"body": text}),
                                    cx,
                                );
                            },
                        )),
                    );
                }
                None => {
                    block = block.child(crate::ui::markdown::render(
                        &crate::ui::markdown::parse(&super::files::without_media(&comment.body)),
                        theme::text(),
                        &Default::default(),
                        0,
                    ));
                    if let Some(files) =
                        self.render_attachments(&format!("comment-{cid}"), &comment.body, cx)
                    {
                        block = block.child(files);
                    }
                }
            }
            body = body.child(block);
        }
        if d.comments.is_empty() {
            body = body.child(div().text_color(theme::muted()).child("No comments yet."));
        }
        if d.can_comment {
            let comment = card.comment.clone();
            let (board, attach_to) = (d.board_id, comment.clone());
            body = body.child(super::field_block(&comment)).child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        link("comment-attach", "Attach files…").on_click(cx.listener(
                            move |this, _, _, cx| this.attach_files(board, attach_to.clone(), cx),
                        )),
                    )
                    .child(button("comment-add", "Comment").on_click(cx.listener(
                        move |this, _, _, cx| {
                            let text = comment.read(cx).text().trim().to_owned();
                            if !text.is_empty() {
                                comment.update(cx, |i, cx| i.set_text("", cx));
                                this.act(
                                    "POST",
                                    format!("/api/v1/cards/{id}/comments"),
                                    json!({"body": text}),
                                    cx,
                                );
                            }
                        },
                    ))),
            );
        }
        if d.can_edit {
            body = body.child(
                div().pt(px(16.)).child(
                    link("card-delete", "Delete this card")
                        .text_color(theme::error())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.act_then(
                                "DELETE",
                                format!("/api/v1/cards/{id}"),
                                json!({}),
                                cx,
                                |view, _, cx| view.close_card(cx),
                            );
                        })),
                ),
            );
        }

        div()
            .id("card-backdrop")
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
                cx.listener(|this, _, _, cx| this.close_card(cx)),
            )
            .child(
                div()
                    .id("card-frame")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(size.width.min(px(860.)) * 0.95)
                    .h(size.height * 0.85)
                    .bg(theme::raised())
                    .rounded(px(12.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(theme::raised_max())
                    .shadow(super::style::shadow())
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_end()
                            .px(px(16.))
                            .py(px(8.))
                            .child(
                                link("card-close", "close ✕")
                                    .on_click(cx.listener(|this, _, _, cx| this.close_card(cx))),
                            ),
                    )
                    .child(
                        div()
                            .id("card-body")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(body),
                    ),
            )
            .into_any_element()
    }

    fn render_jira(&mut self, id: i64, jira: &JiraPanel, cx: &mut Context<Self>) -> gpui::Div {
        let mut panel = div().flex().flex_col().gap(px(6.));
        match &jira.issue_key {
            Some(key) => {
                let url = jira.browse_url.clone().unwrap_or_default();
                let mut row = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        link("jira-open", format!("{key} ↗"))
                            .on_click(move |_, _, cx| cx.open_url(&url)),
                    );
                match &jira.status {
                    Some(Ok(status)) => {
                        row = row.child(
                            div()
                                .px(px(6.))
                                .bg(theme::selected_bg())
                                .text_color(theme::text())
                                .child(status.clone()),
                        )
                    }
                    Some(Err(e)) => {
                        row = row.child(div().text_color(theme::error()).child(e.clone()))
                    }
                    None => {}
                }
                if jira.can_edit {
                    row = row
                        .child(div().flex_1())
                        .child(link("jira-resync", "Resend").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.act(
                                    "POST",
                                    format!("/api/v1/cards/{id}/jira/resync"),
                                    json!({}),
                                    cx,
                                )
                            },
                        )))
                        .child(link("jira-unlink", "Unlink").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.act(
                                    "DELETE",
                                    format!("/api/v1/cards/{id}/jira"),
                                    json!({}),
                                    cx,
                                )
                            },
                        )));
                }
                panel = panel.child(row);
                if !jira.moves.is_empty() {
                    let mut moves = div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(div().text_color(theme::muted()).child("Move to:"));
                    for (n, m) in jira.moves.iter().enumerate() {
                        let transition = m.id.clone();
                        moves = moves.child(
                            button(
                                SharedString::from(format!("jira-move-{n}")),
                                if m.to.is_empty() {
                                    m.name.clone()
                                } else {
                                    m.to.clone()
                                },
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.act(
                                        "POST",
                                        format!("/api/v1/cards/{id}/jira/transition"),
                                        json!({"transition": transition}),
                                        cx,
                                    )
                                },
                            )),
                        );
                    }
                    panel = panel.child(moves);
                }
                if !jira.last_error.is_empty() {
                    panel = panel.child(div().text_color(theme::warning()).child(format!(
                        "The last update to Jira failed: {}",
                        jira.last_error
                    )));
                }
            }
            None if jira.can_edit => {
                panel = panel.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            button("jira-create", "Create Jira issue").on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.act(
                                        "POST",
                                        format!("/api/v1/cards/{id}/jira"),
                                        json!({}),
                                        cx,
                                    )
                                },
                            )),
                        )
                        .child(
                            div()
                                .text_size(theme::SMALL_SIZE)
                                .text_color(theme::muted())
                                .child(format!("In {} as a {}", jira.project_key, jira.issue_type)),
                        ),
                );
            }
            None => {
                panel = panel.child(
                    div()
                        .text_color(theme::muted())
                        .child("No Jira issue has been made from this card."),
                )
            }
        }
        panel
    }
}
