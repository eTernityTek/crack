//! Scheduled jobs: a prompt run on a schedule, or once later, while mage is open.
//!
//! Jobs live in mage's database. The window checks every half minute for jobs that
//! are due and runs each as a headless turn (`mage run`) in a session of its own in
//! the job's project, then shows a desktop notification. A job that came due while
//! mage was closed runs once when it next opens (saying it's late), unless it's
//! marked to skip missed runs. Nothing runs while mage is closed.
//!
//! Schedules: cron syntax (`0 9 * * 1-5`), or `every 30m`, `daily at 09:00`,
//! `weekdays at 9:00`, `mondays at 14:30`, `in 2h`, `at 2026-12-01 09:00`.

use chrono::{
    DateTime, Datelike, Duration as Days, Local, NaiveDate, NaiveTime, TimeZone, Weekday,
};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::time::Duration;

/// "30s", "10m", "2h" or "1h30m" as a duration (at least a minute).
pub fn parse_interval(text: &str) -> Option<Duration> {
    let mut total = 0u64;
    let mut number = String::new();
    for c in text.trim().chars() {
        if c.is_ascii_digit() {
            number.push(c);
            continue;
        }
        let n: u64 = number.parse().ok()?;
        number.clear();
        total += n * match c {
            's' => 1,
            'm' => 60,
            'h' => 3600,
            'd' => 86_400,
            _ => return None,
        };
    }
    if !number.is_empty() {
        // A bare number is minutes.
        total += number.parse::<u64>().ok()? * 60;
    }
    (total >= 60).then(|| Duration::from_secs(total))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    pub id: String,
    /// The schedule as written.
    pub when: String,
    pub prompt: String,
    pub project: PathBuf,
    /// `provider/model`, when not the project's default.
    #[serde(default)]
    pub model: Option<String>,
    /// The next time it runs (Unix seconds); `None` once a one-off has run.
    pub next: Option<i64>,
    #[serde(default)]
    pub last: Option<i64>,
    /// A run missed while mage was closed is skipped rather than run late.
    #[serde(default)]
    pub skip_missed: bool,
}

