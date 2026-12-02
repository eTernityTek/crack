//! The analytics view (`/stats`): spending and tokens over time from the usage log,
//! as bars by day and breakdowns by model and by project.

use super::theme;
use super::view::MageView;
use crate::usage::Total;
use gpui::{
    Context, FontWeight, IntoElement, MouseButton, ParentElement, SharedString, Styled, Window,
    div, prelude::*, px,
};

pub struct Stats {
    pub days: i64,
    /// Every project, or just this one.
    pub everywhere: bool,
    by_day: Vec<(String, Total)>,
    by_model: Vec<Total>,
    by_project: Vec<Total>,
    scroll: gpui::ScrollHandle,
}

impl Stats {
    pub fn load(days: i64, everywhere: bool, project: &str) -> Stats {
        let since_day = chrono::Local::now().date_naive() - chrono::Duration::days(days - 1);
        let since = since_day
            .and_hms_opt(0, 0, 0)
            .and_then(|t| t.and_local_timezone(chrono::Local).earliest())
            .map_or(0, |t| t.timestamp());
        let log = crate::usage::get();
        let project = (!everywhere).then_some(project);
        let daily = log.totals(since, "day", project).unwrap_or_default();
        // Every day in the range, with nothing for days without requests.
        let by_day = (0..days)
            .map(|i| {
                let day = (since_day + chrono::Duration::days(i))
                    .format("%Y-%m-%d")
                    .to_string();
                let total = daily
                    .iter()
                    .find(|t| t.label == day)
                    .cloned()
                    .unwrap_or_default();
                (day, total)
            })
            .collect();
        Stats {
            days,
            everywhere,
            by_day,
            by_model: log.totals(since, "model", project).unwrap_or_default(),
            by_project: log.totals(since, "project", None).unwrap_or_default(),
            scroll: gpui::ScrollHandle::new(),
        }
    }

    /// Cost when prices are known, else tokens: what the bars measure.
    fn priced(&self) -> bool {
        self.by_model.iter().any(|t| t.cost > 0.0)
    }

    fn measure(&self, t: &Total) -> f64 {
        if self.priced() {
            t.cost
        } else {
            (t.input + t.output) as f64
        }
    }

    fn show(&self, value: f64) -> String {
        if self.priced() {
            format!("${value:.2}")
        } else {
            tokens(value as u64)
        }
    }
}

/// A bar's tooltip: its day and numbers.
struct Tip(SharedString);

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.))
            .py(px(4.))
            .bg(theme::raised_high())
            .border_1()
            .border_color(theme::border())
            .text_size(theme::SMALL_SIZE)
            .text_color(theme::text())
            .child(self.0.clone())
    }
}

fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        _ => format!("{:.1}M", n as f64 / 1e6),
    }
}

impl MageView {
    pub(super) fn open_stats(&mut self, days: i64, everywhere: bool, cx: &mut Context<Self>) {
        let project = crate::memory::project_key(&self.ws.cwd);
        self.stats = Some(Stats::load(days, everywhere, &project));
        cx.notify();
    }

    pub(super) fn render_stats(
        &self,
        stats: &Stats,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let size = window.viewport_size();
        let (requests, input, output, cached, cost) =
            stats.by_model.iter().fold((0, 0, 0, 0, 0.0), |a, t| {
                (
                    a.0 + t.requests,
                    a.1 + t.input,
                    a.2 + t.output,
                    a.3 + t.cached,
                    a.4 + t.cost,
                )
            });
        let card = |label: &str, value: String| {
            div()
                .flex()
                .flex_col()
                .px(px(14.))
                .py(px(10.))
                .bg(theme::raised_high())
                .child(
                    div()
                        .text_size(theme::SMALL_SIZE)
                        .text_color(theme::muted())
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .text_color(theme::text())
                        .font_weight(FontWeight::BOLD)
                        .child(value),
                )
        };
        let totals = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .gap(px(10.))
            .child(card(
                "Spent",
                if cost > 0.0 {
                    format!("${cost:.2}")
                } else {
                    "–".into()
                },
            ))
            .child(card("Requests", requests.to_string()))
            .child(card("Tokens in", tokens(input)))
            .child(card("Tokens out", tokens(output)))
            .child(card(
                "From cache",
                format!("{}%", (cached * 100).checked_div(input).unwrap_or(0)),
            ));

        // Bars by day, as tall as the biggest day.
        let peak = stats
            .by_day
            .iter()
            .map(|(_, t)| stats.measure(t))
            .fold(0.0, f64::max)
            .max(1e-9);
        let chart_height = 140.;
        let mut bars = div()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(2.))
            .h(px(chart_height + 18.));
        let label_every = (stats.days / 10).max(1) as usize;
        for (i, (day, total)) in stats.by_day.iter().enumerate() {
            let value = stats.measure(total);
            let height =
                (value / peak * chart_height as f64).max(if value > 0.0 { 2.0 } else { 0.0 });
            let tip: SharedString =
                format!("{day}: {}, {} requests", stats.show(value), total.requests).into();
            bars = bars.child(
                div()
                    .id(("stat-day", i))
                    .flex_1()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .items_center()
                    .h_full()
                    .tooltip(move |_, cx| cx.new(|_| Tip(tip.clone())).into())
                    .child(div().w_full().h(px(height as f32)).bg(theme::primary()))
                    .child(
                        div()
                            .h(px(16.))
                            .text_size(px(10.))
                            .text_color(theme::muted())
                            .child(if i % label_every == 0 {
                                day[5..].to_owned()
                            } else {
                                String::new()
                            }),
                    ),
            );
        }

