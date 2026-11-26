use crate::core::{SessionKind, SessionOutcome, SessionRecord};
use chrono::{Datelike, Duration, Local, NaiveDate};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Summary {
    pub pomodoros: u32,
    pub focus_seconds: u64,
    pub short_breaks: u32,
    pub long_breaks: u32,
}
pub fn summarize(records: &[SessionRecord], start: NaiveDate, end: NaiveDate) -> Summary {
    let mut summary = Summary::default();
    for r in records.iter().filter(|r| {
        r.outcome == SessionOutcome::Completed
            && r.ended_at.with_timezone(&Local).date_naive() >= start
            && r.ended_at.with_timezone(&Local).date_naive() <= end
    }) {
        match r.session {
            SessionKind::Work => {
                summary.pomodoros += 1;
                summary.focus_seconds += r.actual_duration_seconds;
            }
            SessionKind::ShortBreak => summary.short_breaks += 1,
            SessionKind::LongBreak => summary.long_breaks += 1,
        }
    }
    summary
}
pub fn current_streak(records: &[SessionRecord]) -> u32 {
    let active: BTreeSet<NaiveDate> = records
        .iter()
        .filter(|r| r.session == SessionKind::Work && r.outcome == SessionOutcome::Completed)
        .map(|r| r.ended_at.with_timezone(&Local).date_naive())
        .collect();
    let today = Local::now().date_naive();
    let mut date = today;
    if !active.contains(&date) {
        date -= Duration::days(1);
    }
    let mut count = 0;
    while active.contains(&date) {
        count += 1;
        date -= Duration::days(1);
    }
    count
}
pub fn average_focus_duration_seconds(
    records: &[SessionRecord],
    start: NaiveDate,
    end: NaiveDate,
) -> u64 {
    let summary = summarize(records, start, end);
    if summary.pomodoros == 0 {
        0
    } else {
        summary.focus_seconds / u64::from(summary.pomodoros)
    }
}
pub fn average_daily_pomodoros(records: &[SessionRecord], start: NaiveDate, end: NaiveDate) -> f64 {
    let days = (end - start).num_days().max(0) + 1;
    if days == 0 {
        0.0
    } else {
        f64::from(summarize(records, start, end).pomodoros) / days as f64
    }
}
pub fn month_start() -> NaiveDate {
    let today = Local::now().date_naive();
    NaiveDate::from_ymd_opt(today.year(), today.month(), 1).unwrap_or(today)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, Utc};
    use uuid::Uuid;

    fn record(session: SessionKind, outcome: SessionOutcome, seconds: u64) -> SessionRecord {
        SessionRecord {
            session_id: Uuid::new_v4(),
            session,
            started_at: None,
            ended_at: Local::now().with_timezone(&Utc),
            actual_duration_seconds: seconds,
            configured_duration_seconds: seconds,
            outcome,
            task: None,
        }
    }

    #[test]
    fn summary_counts_only_completed_work_and_averages_from_real_records() {
        let today = Local::now().date_naive();
        let records = [
            record(SessionKind::Work, SessionOutcome::Completed, 1_500),
            record(SessionKind::Work, SessionOutcome::Skipped, 900),
            record(SessionKind::ShortBreak, SessionOutcome::Completed, 300),
        ];
        let summary = summarize(&records, today, today);
        assert_eq!(summary.pomodoros, 1);
        assert_eq!(summary.focus_seconds, 1_500);
        assert_eq!(
            average_focus_duration_seconds(&records, today, today),
            1_500
        );
        assert_eq!(average_daily_pomodoros(&records, today, today), 1.0);
        assert_eq!(summary.short_breaks, 1);
        assert_eq!(summary.long_breaks, 0);
    }

    #[test]
    fn summaries_count_completed_short_and_long_breaks_without_skips() {
        let today = Local::now().date_naive();
        let records = [
            record(SessionKind::ShortBreak, SessionOutcome::Completed, 300),
            record(SessionKind::LongBreak, SessionOutcome::Completed, 900),
            record(SessionKind::LongBreak, SessionOutcome::Skipped, 500),
        ];
        let summary = summarize(&records, today, today);
        assert_eq!(summary.short_breaks, 1);
        assert_eq!(summary.long_breaks, 1);
        assert_eq!(summary.pomodoros, 0);
        assert_eq!(summary.focus_seconds, 0);
    }
}