/// When a schedule next comes due after `after`, or `None` when it never does again.
pub fn next_after(when: &str, after: DateTime<Local>) -> anyhow::Result<Option<DateTime<Local>>> {
    let text = when.trim().to_ascii_lowercase();
    let at_time = |s: &str| -> anyhow::Result<NaiveTime> {
        let s = s.trim();
        NaiveTime::parse_from_str(s, "%H:%M")
            .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M:%S"))
            .or_else(|_| NaiveTime::parse_from_str(&format!("{s}:00"), "%H:%M"))
            .map_err(|_| anyhow::anyhow!("a time like 09:00, not {s:?}"))
    };
    let local = |date: NaiveDate, time: NaiveTime| -> Option<DateTime<Local>> {
        Local.from_local_datetime(&date.and_time(time)).earliest()
    };
    // The next matching day (from today) at `time`, among the days `keep` accepts.
    let next_day = |time: NaiveTime, keep: &dyn Fn(Weekday) -> bool| -> Option<DateTime<Local>> {
        (0..8).find_map(|offset| {
            let date = after.date_naive() + Days::days(offset);
            if !keep(date.weekday()) {
                return None;
            }
            local(date, time).filter(|t| *t > after)
        })
    };
    if let Some(interval) = text.strip_prefix("every ") {
        let every = parse_interval(interval)
            .ok_or_else(|| anyhow::anyhow!("an interval like 30m, 2h or 1d"))?;
        return Ok(Some(after + Days::from_std(every)?));
    }
    if let Some(rest) = text.strip_prefix("in ") {
        let wait = parse_interval(rest)
            .ok_or_else(|| anyhow::anyhow!("an interval like 30m, 2h or 1d"))?;
        return Ok(Some(after + Days::from_std(wait)?));
    }
    if let Some(rest) = text.strip_prefix("at ") {
        let rest = rest.trim();
        let parsed = chrono::NaiveDateTime::parse_from_str(rest, "%Y-%m-%d %H:%M")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(rest, "%Y-%m-%dT%H:%M"))
            .map(|dt| Local.from_local_datetime(&dt).earliest())
            .ok()
            .flatten();
        return match parsed {
            Some(time) => Ok((time > after).then_some(time)),
            // Just a time of day: the next one.
            None => Ok(next_day(at_time(rest)?, &|_| true)),
        };
    }
    for (prefix, keep) in [
        ("daily at ", (|_| true) as fn(Weekday) -> bool),
        ("every day at ", |_| true),
        ("weekdays at ", |d: Weekday| {
            !matches!(d, Weekday::Sat | Weekday::Sun)
        }),
        ("weekends at ", |d: Weekday| {
            matches!(d, Weekday::Sat | Weekday::Sun)
        }),
    ] {
        if let Some(time) = text.strip_prefix(prefix) {
            return Ok(next_day(at_time(time)?, &keep));
        }
    }
    // "mondays at 14:30"
    for (name, day) in [
        ("mondays", Weekday::Mon),
        ("tuesdays", Weekday::Tue),
        ("wednesdays", Weekday::Wed),
        ("thursdays", Weekday::Thu),
        ("fridays", Weekday::Fri),
        ("saturdays", Weekday::Sat),
        ("sundays", Weekday::Sun),
    ] {
        if let Some(time) = text.strip_prefix(&format!("{name} at ")) {
            return Ok(next_day(at_time(time)?, &|d| d == day));
        }
    }
    // Cron syntax.
    let cron = croner::Cron::new(when.trim())
        .with_dom_and_dow()
        .parse()
        .map_err(|e| {
            anyhow::anyhow!(
                "can't read the schedule {when:?} ({e}); use cron syntax, or `every 30m`, \
                 `daily at 09:00`, `weekdays at 9:00`, `mondays at 14:30`, `in 2h`, \
                 `at 2026-12-01 09:00`"
            )
        })?;
    Ok(cron.find_next_occurrence(&after, false).ok())
}

/// Whether the schedule runs once (`in …`, `at <date>`).
fn one_off(when: &str) -> bool {
    let text = when.trim().to_ascii_lowercase();
    text.starts_with("in ")
        || (text.starts_with("at ") && text.chars().filter(|c| *c == '-').count() >= 2)
}

const KEY: &str = "schedule";