        // A breakdown: a row per item with a bar for its share.
        let breakdown =
            |title: &str, rows: &[Total], show_label: &dyn Fn(&str) -> String| {
                let peak = rows
                    .iter()
                    .map(|t| stats.measure(t))
                    .fold(0.0, f64::max)
                    .max(1e-9);
                let mut list = div().flex().flex_col().gap(px(4.)).child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme::text())
                        .pt(px(14.))
                        .child(title.to_owned()),
                );
                for t in rows.iter().take(12) {
                    let share = (stats.measure(t) / peak) as f32;
                    list =
                        list.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .w(px(300.))
                                        .truncate()
                                        .text_color(theme::text_soft())
                                        .child(show_label(&t.label)),
                                )
                                .child(div().w(px(200.)).h(px(10.)).bg(theme::raised_high()).child(
                                    div().h_full().w(px(200. * share)).bg(theme::secondary()),
                                ))
                                .child(div().text_color(theme::muted()).child(format!(
                                    "{}  ·  {} requests",
                                    stats.show(stats.measure(t)),
                                    t.requests
                                ))),
                        );
                }
                if rows.is_empty() {
                    list = list.child(div().text_color(theme::muted()).child("Nothing yet."));
                }
                list
            };
        let home = dirs::home_dir()
            .map(|h| h.display().to_string())
            .unwrap_or_default();
        let short = move |p: &str| match p.strip_prefix(&home) {
            Some(rest) => format!("~{rest}"),
            None => p.to_owned(),
        };

        let choice = |id: &'static str, label: String, on: bool, days: i64, everywhere: bool| {
            div()
                .id(id)
                .px(px(8.))
                .cursor_pointer()
                .text_color(if on { theme::primary() } else { theme::muted() })
                .on_click(cx.listener(move |this, _, _, cx| this.open_stats(days, everywhere, cx)))
                .child(label)
        };
        let (days, everywhere) = (stats.days, stats.everywhere);
        let header = div()
            .flex()
            .flex_row()
            .justify_between()
            .px(px(16.))
            .py(px(10.))
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_color(theme::text())
                    .child("Usage"),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .child(choice("stats-7", "7 days".into(), days == 7, 7, everywhere))
                    .child(choice(
                        "stats-30",
                        "30 days".into(),
                        days == 30,
                        30,
                        everywhere,
                    ))
                    .child(choice(
                        "stats-90",
                        "90 days".into(),
                        days == 90,
                        90,
                        everywhere,
                    ))
                    .child(div().px(px(8.)).text_color(theme::border()).child("|"))
                    .child(choice(
                        "stats-here",
                        "this project".into(),
                        !everywhere,
                        days,
                        false,
                    ))
                    .child(choice(
                        "stats-all",
                        "everywhere".into(),
                        everywhere,
                        days,
                        true,
                    ))
                    .child(div().pl(px(16.)).text_color(theme::muted()).child("esc")),
            );
        let mut body = div()
            .id("stats-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&stats.scroll)
            .px(px(16.))
            .pb(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(totals)
            .child(
                div()
                    .pt(px(6.))
                    .text_color(theme::muted())
                    .child(if stats.priced() {
                        "Spent per day"
                    } else {
                        "Tokens per day (no prices known for these models)"
                    }),
            )
            .child(bars)
            .child(breakdown("By model", &stats.by_model, &|l| l.to_owned()));
        if stats.everywhere {
            body = body.child(breakdown("By project", &stats.by_project, &short));
        }
        div()
            .id("stats-backdrop")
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
                    this.stats = None;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("stats-frame")
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(size.width * 0.85)
                    .h(size.height * 0.8)
                    .bg(theme::raised())
                    .border_1()
                    .border_color(theme::border())
                    .flex()
                    .flex_col()
                    .child(header)
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn token_counts_read_short() {
        assert_eq!(super::tokens(950), "950");
        assert_eq!(super::tokens(184_900), "184.9k");
        assert_eq!(super::tokens(2_500_000), "2.5M");
    }
}