pub fn load() -> Vec<Job> {
    crate::store::get()
        .kv(KEY)
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(jobs: &[Job]) {
    if let Ok(text) = serde_json::to_string(jobs) {
        crate::store::get().set_kv(KEY, text);
        crate::store::get().flush();
    }
}

/// Adds a job; returns it.
pub fn add(
    when: &str,
    prompt: &str,
    project: PathBuf,
    model: Option<String>,
    skip_missed: bool,
) -> anyhow::Result<Job> {
    let next = next_after(when, Local::now())?
        .ok_or_else(|| anyhow::anyhow!("{when:?} is in the past"))?;
    let mut jobs = load();
    let id = format!(
        "j{}",
        jobs.iter()
            .filter_map(|j| j.id.strip_prefix('j')?.parse::<u32>().ok())
            .max()
            .unwrap_or(0)
            + 1
    );
    let job = Job {
        id,
        when: when.trim().to_owned(),
        prompt: prompt.trim().to_owned(),
        project,
        model,
        next: Some(next.timestamp()),
        last: None,
        skip_missed,
    };
    jobs.push(job.clone());
    save(&jobs);
    Ok(job)
}

pub fn remove(id: &str) -> bool {
    let mut jobs = load();
    let before = jobs.len();
    jobs.retain(|j| j.id != id);
    save(&jobs);
    jobs.len() != before
}

/// Takes the jobs due at `now` (claiming them, so another window doesn't also run
/// them) and moves each one's next time on. A run missed while mage was closed is
/// returned as late, or skipped for `skip_missed` jobs.
pub fn take_due(now: DateTime<Local>) -> Vec<(Job, bool)> {
    let mut jobs = load();
    let (due, changed) = due_now(&mut jobs, now, claim);
    if changed {
        save(&jobs);
    }
    due
}

/// The jobs in `jobs` due at `now` (each `claim`ed first), with each one's next time
/// moved on and finished one-offs dropped. Also whether anything changed.
fn due_now(
    jobs: &mut Vec<Job>,
    now: DateTime<Local>,
    mut claim: impl FnMut(&str, i64) -> bool,
) -> (Vec<(Job, bool)>, bool) {
    let mut due = Vec::new();
    let mut changed = false;
    for job in jobs.iter_mut() {
        let Some(next) = job.next else { continue };
        if next > now.timestamp() {
            continue;
        }
        // Late: due more than two minutes ago (mage was closed, or the machine asleep).
        let late = now.timestamp() - next > 120;
        changed = true;
        job.next = if one_off(&job.when) {
            None
        } else {
            next_after(&job.when, now)
                .ok()
                .flatten()
                .map(|t| t.timestamp())
        };
        if late && job.skip_missed {
            continue;
        }
        if claim(&job.id, next) {
            job.last = Some(now.timestamp());
            due.push((job.clone(), late));
        }
    }
    if changed {
        // One-offs that have run are done with.
        jobs.retain(|j| j.next.is_some());
    }
    (due, changed)
}

/// Only one mage process runs a given occurrence of a job.
fn claim(id: &str, occurrence: i64) -> bool {
    let dir = crate::config::data_dir().join("schedule-runs");
    let _ = std::fs::create_dir_all(&dir);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(format!("{id}-{occurrence}")))
        .is_ok()
}

/// The command that runs a job: a headless turn in its project, titled for the job.
pub fn command(job: &Job, late: bool) -> std::process::Command {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("mage"));
    let mut command = std::process::Command::new(exe);
    command.arg("-C").arg(&job.project).arg("run");
    if let Some(model) = &job.model {
        command.args(["-m", model]);
    }
    command.args([
        "--title",
        &format!(
            "\u{23f1} {} ({})",
            job.prompt.chars().take(40).collect::<String>(),
            job.when
        ),
    ]);
    let prompt = if late {
        format!(
            "{}\n\n(This scheduled job is running late: it came due while mage was closed.)",
            job.prompt
        )
    } else {
        job.prompt.clone()
    };
    command.arg(prompt);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    command
}

pub fn describe(job: &Job) -> String {
    let next = job
        .next
        .and_then(|t| DateTime::from_timestamp(t, 0))
        .map(|t| {
            t.with_timezone(&Local)
                .format("%a %b %-d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "done".into());
    format!(
        "{}  {}  next: {next}  in {}\n    {}",
        job.id,
        job.when,
        job.project.display(),
        job.prompt
    )
}

pub fn spec() -> crate::providers::ToolSpec {
    crate::providers::ToolSpec {
        name: "schedule".into(),
        description: "Schedule a prompt to run later in this project, while mage is open: once (`in 2h`, \
            `at 2026-12-01 09:00`) or repeatedly (`every 30m`, `daily at 09:00`, `weekdays at 9:00`, \
            `mondays at 14:30`, or cron syntax). It runs as its own session and the user gets a \
            notification. The user approves each job. Use it when they ask for something to happen \
            later or regularly."
            .into(),
        schema: serde_json::json!({"type": "object", "properties": {
            "when": {"type": "string"},
            "prompt": {"type": "string", "description": "What to do then, complete on its own (it starts a fresh session)."},
            "skip_missed": {"type": "boolean", "description": "Skip a run missed while mage was closed instead of running it late."}
        }, "required": ["when", "prompt"]}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, m, d, h, min, 0).unwrap()
    }

    fn job(id: &str, when: &str, next: DateTime<Local>, skip_missed: bool) -> Job {
        Job {
            id: id.into(),
            when: when.into(),
            prompt: "p".into(),
            project: PathBuf::from("/p"),
            model: None,
            next: Some(next.timestamp()),
            last: None,
            skip_missed,
        }
    }

    #[test]
    fn due_jobs_run_once_and_move_on() {
        let now = at(2026, 12, 2, 10, 30);
        let mut jobs = vec![
            job("j1", "every 30m", at(2026, 12, 2, 10, 30), false),
            job("j2", "daily at 09:00", at(2026, 12, 1, 9, 0), false),
            job("j3", "daily at 09:00", at(2026, 12, 1, 9, 0), true),
            job("j4", "in 10m", at(2026, 12, 2, 10, 29), false),
            job("j5", "daily at 11:00", at(2026, 12, 2, 11, 0), false),
        ];
        let mut claimed = Vec::new();
        let (due, changed) = due_now(&mut jobs, now, |id, _| {
            claimed.push(id.to_owned());
            true
        });
        assert!(changed);
        let ids: Vec<(&str, bool)> = due.iter().map(|(j, late)| (j.id.as_str(), *late)).collect();
        // On time, late (mage was closed), and the one-off; the skip_missed one isn't run.
        assert_eq!(ids, [("j1", false), ("j2", true), ("j4", false)]);
        assert_eq!(claimed, ["j1", "j2", "j4"]);
        let next = |id: &str| jobs.iter().find(|j| j.id == id).and_then(|j| j.next);
        assert_eq!(next("j1"), Some(at(2026, 12, 2, 11, 0).timestamp()));
        assert_eq!(next("j2"), Some(at(2026, 12, 3, 9, 0).timestamp()));
        assert_eq!(next("j3"), Some(at(2026, 12, 3, 9, 0).timestamp()));
        assert!(
            jobs.iter().all(|j| j.id != "j4"),
            "a finished one-off is dropped"
        );
        // Another window that loses the claim runs nothing.
        let mut again = vec![job("j6", "every 30m", now, false)];
        assert!(due_now(&mut again, now, |_, _| false).0.is_empty());
    }

    #[test]
    fn schedules_read_as_people_write_them() {
        // A Wednesday, 10:30.
        let now = at(2026, 12, 2, 10, 30);
        assert_eq!(
            next_after("every 30m", now).unwrap(),
            Some(at(2026, 12, 2, 11, 0))
        );
        assert_eq!(
            next_after("daily at 09:00", now).unwrap(),
            Some(at(2026, 12, 3, 9, 0))
        );
        assert_eq!(
            next_after("daily at 11:15", now).unwrap(),
            Some(at(2026, 12, 2, 11, 15))
        );
        // Weekdays: Friday's run, then Monday's.
        let friday = at(2026, 12, 4, 10, 0);
        assert_eq!(
            next_after("weekdays at 9", friday).unwrap(),
            Some(at(2026, 12, 7, 9, 0))
        );
        assert_eq!(
            next_after("mondays at 14:30", now).unwrap(),
            Some(at(2026, 12, 7, 14, 30))
        );
        assert_eq!(
            next_after("in 2h", now).unwrap(),
            Some(at(2026, 12, 2, 12, 30))
        );
        assert_eq!(
            next_after("at 2026-12-25 08:00", now).unwrap(),
            Some(at(2026, 12, 25, 8, 0))
        );
        assert_eq!(
            next_after("at 2026-01-01 08:00", now).unwrap(),
            None,
            "in the past"
        );
        // Cron: 9:00 on weekdays.
        assert_eq!(
            next_after("0 9 * * 1-5", friday).unwrap(),
            Some(at(2026, 12, 7, 9, 0))
        );
        assert!(next_after("whenever", now).is_err());
        assert!(one_off("in 10m") && one_off("at 2026-12-25 08:00") && !one_off("daily at 09:00"));
    }
}
