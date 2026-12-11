//! Payroll lifecycle and outstanding corrections; independent of UI and rates.
use super::lifecycle::{self, Stage};
use super::*;
use crate::payroll_timesheet_repository::PayrollTimesheet;
use crate::payroll_worked_item_repository::WorkedItemSnapshot;

#[path = "holiday_reconciliation.rs"]
mod holiday;
pub(crate) use holiday::confirm as confirm_holiday;
use holiday::HolidayCategoryReview;

#[derive(Clone, Debug)]
pub struct Component {
    pub key: String,
    pub source: Option<String>,
    pub source_id: Option<i64>,
    pub date: Option<String>,
    pub minutes: i64,
    pub rate_id: Option<i64>,
    pub rate_date: Option<String>,
    pub rate: Option<f64>,
    pub aggregate: bool,
    members: Vec<WorkEvidence>,
}
#[derive(Clone, Debug)]
pub(super) struct WeeklyComparison {
    pub(super) key: String,
    pub start: NaiveDate,
    pub submitted: i64,
    pub actual: Option<i64>,
    pub difference: i64,
    pub residual: i64,
    pub opaque: bool,
    pub work_date: Option<NaiveDate>,
}

impl WeeklyComparison {
    fn new(key: String, start: NaiveDate, submitted: i64, actual: i64,
           has_evidence: bool, residual: i64, opaque: bool) -> Self {
        Self { key, start, submitted, actual: has_evidence.then_some(actual),
            difference: actual - submitted, residual, opaque, work_date: None }
    }

    fn includes(&self, key: &str) -> bool {
        let key = key.split('|').next().unwrap_or(key);
        self.key == key
            || estimate_binding(&self.key).is_some_and(|binding| estimate_binding(key) == Some(binding))
    }
}

pub struct Changes {
    source_signature: String,
    pub signature: String,
    pub description: String,
    pub changed: bool,
    pub components: Vec<Component>,
    pub requires_complete: bool,
    pub blocked: bool,
    weekly: Vec<WeeklyComparison>,
}
#[cfg(test)]
thread_local! {
    pub(crate) static TEST_TODAY: std::cell::Cell<Option<NaiveDate>> = const { std::cell::Cell::new(None) };
}

pub(crate) fn today() -> NaiveDate {
    #[cfg(test)]
    if let Some(date) = TEST_TODAY.with(std::cell::Cell::get) {
        return date;
    }
    chrono::Local::now().date_naive()
}

pub(super) fn period(app: &Application, record: &PayrollTimesheet) -> Result<(NaiveDate, NaiveDate)> {
    let schedule = app
        .payroll_schedule_repository
        .get_for_year_and_cycle(&record.payroll_year, record.cycle_number)?
        .ok_or("Payroll schedule unavailable; cannot attribute evidence")?;
    let start = crate::models::parse_employment_date(&schedule.first_week_commencing)
        .ok_or("Invalid payroll date")?;
    Ok((start, start + chrono::Duration::days(27)))
}
const OVERLAP: &str = "Overlapping historical payroll periods cover the same dates. Resolve the period dates before carrying hours forward.";

struct HistoricalPeriod {
    record: PayrollTimesheet,
    start: NaiveDate,
    end: NaiveDate,
    stage: Stage,
    submission: Option<i64>,
    version: Option<crate::timesheet_amendments::AcceptedAmendment>,
    items: Vec<WorkedItemSnapshot>,
    legacy_aggregate: bool,
    ambiguous_dates: bool,
    weekly_baselines: BTreeMap<i64, i64>,
    accepted_holidays: BTreeMap<NaiveDate, f64>,
    dated_holidays: HashSet<NaiveDate>,
    unverifiable_weeks: HashSet<i64>,
    holiday_decisions: BTreeMap<NaiveDate, (i64, holiday::Classification)>,
}

fn historical_periods(
    app: &Application,
    db: &Connection,
    pa: i64,
) -> Result<Vec<HistoricalPeriod>> {
    let mut history = Vec::new();
    for record in app
        .payroll_timesheet_repository
        .get_all_for_personal_assistant(pa)?
    {
        let submission = lifecycle::latest(db, record.id)?;
        let stage = match lifecycle::stage(db, &record)? {
            Stage::Editable if submission.is_some() => Stage::Submitted,
            Stage::Editable => continue,
            stage => stage,
        };
        let weeks = match submission {
            Some(id) => lifecycle::weeks(db, id)?,
            None => app.payroll_timesheet_repository.get_weeks(record.id)?,
        };
        let scheduled = period(app, &record).ok().map(|(start, _)| start);
        let mut dated_starts = Vec::new();
        let mut week_numbers = HashSet::new();
        for week in &weeks {
            if (1..=4).contains(&week.week_number) && week_numbers.insert(week.week_number) {
                if let Some(day) = crate::models::parse_employment_date(&week.week_commencing) {
                    dated_starts.push(day - chrono::Duration::weeks(week.week_number - 1));
                }
            }
        }
        let accepted_start = dated_starts.first().copied().filter(|_| dated_starts.len() == 4);
        let Some(start) = scheduled.or(accepted_start) else {
            continue;
        };
        let ambiguous_dates = dated_starts.len() != weeks.len()
            || dated_starts.iter().any(|date| *date != start);
        let (start, end) = if ambiguous_dates {
            // Hold work matching either the schedule or the retained dated evidence.
            let first = dated_starts.iter().copied().min().unwrap_or(start).min(start);
            let last = dated_starts.iter().copied().max().unwrap_or(start).max(start);
            (first, last + chrono::Duration::days(27))
        } else {
            (start, start + chrono::Duration::days(27))
        };
        let version = match submission {
            Some(id) => crate::timesheet_amendments::accepted_evidence(db, id)?,
            None => None,
        };
        let items = lifecycle::retained_items(db, record.id, app, submission)?;
        let legacy_aggregate =
            stage == Stage::Settled && super::legacy_baseline::has_settlement(db, record.id)?;
        let weekly_baselines: BTreeMap<_, _> = if submission.is_some() && !ambiguous_dates && !legacy_aggregate {
            weeks.iter().filter_map(|week| {
                weekly_baseline(&items, week, start, version.is_some())
                    .map(|minutes| (week.week_number, minutes))
            }).collect()
        } else {
            BTreeMap::new()
        };
        let unverifiable_weeks = items.iter().filter(|item| {
            weekly_baselines.contains_key(&item.week_number)
                && !is_previous_carry(item, start)
                && lifecycle::item_key(item).is_some()
                && item.source_evidence.as_deref()
                    .and_then(|raw| toml::from_str::<WorkEvidence>(raw).ok()).is_none()
        }).map(|item| item.week_number).collect();
        let mut accepted_holidays = BTreeMap::new();
        if let Some(id) = submission {
            let mut statement = db.prepare(
                "SELECT holiday_date,week_number,hours FROM payroll_submission_holidays WHERE submission_id=?1",
            )?;
            for row in statement.query_map([id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, f64>(2)?))
            })? {
                let (date, week, hours) = row?;
                if let Some(date) = crate::models::parse_employment_date(&date) {
                    if (start..=end).contains(&date) && week == (date - start).num_days() / 7 + 1
                        && hours.is_finite() && hours >= 0.0
                    {
                        accepted_holidays.insert(date, hours);
                    }
                }
            }
        }
        let dated_holidays = accepted_holidays.keys().copied().collect();
        let holiday_decisions = holiday::decisions(db, record.id, submission)?;
        if submission.is_some() && !ambiguous_dates {
            let calendar = crate::public_holidays::for_application(app, start);
            for date in calendar.binding.dates.into_iter().chain(holiday_decisions.keys().copied()) {
                if !(start..=end).contains(&date) {
                    continue;
                }
                let week = (date - start).num_days() / 7 + 1;
                let dated_total: f64 = accepted_holidays.iter()
                    .filter(|(day, _)| (**day - start).num_days() / 7 + 1 == week)
                    .map(|(_, hours)| *hours).sum();
                if weeks.iter().any(|row| row.week_number == week
                    && (row.public_holiday_hours - dated_total).abs() < 0.000_001)
                {
                    accepted_holidays.entry(date).or_insert(0.0);
                }
            }
        }
        history.push(HistoricalPeriod {
            record,
            start,
            end,
            stage,
            submission,
            version,
            items,
            legacy_aggregate,
            ambiguous_dates,
            weekly_baselines,
            accepted_holidays,
            dated_holidays,
            unverifiable_weeks,
            holiday_decisions,
        });
    }
    Ok(history)
}

impl HistoricalPeriod {
    fn overlaps(&self, other: &Self) -> bool {
        self.record.id != other.record.id && self.start <= other.end && other.start <= self.end
    }

    fn contains(&self, date: NaiveDate) -> bool {
        (self.start..=self.end).contains(&date)
    }

    fn has_weekly_baseline(&self, date: NaiveDate) -> bool {
        let week = (date - self.start).num_days() / 7 + 1;
        self.weekly_baselines.contains_key(&week)
    }
}

fn net_corrections(db: &Connection, origin: i64, key: &str) -> Result<i64> {
    Ok(db.query_row("SELECT COALESCE(SUM(minutes),0) FROM payroll_corrections WHERE origin_payroll_timesheet_id=?1 AND evidence_key LIKE ?2",params![origin,format!("{key}|%")],|r|r.get(0))?)
}
// An unchanged raw duration is not a discrepancy against its rounded submitted
// duration. Never apply today's rounding configuration to historical submissions.
fn retained_actual_minutes(
    app: &Application,
    item: &WorkedItemSnapshot,
    current: Option<&WorkEvidence>,
) -> Result<i64> {
    let Some(current) = current else {
        return Ok(0);
    };
    let raw = item
        .source_evidence
        .as_deref()
        .and_then(|s| toml::from_str::<WorkEvidence>(s).ok());
    if raw.is_none_or(|raw| raw.minutes == current.minutes) {
        Ok(item.worked_minutes)
    } else {
        Ok(crate::pay_rate_allocation::payable_minutes_on(current.minutes, current.date()?, &app.context.config.payroll)?)
    }
}

// A retained shift remains associated with its paid week when its date is edited.
// Individual reconciliation accounts for a duration change separately.
fn retained_week(items: &[WorkedItemSnapshot], key: &str) -> Option<i64> {
    items.iter().find_map(|item| {
        (lifecycle::item_key(item).as_deref() == Some(key)).then_some(item.week_number)
    })
}

pub(crate) fn manual_hours_reason(week: NaiveDate, entered_on: NaiveDate) -> &'static str {
    if week > entered_on {
        "Manual current-period estimate"
    } else if week + chrono::Duration::days(6) < entered_on {
        "Manual confirmed worked hours"
    } else {
        "Manual hours for a partly elapsed week"
    }
}

pub(crate) fn manual_target(reason: Option<&str>) -> Option<(&str, i64)> {
    let (label, minutes) = reason?.split_once(" | approved current minutes: ")?;
    Some((label, minutes.parse().ok()?))
}

// An amended week can retain dated actuals alongside its estimate. Require
// a positive undated estimate balance and reject unrelated manual items or carry.
fn is_previous_carry(item: &WorkedItemSnapshot, start: NaiveDate) -> bool {
    matches!(item.source_type.as_str(),
        "carry_correction" | "legacy_previous_cycle_adjustment" | "previous_cycle_late_shift")
        || item.work_date.as_deref()
            .and_then(crate::models::parse_employment_date)
            .is_some_and(|date| date < start)
}

// Compare current-period work against the submitted current-period amount.
// Prior-cycle payments retain their own ledger and never form part of an estimate.
fn weekly_baseline(
    items: &[WorkedItemSnapshot],
    week: &crate::payroll_timesheet_repository::PayrollTimesheetWeek,
    start: NaiveDate,
    amended: bool,
) -> Option<i64> {
    if !week.worked_hours.is_finite() {
        return None;
    }
    let submitted = (week.worked_hours * 60.0).round() as i64;
    let mut carry = 0i64;
    let mut estimate = 0i64;
    let mut actual = 0i64;
    let mut opaque = false;
    let mut accounted = 0i64;
    for item in items.iter().filter(|item| item.week_number == week.week_number) {
        if is_previous_carry(item, start) {
            carry = carry.checked_add(item.worked_minutes)?;
            continue;
        }
        accounted = accounted.checked_add(item.worked_minutes)?;
        if item.work_date.is_some() && lifecycle::item_key(item).is_some() {
            actual = actual.checked_add(item.worked_minutes)?;
        } else if item.source_type == "manual_adjustment"
            && item.work_date.is_none()
            && lifecycle::item_key(item).is_none()
            && item.reason.as_deref().is_some_and(|reason| {
                (amended && reason == "Employer amended saved timesheet total")
                    || reason.split_whitespace().any(|word| {
                        word.eq_ignore_ascii_case("estimate") || word.eq_ignore_ascii_case("estimated")
                    })
            })
        {
            estimate = estimate.checked_add(item.worked_minutes)?;
        } else {
            opaque = true;
        }
    }
    let current = submitted.checked_sub(carry)?;
    if current == 0 && accounted == 0 {
        return Some(0);
    }
    if !opaque && estimate > 0 && actual.checked_add(estimate)? == current {
        return Some(current);
    }
    None
}

fn estimate_binding(key: &str) -> Option<(i64, i64)> {
    let mut fields = key
        .split('|')
        .next()?
        .strip_prefix("estimate:week:")?
        .split(':');
    Some((fields.next()?.parse().ok()?, fields.next()?.parse().ok()?))
}

// Versions created before Stage 2A could post corrections against an unsent
// document. Retain those rows for audit, without offering their unused balance.
fn correction_origin_accepted(db: &Connection, origin: i64, key: &str) -> rusqlite::Result<bool> {
    let key = key.split('|').next().unwrap_or(key);
    let key = key.strip_prefix("estimate:week:")
        .and_then(|key| key.splitn(3, ':').nth(2))
        .unwrap_or(key);
    let Some(document) = key.strip_prefix("version:")
        .and_then(|key| key.split(':').next())
        .and_then(|value| value.parse::<i64>().ok())
    else {
        return Ok(true);
    };
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM payroll_submissions WHERE payroll_timesheet_id=?1 AND document_id=?2)",
        params![origin, document],
        |row| row.get(0),
    )
}

fn previous_week_correction(key: &str) -> Option<(i64, &str)> {
    let (prefix, week) = key.split('|').next()?.rsplit_once(':')?;
    let (baseline, kind) = prefix.rsplit_once(':')?;
    match (baseline.split_once(':')?.0, kind) {
        ("submission", "aggregate") | ("version", "week") => Some((week.parse().ok()?, baseline)),
        _ => None,
    }
}

fn previous_item_correction(key: &str) -> Option<&str> {
    let (_, item) = key
        .split('|')
        .next()?
        .strip_prefix("submission:")?
        .split_once(':')?;
    Some(item)
}

fn weekly_changes(
    app: &Application,
    db: &Connection,
    history: &HistoricalPeriod,
    current: &[WorkEvidence],
    baseline: &str,
    comparisons: &mut Vec<WeeklyComparison>,
    held_weeks: &HashSet<i64>,
) -> Result<Vec<Component>> {
    let record = &history.record;
    let items = &history.items;
    let start = history.start;
    let version = history.version.as_ref();
    let mut recorded_by_week = BTreeMap::<i64, i64>::new();
    if history.weekly_baselines.is_empty() {
        return Ok(Vec::new());
    }
    let mut corrections = db.prepare(
        "SELECT id,evidence_key,minutes,work_date FROM payroll_corrections WHERE origin_payroll_timesheet_id=?1",
    )?;
    for row in corrections.query_map([record.id], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, Option<String>>(3)?,
        ))
    })? {
        let (id, key, minutes, date) = row?;
        let (week, active) = if let Some((week, estimated)) = estimate_binding(&key) {
            (
                week,
                history.weekly_baselines.get(&week) == Some(&estimated),
            )
        } else if let Some((week, source_baseline)) = previous_week_correction(&key) {
            // The old amended calculation could post reductions without
            // completeness confirmation. Only previously applied minutes count.
            (
                week,
                source_baseline == baseline && !(version.is_some() && minutes < 0),
            )
        } else if let Some(source_key) = previous_item_correction(&key) {
            let Some(date) = date
                .as_deref()
                .and_then(crate::models::parse_employment_date)
            else {
                continue;
            };
            let day = (date - start).num_days();
            if !(0..28).contains(&day) {
                continue;
            }
            let source_key = source_key.strip_prefix("new:").unwrap_or(source_key);
            let week = retained_week(items, source_key).unwrap_or(day / 7 + 1);
            (week, version.is_none() && key.starts_with(&format!("{baseline}:")))
        } else {
            continue;
        };
        // Retain unused balances for unchanged estimates across amendments.
        // When an estimate changes, only the applied balance offsets it.
        let accounted = if active && correction_origin_accepted(db, record.id, &key)? {
            minutes
        } else {
            lifecycle::submitted_correction_minutes(db, id, Some(record.id))?
        };
        let recorded = recorded_by_week.entry(week).or_default();
        *recorded = recorded
            .checked_add(accounted)
            .ok_or("Recorded correction overflow")?;
    }
    let mut components = Vec::new();
    for (&week, &estimated) in &history.weekly_baselines {
        if history.unverifiable_weeks.contains(&week) || held_weeks.contains(&week) {
            continue;
        }
        let ws = start + chrono::Duration::days((week - 1) * 7);
        let we = ws + chrono::Duration::days(6);
        if we >= today() {
            continue;
        }
        let entries = estimate_evidence(app, db, record, start, ws, week, items, current)?;
        // An empty completed week can be confirmed as zero worked hours.
        // Evidence held by other payroll or excluded from this estimate is
        // not equivalent to an empty week.
        if entries.is_empty() && current.iter().any(|entry| {
            entry.minutes > 0 && entry.date().is_ok_and(|date| (ws..=we).contains(&date))
        }) {
            continue;
        }
        if week_has_unresolved_disposition(db, record.id, &entries)? {
            continue;
        }
        let before: HashSet<_> = version
            .into_iter()
            .flat_map(|version| &version.evidence)
            .filter(|(number, _, _)| *number == week)
            .map(|(_, key, fingerprint)| (key.clone(), fingerprint.clone()))
            .collect();
        let after: HashSet<_> = entries
            .iter()
            .map(|entry| (entry.key(), entry.fingerprint()))
            .collect();
        let recorded = recorded_by_week.get(&week).copied().unwrap_or_default();
        if !entries.is_empty() && before == after && recorded == 0 {
            continue;
        }
        let mut actual = 0i64;
        for entry in &entries {
            let key = entry.key();
            let payable = match items.iter().find(|item| {
                lifecycle::item_key(item).as_deref() == Some(key.as_str())
            }) {
                Some(item) => {
                    let minutes = retained_actual_minutes(app, item, Some(entry))?;
                    if estimated == 0 {
                        // Work already known to an accepted zero baseline is not new work.
                        minutes.saturating_sub(item.worked_minutes).max(0)
                    } else {
                        minutes
                    }
                }
                None => crate::pay_rate_allocation::payable_minutes_on(entry.minutes, entry.date()?, &app.context.config.payroll)?,
            };
            actual = actual
                .checked_add(payable)
                .ok_or("Actual worked hours overflow")?;
        }
        let delta = actual
            .checked_sub(estimated)
            .and_then(|difference| difference.checked_sub(recorded))
            .ok_or("Estimate reconciliation overflow")?;
        let key = format!("estimate:week:{week}:{estimated}:{baseline}");
        if !entries.is_empty() || recorded != 0 || delta != 0 {
            comparisons.push(WeeklyComparison::new(
                key.clone(), ws, estimated, actual, !entries.is_empty(), delta, false,
            ));
        }
        if delta == 0 {
            continue;
        }
        let rate = crate::pay_rate_allocation::select_manual_adjustment_rate(
            &app.pay_rate_repository,
            record.personal_assistant_id,
            ws,
            we,
            delta,
        )?;
        components.push(Component {
            key,
            source: None,
            source_id: None,
            date: Some(ws.to_string()),
            minutes: delta,
            rate_id: rate.as_ref().map(|rate| rate.id),
            rate_date: rate.as_ref().map(|rate| rate.effective_date.clone()),
            rate: rate.map(|rate| rate.base_hourly_rate + rate.employer_top_up_rate),
            aggregate: true,
            members: entries.into_iter().cloned().collect(),
        });
    }
    Ok(components)
}

fn unresolved_in_period(
    pre: &Preflight, pa: i64, start: NaiveDate, end: NaiveDate, items: &[WorkedItemSnapshot],
) -> bool {
    pre.unresolved.iter().any(|group| group.candidates.iter().any(|entry| {
        entry.pa == pa && (entry.date().is_ok_and(|date| (start..=end).contains(&date))
            || retained_week(items, &entry.key()).is_some())
    }))
}

pub fn changes(app: &Application, record: &PayrollTimesheet) -> Result<Changes> {
    let db = open(app)?;
    let evidence = load_for_pa(&db, record.personal_assistant_id)?;
    let pre = preflight_for_pa(&db, &evidence, record.personal_assistant_id)?;
    changes_prepared(app, record, &pre)
}

pub(crate) fn changes_prepared(
    app: &Application,
    record: &PayrollTimesheet,
    pre: &Preflight,
) -> Result<Changes> {
    let db = open(app)?;
    changes_in_connection(app, &db, record, pre)
}

fn changes_in_connection(
    app: &Application,
    db: &Connection,
    record: &PayrollTimesheet,
    pre: &Preflight,
) -> Result<Changes> {
    let history = historical_periods(app, db, record.personal_assistant_id)?;
    changes_with_history(app, db, record, pre, &history)
}

fn changes_with_history(
    app: &Application,
    db: &Connection,
    record: &PayrollTimesheet,
    pre: &Preflight,
    history: &[HistoricalPeriod],
) -> Result<Changes> {
    let baseline = history.iter().find(|entry| entry.record.id == record.id);
    let unclear_period = baseline.is_some_and(|entry| entry.ambiguous_dates)
        || (baseline.is_none() && lifecycle::latest(db, record.id)?.is_some());
    if unclear_period || baseline.is_some_and(|entry| history.iter().any(|other| entry.overlaps(other))) {
        return Ok(Changes {
            source_signature: String::new(),
            signature: String::new(),
            changed: false,
            description: if unclear_period {
                "Accepted payroll dates cannot be mapped consistently. Review the original dates before carrying hours forward.".into()
            } else { OVERLAP.into() },
            components: Vec::new(),
            requires_complete: false,
            blocked: true,
            weekly: Vec::new(),
        });
    }
    let (start, end) = match baseline {
        Some(entry) => (entry.start, entry.end),
        None => period(app, record)?,
    };
    if unresolved_in_period(pre, record.personal_assistant_id, start, end,
        baseline.map_or(&[][..], |entry| entry.items.as_slice()))
    {
        return Err("Resolve possible duplicates before reviewing payroll discrepancies".into());
    }
    let current = pre
        .eligible
        .iter()
        .filter(|e| e.pa == record.personal_assistant_id)
        .cloned()
        .collect::<Vec<_>>();
    let held_weeks = baseline.map_or_else(HashSet::new, |period| period.category_held_weeks(&current));
    let excluded: HashSet<_> = current.iter().filter(|entry| {
        baseline.is_some_and(|period| {
            entry.date().ok().is_some_and(|date| period.current_holiday_decision(date, &current).is_some())
                && period.excludes_holiday_work(entry, &current)
        })
    }).map(WorkEvidence::key).collect();
    let all_current = current;
    let current: Vec<_> = all_current.iter().filter(|entry| !excluded.contains(&entry.key())).cloned().collect();
    if let Some(entry) = baseline {
        if let Some(version) = &entry.version {
            return amended_changes(app, db, entry, version, &current, &held_weeks);
        }
    }
    let old = baseline.map_or(&[][..], |entry| entry.items.as_slice());
    let sid = baseline.and_then(|entry| entry.submission).unwrap_or(0);
    let baseline_key = format!("submission:{sid}");
    let legacy_aggregate = baseline.is_some_and(|entry| entry.legacy_aggregate);
    let weekly = |week| baseline.is_some_and(|entry| entry.weekly_baselines.contains_key(&week));
    let mut comparisons = Vec::new();
    let mut components = match baseline {
        Some(entry) => weekly_changes(app, db, entry, &current, &baseline_key, &mut comparisons, &held_weeks)?,
        None => Vec::new(),
    };
    let mut materially_changed = false;
    for item in old {
        if weekly(item.week_number) && !is_previous_carry(item, start) {
            continue; // Included once in the accepted-week comparison.
        }
        let Some(key) = lifecycle::item_key(item) else {
            continue;
        };
        let current_item = current.iter().find(|e| e.key() == key);
        if baseline.is_some_and(|period| current_item.is_some_and(|entry| period.excludes_holiday_work(entry, &all_current))) {
            continue;
        }
        let actual = retained_actual_minutes(app, item, current_item)?;
        let prefix = format!("{baseline_key}:{key}");
        let mut delta = actual - item.worked_minutes - net_corrections(db, record.id, &prefix)?;
        // Once a source correction is recorded, keep that payable result
        // when the effective raw duration has not changed again.
        if delta != 0 {
            if let Some(entry) = current_item {
                if latest_corrected_raw_minutes(db, record.id, &prefix)? == Some(entry.minutes) {
                    delta = 0;
                }
            }
        }
        materially_changed |= item
            .source_evidence
            .as_deref()
            .and_then(|s| toml::from_str::<WorkEvidence>(s).ok())
            .is_some_and(|previous| {
                current_item.is_none_or(|e| e.fingerprint() != previous.fingerprint())
            });
        if delta != 0 {
            components.push(Component {
                key: prefix,
                source: Some(
                    if item.direct_shift_id.is_some() {
                        "direct"
                    } else {
                        "imported"
                    }
                    .into(),
                ),
                source_id: item.direct_shift_id.or(item.timesheet_id),
                date: item.work_date.clone(),
                minutes: delta,
                rate_id: item.pay_rate_id,
                rate_date: item.pay_rate_effective_date.clone(),
                rate: item.total_hourly_rate,
                aggregate: false,
                members: Vec::new(),
            });
        }
    }
    // Opaque weekly estimates cannot be inferred from absence of later evidence.
    // Their proposed difference is displayed for an explicit review only.
    let weeks = if sid != 0 { lifecycle::weeks(db, sid)? } else { Vec::new() };
    for week in weeks {
        let ws = crate::models::parse_employment_date(&week.week_commencing)
            .ok_or("Invalid week date")?;
        let we = ws + chrono::Duration::days(6);
        if we >= today() {
            continue;
        }
        let week_items = old
            .iter()
            .filter(|i| i.week_number == week.week_number)
            .collect::<Vec<_>>();
        // A confirmed manual total already is actual evidence. Without dated
        // membership, a later import may overlap it and cannot explain a delta.
        if week_items.iter().any(|item| item.reason.as_deref() == Some("Manual confirmed worked hours")) {
            continue;
        }
        let opaque = week_items.is_empty()
            || week_items
                .iter()
                .any(|i| i.source_type == "manual_adjustment");
        // Cutover aggregates remain authoritative: source membership was never
        // established, so their comparison cannot establish an estimate correction.
        // New historical sources still receive their individual payment review.
        if !opaque || legacy_aggregate || held_weeks.contains(&week.week_number)
            || weekly(week.week_number)
        {
            continue;
        }
        let mut actual = 0i64;
        let mut members = Vec::new();
        let mut dismissed = false;
        for e in &current {
            if retained_week(old, &e.key()).is_some()
                || !e.date().is_ok_and(|d| (ws..=we).contains(&d))
            {
                continue;
            }
            if lifecycle::has_decision(db, record.id, "unpaid", &e.fingerprint())?
                || consumed_elsewhere(app, db, record, e)?
            {
                continue;
            }
            if unresolved_disposition(db, record.id, e)? {
                dismissed = true;
                break;
            }
            let payable = crate::pay_rate_allocation::payable_minutes_on(e.minutes, e.date()?, &app.context.config.payroll)?;
            actual = actual.checked_add(payable).ok_or("Actual worked hours overflow")?;
            members.push(e.clone());
        }
        if dismissed {
            continue; // A dismissal is not authority to include or deduct its hours.
        }
        let submitted = (week.worked_hours * 60.0).round() as i64;
        let prefix = opaque_week_key(sid, week.week_number);
        // Known items and their edits are accounted for by the individual
        // corrections above. Compare only the unallocated portion here.
        let known_paid: i64 = week_items
            .iter()
            .filter(|item| lifecycle::item_key(item).is_some() || is_previous_carry(item, start))
            .map(|item| item.worked_minutes)
            .sum();
        let posted = net_corrections(db, record.id, &prefix)?;
        let delta = actual - (submitted - known_paid) - posted;
        if !members.is_empty() || posted != 0 {
            comparisons.push(WeeklyComparison::new(
                prefix.clone(), ws, submitted - known_paid, actual, !members.is_empty(), delta, true,
            ));
        }
        if delta != 0 {
            components.push(Component {
                key: prefix,
                source: None,
                source_id: None,
                date: Some(ws.to_string()),
                minutes: delta,
                rate_id: None,
                rate_date: None,
                rate: None,
                aggregate: true,
                members,
            });
        }
    }
    // New dated work in a period with dated membership is a distinct discrepancy.
    for e in current
        .iter()
        .filter(|e| e.date().is_ok_and(|d| d >= start && d <= end))
    {
        if baseline.is_some_and(|period| period.excludes_holiday_work(e, &all_current)) {
            continue;
        }
        if old
            .iter()
            .any(|i| lifecycle::item_key(i).as_deref() == Some(&e.key()))
        {
            continue;
        }
        if lifecycle::stage(db, record)? == Stage::Settled
            && super::legacy_baseline::contains(db, record.id, e)?
        {
            continue;
        }
        let week = ((e.date()? - start).num_days() / 7) + 1;
        if weekly(week) || !old.iter().any(|i| i.week_number == week)
            || old
                .iter()
                .any(|i| i.week_number == week && i.source_type == "manual_adjustment")
        {
            continue;
        }
        if consumed_elsewhere(app, db, record, e)? {
            continue;
        }
        let prefix = format!("{baseline_key}:new:{}", e.key());
        // A newly identified shift uses the same payable rounding as ordinary
        // allocation. The accepted items in this week retain their paid minutes.
        let payable = crate::pay_rate_allocation::payable_minutes_on(e.minutes, e.date()?, &app.context.config.payroll)?;
        let delta = payable - net_corrections(db, record.id, &prefix)?;
        if delta != 0 && latest_corrected_raw_minutes(db, record.id, &prefix)? != Some(e.minutes) {
            let rate = app
                .pay_rate_repository
                .get_for_personal_assistant_as_of(e.pa, e.date()?)?
                .ok_or("Historical pay rate unavailable")?;
            components.push(Component {
                key: prefix,
                source: Some(e.source.clone()),
                source_id: Some(e.id),
                date: Some(e.date()?.to_string()),
                minutes: delta,
                rate_id: Some(rate.id),
                rate_date: Some(rate.effective_date),
                rate: Some(rate.base_hourly_rate + rate.employer_top_up_rate),
                aggregate: false,
                members: Vec::new(),
            });
        }
    }
    let mut signature = hash(&format!("{baseline_key}:{}", lifecycle::fingerprint(&current)));
    let source_signature = signature.clone();
    let mut prospective = false;
    for e in &current {
        prospective |= crate::shift_changes::prospective(db, &e.source, e.id)?;
    }
    for item in old {
        if let Some(key) = lifecycle::item_key(item) {
            if let Some((source, id)) = key.split_once(':') {
                if let Ok(id) = id.parse::<i64>() {
                    prospective |= crate::shift_changes::prospective(db, source, id)?;
                }
            }
        }
    }
    if prospective || components.iter().any(|c| c.aggregate) {
        signature = hash(&format!("{signature}:{components:?}"));
    }

    let requires_complete = components.iter().any(|c| c.aggregate && c.minutes < 0);
    let sent_at: Option<String> = db
        .query_row(
            "SELECT submitted_at FROM payroll_submissions WHERE id=?1",
            [sid],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let description = components
        .iter()
        .map(|c| {
            format!(
                "{}: {:+.2} hours{}",
                c.key,
                c.minutes as f64 / 60.0,
                if c.aggregate {
                    " (aggregate evidence; review actual completeness)"
                } else {
                    ""
                }
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    let description = format!(
        "Timesheet submitted: {}.\n{}",
        sent_at
            .as_deref()
            .unwrap_or("date unavailable in retained history"),
        description
    );
    Ok(Changes {
        source_signature: source_signature.clone(),
        signature: signature.clone(),
        description,
        changed: (materially_changed
            && lifecycle::stage(db, record)? != Stage::Settled
            && !lifecycle::has_decision(db, record.id, "carry", &source_signature)?)
            || !components.is_empty(),
        components,
        requires_complete,
        blocked: false,
        weekly: comparisons,
    })
}
// Unchanged source exports are retained historical facts, not permission to
// overwrite the employer's corrected total. Reconcile only later material source
// changes against the accepted version using the established carry engine.
fn amended_changes(
    app: &Application,
    db: &Connection,
    baseline: &HistoricalPeriod,
    version: &crate::timesheet_amendments::AcceptedAmendment,
    current: &[WorkEvidence],
    held_weeks: &HashSet<i64>,
) -> Result<Changes> {
    let record = &baseline.record;
    let sid = baseline.submission.ok_or("Accepted amendment has no submission")?;
    let mut comparisons = Vec::new();
    let mut components = weekly_changes(
        app, db, baseline, current, &format!("version:{}", version.document), &mut comparisons, held_weeks,
    )?;
    for week in lifecycle::weeks(db, sid)? {
        if baseline.weekly_baselines.contains_key(&week.week_number) || held_weeks.contains(&week.week_number) {
            continue;
        }
        if baseline.items.iter().any(|item| item.week_number == week.week_number
            && item.reason.as_deref() == Some("Manual confirmed worked hours"))
        {
            continue;
        }
        let submitted = (week.worked_hours * 60.0).round() as i64;
        let ws = crate::date_utils::parse_legacy(&week.week_commencing)?;
        let we = ws + chrono::Duration::days(6);
        if we >= today() {
            continue;
        }
        let mut before = version
            .evidence
            .iter()
            .filter(|(w, key, _)| {
                retained_week(&baseline.items, key).unwrap_or(*w) == week.week_number
            })
            .map(|(_, key, fp)| (key.clone(), fp.clone()))
            .collect::<Vec<_>>();
        let entries = current
            .iter()
            .filter(|e| {
                let key = e.key();
                retained_week(&baseline.items, &key)
                    .or_else(|| {
                        version.evidence.iter().find_map(|(week, source, _)| {
                            (*source == key).then_some(*week)
                        })
                    })
                    .map_or_else(
                        || e.date().is_ok_and(|d| (ws..=we).contains(&d)),
                        |retained| retained == week.week_number,
                    )
            })
            .collect::<Vec<_>>();
        if week_has_unresolved_disposition(db, record.id, &entries)? {
            continue;
        }
        let mut after = entries
            .iter()
            .map(|e| (e.key(), e.fingerprint()))
            .collect::<Vec<_>>();
        before.sort();
        after.sort();
        // CSV import and clock-out both append source audit events. Their
        // presence is provenance, never a veto on newly acquired actual hours.
        let mut members = Vec::new();
        let actual = if before == after {
            submitted
        } else {
            // Keep the accepted total intact when the only changes are new
            // entries. The accepted total can include a manual downward amendment.
            let mut original_unchanged = true;
            for (key, fingerprint) in &before {
                if after.iter().any(|fact| &fact.0 == key && &fact.1 == fingerprint) {
                    continue;
                }
                let retained = baseline.items.iter().find(|item| {
                    lifecycle::item_key(item).as_deref() == Some(key.as_str())
                });
                let current = entries.iter().find(|entry| &entry.key() == key);
                match (retained, current) {
                    (Some(item), Some(entry))
                        if item.source_evidence.as_deref()
                            .and_then(|raw| toml::from_str::<WorkEvidence>(raw).ok())
                            .is_some_and(|raw| &raw.fingerprint() == fingerprint)
                            && retained_actual_minutes(app, item, Some(entry))? == item.worked_minutes => {}
                    _ => {
                        original_unchanged = false;
                        break;
                    }
                }
            }
            let mut minutes = if original_unchanged { submitted } else { 0 };
            for e in entries {
                let key = e.key();
                let retained = baseline.items.iter().find(|item| {
                    lifecycle::item_key(item).as_deref() == Some(key.as_str())
                });
                if (original_unchanged
                    && (retained.is_some() || before.contains(&(key, e.fingerprint()))))
                    || consumed_elsewhere(app, db, record, e)?
                {
                    continue;
                }
                let payable = match retained {
                    Some(item) => retained_actual_minutes(app, item, Some(e))?,
                    None => crate::pay_rate_allocation::payable_minutes_on(e.minutes, e.date()?, &app.context.config.payroll)?,
                };
                minutes = minutes.checked_add(payable).ok_or("Worked hours overflow")?;
                members.push(e.clone());
            }
            minutes
        };
        let key = format!("version:{}:week:{}", version.document, week.week_number);
        let posted = net_corrections(db, record.id, &key)?;
        let delta = actual - submitted - posted;
        if !members.is_empty() || posted != 0 || delta != 0 {
            comparisons.push(WeeklyComparison::new(
                key.clone(), ws, submitted, actual,
                members.iter().any(|entry| entry.minutes > 0) || (before == after && !before.is_empty()),
                delta, false,
            ));
        }
        if delta != 0 {
            components.push(Component {
                key,
                source: None,
                source_id: None,
                date: Some(ws.to_string()),
                minutes: delta,
                rate_id: None,
                rate_date: None,
                rate: None,
                aggregate: delta < 0,
                members,
            });
        }
    }
    let signature = hash(&format!(
        "{}:{:?}:{:?}",
        version.document,
        lifecycle::fingerprint(current),
        components
    ));
    let requires_complete = components.iter().any(|c| c.aggregate && c.minutes < 0);
    let description = components
        .iter()
        .map(|c| format!("{}: {:+.2} hours", c.key, c.minutes as f64 / 60.0))
        .collect::<Vec<_>>()
        .join("\n");
    Ok(Changes {
        source_signature: signature.clone(),
        signature,
        changed: !components.is_empty(),
        description: format!(
            "Accepted submission {sid} (document {}) supplies the baseline.\n{description}",
            version.document
        ),
        components,
        requires_complete,
        blocked: false,
        weekly: comparisons,
    })
}

fn consumed_elsewhere(
    app: &Application,
    db: &Connection,
    record: &PayrollTimesheet,
    e: &WorkEvidence,
) -> Result<bool> {
    if crate::timesheet_delivery::work_reserved(db, record.id, &e.source, e.id)? {
        return Ok(true);
    }
    for r in app
        .payroll_timesheet_repository
        .get_all_for_personal_assistant(e.pa)?
    {
        if r.id != record.id
            && (lifecycle::stage(db, &r)? != Stage::Editable
                || lifecycle::latest(db, r.id)?.is_some())
            && lifecycle::submitted_items(db, r.id, app)?
                .iter()
                .any(|i| lifecycle::item_key(i).as_deref() == Some(&e.key()))
        {
            return Ok(true);
        }
    }
    Ok(false)
}
fn insert_component(
    db: &Connection,
    record: &PayrollTimesheet,
    sid: Option<i64>,
    decision: Option<i64>,
    c: &Component,
    signature: &str,
) -> Result<()> {
    if c.minutes == 0 {
        return Ok(());
    }
    let serial: i64 = db.query_row(
        "SELECT COUNT(*) FROM payroll_corrections WHERE origin_payroll_timesheet_id=?1",
        [record.id],
        |r| r.get(0),
    )?;
    let format = if c.source.is_none() { "|eligible-v1" } else { "" };
    db.execute("INSERT INTO payroll_corrections(personal_assistant_id,origin_payroll_timesheet_id,submission_id,decision_id,evidence_key,source,source_id,work_date,minutes,pay_rate_id,pay_rate_effective_date,total_hourly_rate,reason,created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",params![record.personal_assistant_id,record.id,sid,decision,format!("{}|{signature}|{serial}{format}",c.key),c.source,c.source_id,c.date,c.minutes,c.rate_id,c.rate_date,c.rate,if estimate_binding(&c.key).is_some() && decision.is_none() {"Automatic estimate reconciliation"} else if c.aggregate {"Confirmed aggregate estimate reconciliation"} else {"Audited submitted/actual evidence difference"},now()])?;
    Ok(())
}
fn latest_corrected_raw_minutes(db: &Connection, origin: i64, key: &str) -> Result<Option<i64>> {
    let evidence = db
        .query_row(
            "SELECT e.evidence FROM payroll_corrections c
             LEFT JOIN payroll_correction_evidence e ON e.correction_id=c.id
                 AND e.source=c.source AND e.source_id=c.source_id
             WHERE c.origin_payroll_timesheet_id=?1 AND c.evidence_key LIKE ?2
             ORDER BY c.id DESC LIMIT 1",
            params![origin, format!("{key}|%")],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    Ok(evidence
        .as_deref()
        .map(toml::from_str::<WorkEvidence>)
        .transpose()?
        .map(|entry| entry.minutes))
}

fn archive_source_correction(
    db: &Connection,
    correction: i64,
    component: &Component,
    eligible: &[WorkEvidence],
) -> Result<()> {
    if let Some(entry) = eligible.iter().find(|entry| {
        component.source.as_deref() == Some(entry.source.as_str())
            && component.source_id == Some(entry.id)
    }) {
        db.execute(
            "INSERT INTO payroll_correction_evidence VALUES (?1,?2,?3,?4,?5)",
            params![
                correction,
                entry.source,
                entry.id,
                entry.fingerprint(),
                toml::to_string(entry)?
            ],
        )?;
    }
    Ok(())
}

fn estimate_evidence<'a>(
    app: &Application,
    db: &Connection,
    record: &PayrollTimesheet,
    cycle_start: NaiveDate,
    start: NaiveDate,
    week: i64,
    items: &[WorkedItemSnapshot],
    eligible: &'a [WorkEvidence],
) -> Result<Vec<&'a WorkEvidence>> {
    let end = start + chrono::Duration::days(6);
    let mut actuals = Vec::new();
    for entry in eligible.iter().filter(|entry| {
        entry.pa == record.personal_assistant_id
            && entry.minutes > 0
            && !items.iter().any(|item| {
                lifecycle::item_key(item).as_deref() == Some(entry.key().as_str())
                    && is_previous_carry(item, cycle_start)
            })
            && retained_week(items, &entry.key()).map_or_else(
                || entry.date().is_ok_and(|date| (start..=end).contains(&date)),
                |retained| retained == week,
            )
    }) {
        if !consumed_elsewhere(app, db, record, entry)? {
            actuals.push(entry);
        }
    }
    Ok(actuals)
}

fn archive_weekly_evidence(db: &Connection, component: &Component, correction: i64) -> Result<()> {
    for entry in &component.members {
        db.execute(
            "INSERT INTO payroll_correction_evidence VALUES (?1,?2,?3,?4,?5)",
            params![correction, entry.source, entry.id, entry.fingerprint(), toml::to_string(entry)?],
        )?;
    }
    Ok(())
}

pub fn carry(
    app: &Application,
    record: &PayrollTimesheet,
    expected: &str,
    complete: bool,
) -> Result<()> {
    carry_selected(app, record, expected, complete, None)
}

fn carry_selected(
    app: &Application,
    record: &PayrollTimesheet,
    expected: &str,
    complete: bool,
    selected: Option<&str>,
) -> Result<()> {
    let db = open(app)?;
    let _guard = crate::timesheet_delivery::production_lock(&db)?;
    let tx = db.unchecked_transaction()?;
    tx.execute("UPDATE schema_version SET version=version", [])?;
    let evidence = load_for_pa(&tx, record.personal_assistant_id)?;
    let pre = preflight_for_pa(&tx, &evidence, record.personal_assistant_id)?;
    let change = changes_in_connection(app, &tx, record, &pre)?;

    if !matches!(
        lifecycle::stage(&tx, record)?,
        Stage::Submitted | Stage::Settled
    ) {
        return Err("Only submitted/settled payroll can carry a correction".into());
    }
    if change.blocked {
        return Err(change.description.into());
    }
    if expected != change.signature || !change.changed {
        return Err("Discrepancy changed; refresh before deciding".into());
    }
    let components = change.components.iter()
        .filter(|component| selected.is_none_or(|key| key == component.key))
        .collect::<Vec<_>>();
    if selected.is_some() && components.is_empty() {
        return Err("This historical week no longer has an adjustment to approve".into());
    }
    let requires_complete = components.iter().any(|c| c.aggregate && c.minutes < 0);
    if requires_complete && !complete {
        return Err(
            "Confirm actual evidence is complete before creating an aggregate negative correction"
                .into(),
        );
    }
    let sid = lifecycle::latest(&tx, record.id)?;
    let confirmation_key = selected.map_or_else(|| expected.to_owned(), |key| format!("{expected}:{key}"));
    let approval_key = selected.map_or_else(|| change.source_signature.clone(), |key| format!("{}:{key}", change.source_signature));
    if requires_complete {
        lifecycle::record_decision(
            &tx,
            record.id,
            sid,
            "complete_actuals",
            &confirmation_key,
            &change.description,
        )?;
    }
    let decision = lifecycle::record_decision(
        &tx,
        record.id,
        sid,
        "carry",
        &approval_key,
        &change.description,
    )?;
    for c in components {
        insert_component(&tx, record, sid, Some(decision), c, expected)?;
        let correction = tx.last_insert_rowid();
        if c.source.is_some() {
            archive_source_correction(&tx, correction, c, &pre.eligible)?;
        } else {
            archive_weekly_evidence(&tx, c, correction)?;
        }
    }
    tx.commit()?;
    Ok(())
}
#[derive(Clone)]
pub struct HistoricalReview {
    pub record: PayrollTimesheet,
    target: PayrollTimesheet,
    submission: Option<i64>,
    pub evidence: WorkEvidence,
}
impl HistoricalReview {
    pub(crate) fn same_evidence(&self, other: &Self) -> bool {
        self.record.id == other.record.id
            && self.submission == other.submission
            && self.evidence.key() == other.evidence.key()
            && self.evidence.fingerprint() == other.evidence.fingerprint()
    }
}

#[derive(Clone, Copy)]
pub(crate) enum HistoricalDecision {
    AlreadyPaid,
    Unpaid,
    Dismiss,
}

const HISTORICAL_DISMISSAL: &str = "historical_payment_dismissal";

fn opaque_week_key(submission: i64, week: i64) -> String {
    format!("submission:{submission}:aggregate:{week}")
}

fn historical_dismissed(db: &Connection, origin: i64, entry: &WorkEvidence) -> rusqlite::Result<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM shift_change_events WHERE source=?1 AND source_id=?2 AND review_signature=?3)",
        params![HISTORICAL_DISMISSAL, origin, entry.fingerprint()],
        |row| row.get(0),
    )
}

fn unresolved_disposition(db: &Connection, origin: i64, entry: &WorkEvidence) -> Result<bool> {
    Ok(historical_dismissed(db, origin, entry)?
        || lifecycle::has_decision(db, origin, "already_paid", &entry.fingerprint())?)
}

fn week_has_unresolved_disposition(
    db: &Connection, origin: i64, entries: &[&WorkEvidence],
) -> Result<bool> {
    for entry in entries {
        if unresolved_disposition(db, origin, entry)? {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn individual_review_minutes(app: &Application, review: &HistoricalReview) -> Result<Option<i64>> {
    let evidence = &review.evidence;
    let payable = crate::pay_rate_allocation::payable_minutes_on(
        evidence.minutes, evidence.date()?, &app.context.config.payroll,
    )?;
    let Some(sid) = review.submission else {
        return Ok((payable > 0).then_some(payable));
    };
    let db = open(app)?;
    let history = historical_periods(app, &db, review.record.personal_assistant_id)?;
    let origin = history.iter().find(|entry| entry.record.id == review.record.id)
        .ok_or("Historical dates cannot be verified")?;
    let week = (evidence.date()? - origin.start).num_days() / 7 + 1;
    let change = changes(app, &review.record)?;
    Ok(change.components.into_iter().find(|component| {
        component.key == opaque_week_key(sid, week) && component.minutes > 0
            && component.members.iter().any(|member| member == evidence)
    }).map(|component| component.minutes.min(payable)).filter(|minutes| *minutes > 0))
}

pub(crate) fn historical_decision(
    app: &Application,
    review: &HistoricalReview,
    decision: HistoricalDecision,
) -> Result<()> {
    let db = open(app)?;
    let _guard = crate::timesheet_delivery::production_lock(&db)?;
    let tx = rusqlite::Transaction::new_unchecked(&db, rusqlite::TransactionBehavior::Immediate)?;
    let evidence = load_for_pa(&tx, review.record.personal_assistant_id)?;
    let pre = preflight_for_pa(&tx, &evidence, review.record.personal_assistant_id)?;
    let fresh = plan_in_connection(app, &tx, &review.target, &pre)?;
    let current = fresh
        .historical_reviews
        .iter()
        .find(|candidate| candidate.same_evidence(review))
        .map(|candidate| &candidate.evidence)
        .ok_or("Historical payroll or evidence changed; refresh review")?;
    let key = current.fingerprint();
    if matches!(decision, HistoricalDecision::Dismiss) {
        tx.execute(
            "INSERT INTO shift_change_events(source,source_id,before_evidence,after_evidence,reason,review_signature,recorded_at,actor)
             VALUES(?1,?2,'',?3,'Dismissed historical payment review; no payroll adjustment',?4,?5,'local_employer')",
            params![HISTORICAL_DISMISSAL, review.record.id, toml::to_string(current)?, key, now()],
        )?;
        tx.commit()?;
        return Ok(());
    }
    let paid = matches!(decision, HistoricalDecision::AlreadyPaid);
    let origin = &review.record;
    let sid = lifecycle::latest(&tx, origin.id)?;
    if !paid {
        if let Some(sid) = sid {
            let history = historical_periods(app, &tx, origin.personal_assistant_id)?;
            let baseline = history.iter().find(|entry| entry.record.id == origin.id)
                .ok_or("Historical dates cannot be verified")?;
            if baseline.end >= period(app, &review.target)?.0 {
                return Err("Historical and receiving payroll dates overlap".into());
            }
            let week = (current.date()? - baseline.start).num_days() / 7 + 1;
            let key = opaque_week_key(sid, week);
            let change = changes_with_history(app, &tx, origin, &pre, &history)?;
            let mut component = change.components.into_iter().find(|candidate| {
                candidate.key == key && candidate.minutes > 0
                    && candidate.members.iter().any(|entry| entry == current)
            }).ok_or("A positive weekly balance for this shift could not be established. Review the historical week.")?;
            let payable = crate::pay_rate_allocation::payable_minutes_on(
                current.minutes, current.date()?, &app.context.config.payroll,
            )?;
            component.minutes = component.minutes.min(payable);
            if component.minutes == 0 {
                return Err("This shift rounds to zero payable hours".into());
            }
            let rate = app.pay_rate_repository
                .get_for_personal_assistant_as_of(current.pa, current.date()?)?
                .ok_or("Historical pay rate unavailable")?;
            component.rate_id = Some(rate.id);
            component.rate_date = Some(rate.effective_date);
            component.rate = Some(rate.base_hourly_rate + rate.employer_top_up_rate);
            component.members.retain(|entry| entry == current);
            let approval_key = format!("{key}:individual:{fingerprint}", fingerprint = current.fingerprint());
            let decision_id = lifecycle::record_decision(
                &tx, origin.id, Some(sid), "carry", &approval_key, &toml::to_string(current)?,
            )?;
            // Same balance prefix as weekly approval. The individual action
            // can approve only its own minutes and only the remaining credit.
            insert_component(&tx, origin, Some(sid), Some(decision_id), &component, &change.signature)?;
            archive_weekly_evidence(&tx, &component, tx.last_insert_rowid())?;
            tx.commit()?;
            return Ok(());
        }
    }
    if lifecycle::has_decision(
        &tx,
        review.record.id,
        if paid { "unpaid" } else { "already_paid" },
        &key,
    )? {
        return Err("This evidence already has the opposite payment determination".into());
    }
    lifecycle::record_decision(
        &tx,
        review.record.id,
        lifecycle::latest(&tx, review.record.id)?,
        if paid { "already_paid" } else { "unpaid" },
        &key,
        &toml::to_string(&current)?,
    )?;
    tx.commit()?;
    Ok(())
}

// Older accepted PDFs can contain a positive manual weekly amount without
// saying which intervals it covered or even whether it was an estimate.
// Unmatched source IDs are not evidence of extra payable hours in that case.
fn covered_by_opaque_week(
    app: &Application,
    db: &Connection,
    period: &HistoricalPeriod,
    date: NaiveDate,
    eligible: &[WorkEvidence],
) -> Result<bool> {
    let Some(submission) = period.submission else { return Ok(false) };
    let week = (date - period.start).num_days() / 7 + 1;
    if !period.items.iter().any(|item| {
        item.week_number == week && item.source_type == "manual_adjustment"
            && item.work_date.is_none() && lifecycle::item_key(item).is_none()
            && item.worked_minutes > 0
    }) {
        return Ok(false);
    }
    let Some(accepted) = lifecycle::weeks(db, submission)?.into_iter()
        .find(|row| row.week_number == week)
    else { return Ok(false) };
    let carried: i64 = period.items.iter()
        .filter(|item| item.week_number == week && is_previous_carry(item, period.start))
        .map(|item| item.worked_minutes)
        .sum();
    let start = period.start + chrono::Duration::weeks(week - 1);
    let end = start + chrono::Duration::days(6);
    let mut observed = 0i64;
    for entry in eligible.iter().filter(|entry| entry.pa == period.record.personal_assistant_id) {
        let day = entry.date()?;
        if (start..=end).contains(&day) {
            let key = entry.key();
            let payable = match period.items.iter().find(|item| {
                lifecycle::item_key(item).as_deref() == Some(key.as_str())
            }) {
                Some(item) => retained_actual_minutes(app, item, Some(entry)),
                None => crate::pay_rate_allocation::payable_minutes_on(
                    entry.minutes, day, &app.context.config.payroll,
                ).map_err(Into::into),
            };
            let Ok(minutes) = payable else { return Ok(false) };
            let Some(total) = observed.checked_add(minutes) else { return Ok(false) };
            observed = total;
        }
    }
    let accepted_minutes = (accepted.worked_hours * 60.0).round() as i64;
    // Negative carry can reduce the paid total but cannot establish extra work.
    Ok(observed > 0 && observed <= accepted_minutes.saturating_sub(carried.max(0)))
}

#[derive(Clone)]
pub struct Plan {
    pub work: Vec<WorkEvidence>,
    pub historical_reviews: Vec<HistoricalReview>,
    pub notices: Vec<String>,
    pub(crate) holiday_reviews: Vec<HolidayCategoryReview>,
    pub overlap: bool,
}
pub fn plan(app: &Application, record: &PayrollTimesheet) -> Result<Plan> {
    let db = open(app)?;
    let all = load_for_pa(&db, record.personal_assistant_id)?;
    let pre = preflight_for_pa(&db, &all, record.personal_assistant_id)?;
    plan_prepared(app, record, &pre)
}

pub(crate) fn plan_prepared(
    app: &Application,
    record: &PayrollTimesheet,
    pre: &Preflight,
) -> Result<Plan> {
    let db = open(app)?;
    plan_in_connection(app, &db, record, pre)
}

fn plan_in_connection(
    app: &Application,
    db: &Connection,
    record: &PayrollTimesheet,
    pre: &Preflight,
) -> Result<Plan> {
    let (start, end) = period(app, record)?;
    if unresolved_in_period(pre, record.personal_assistant_id, start, end, &[]) {
        return Err("Unresolved possible duplicate shifts; open Payroll Timesheet Preparation to select candidates".into());
    }
    let history = historical_periods(app, db, record.personal_assistant_id)?;
    let mut plan = Plan {
        work: Vec::new(),
        historical_reviews: Vec::new(),
        notices: Vec::new(),
        holiday_reviews: history.iter().filter(|origin| {
            origin.end < start && !origin.ambiguous_dates
                && matches!(origin.stage, Stage::Submitted | Stage::Settled)
                && !history.iter().any(|other| origin.overlaps(other))
        }).flat_map(|origin| origin.holiday_category_reviews(&pre.eligible)).collect(),
        overlap: false,
    };
    if pre.unresolved.iter().any(|group| group.candidates.iter().any(|entry| {
        entry.pa == record.personal_assistant_id && entry.date().is_ok_and(|date| date < start)
    })) {
        plan.notices.push("Unresolved historical duplicate work is excluded from current preparation.".into());
    }
    if history.iter().any(|prior| prior.end < start && !prior.unverifiable_weeks.is_empty()) {
        plan.notices.push("Historical weekly reconciliation is held where retained raw work evidence is unavailable.".into());
    }
    let mut unmapped_history = false;
    for prior in app.payroll_timesheet_repository.get_all_for_personal_assistant(record.personal_assistant_id)? {
        if prior.id != record.id && history.iter().all(|entry| entry.record.id != prior.id)
            && (lifecycle::latest(db, prior.id)?.is_some() || lifecycle::stage(db, &prior)? != Stage::Editable)
        {
            unmapped_history = true;
            break;
        }
    }
    if unmapped_history {
        plan.notices.push("Some historical payroll dates could not be verified. Unattributed historical hours are excluded from current preparation.".into());
    }
    let mut payslip_cycles = BTreeMap::new();
    let mut weekly_reviews = BTreeMap::<i64, Changes>::new();
    for e in pre
        .eligible
        .iter()
        .filter(|e| e.pa == record.personal_assistant_id && e.minutes > 0)
    {
        let date = e.date()?;
        if date > end {
            continue;
        }
        let mut candidates = history
            .iter()
            .filter(|entry| entry.record.id != record.id && entry.contains(date));
        let previous = candidates.next();
        if candidates.next().is_some()
            || previous.is_some_and(|entry| history.iter().any(|other| entry.overlaps(other)))
            || (previous.is_some() && date >= start)
        {
            plan.overlap = true;
            continue;
        }
        if previous.is_some_and(|origin| origin.excludes_holiday_work(e, &pre.eligible)) {
            continue;
        }
        let corrected:bool=db.query_row("SELECT EXISTS(SELECT 1 FROM payroll_corrections WHERE personal_assistant_id=?1 AND source=?2 AND source_id=?3)",params![e.pa,e.source,e.id],|r|r.get(0))?;
        if corrected {
            continue;
        }
        let mut coverage = db.prepare(
            "SELECT c.id,c.origin_payroll_timesheet_id,c.evidence_key,c.submission_id,c.source
             FROM payroll_correction_evidence e JOIN payroll_corrections c ON c.id=e.correction_id
             WHERE c.personal_assistant_id=?1 AND e.source=?2 AND e.source_id=?3 AND e.fingerprint=?4",
        )?;
        let mut covered = false;
        let mut ambiguous_coverage = false;
        for row in coverage.query_map(params![e.pa, e.source, e.id, e.fingerprint()], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?,
                r.get::<_, Option<i64>>(3)?, r.get::<_, Option<String>>(4)?))
        })? {
            let (id, origin, key, submission, source) = row?;
            let applied = lifecycle::submitted_correction_minutes(db, id, None)? != 0;
            if !applied && !correction_origin_accepted(db, origin, &key)? {
                continue;
            }
            let same_baseline = previous.is_some_and(|entry| {
                entry.record.id == origin && entry.submission == submission
                    && !entry.ambiguous_dates && entry.stage != Stage::Indeterminate
            });
            if same_baseline && (source.is_some() || key.ends_with("|eligible-v1")) {
                covered = true;
                break;
            }
            if source.is_none() && estimate_binding(&key).is_none() {
                // Old aggregate archives included raw rows never used in the
                // calculation. They cannot establish that a shift was paid.
                ambiguous_coverage = true;
            }
        }
        if covered {
            continue;
        }
        if ambiguous_coverage {
            let notice = "Older weekly correction evidence does not establish which shifts it covered. Affected work requires review.";
            if !plan.notices.iter().any(|text| text == notice) {
                plan.notices.push(notice.into());
            }
            continue;
        }
        // A retained identity remains paid even if a later edit moves its date.
        let key = e.key();
        if history.iter().any(|entry| {
            entry.record.id != record.id
                && entry
                    .items
                    .iter()
                    .any(|item| lifecycle::item_key(item).as_deref() == Some(key.as_str()))
        }) {
            continue;
        }
        if crate::timesheet_delivery::work_reserved(db, record.id, &e.source, e.id)? {
            plan.notices.push(format!("{key}: work reserved by an unresolved delivery attempt"));
            continue;
        }
        if let Some(prior) = previous.filter(|prior| prior.stage == Stage::Settled) {
            if super::legacy_baseline::contains(db, prior.record.id, e)? {
                continue;
            }
        }
        if date < start && previous.is_none_or(|entry| {
            entry.submission.is_none() && entry.items.is_empty()
                && entry.stage != Stage::Indeterminate
        }) {
            if let Ok(schedule) = app.payroll_schedule_repository.resolve_for_date(date) {
                let key = (schedule.payroll_year.clone(), schedule.cycle_number);
                let (paid, observed) = payslip_cycles.entry(key).or_insert_with(|| (
                    super::payslip_hours::paid_hours(app, db, record.personal_assistant_id, &schedule), Some(0i64),
                ));
                if !matches!(paid, super::payslip_hours::Evidence::Missing) {
                    *observed = observed.and_then(|sum| {
                        let payable = crate::pay_rate_allocation::payable_minutes_on(
                            e.minutes, date, &app.context.config.payroll,
                        ).ok()?;
                        sum.checked_add(payable)
                    });
                    continue;
                }
            }
        }
        let Some(previous) = previous else {
            if date < start && unmapped_history {
                continue;
            }
            if date >= start && unmapped_history && consumed_elsewhere(app, db, record, e)? {
                continue;
            }
            plan.work.push(e.clone());
            continue;
        };
        let prior = &previous.record;
        let fingerprint = e.fingerprint();
        if previous.ambiguous_dates {
            let notice = "Accepted historical payroll dates conflict. Affected hours are held.";
            if !plan.notices.iter().any(|existing| existing == notice) {
                plan.notices.push(notice.into());
            }
        } else if previous.stage == Stage::Indeterminate {
            plan.notices.push(format!(
                "{key}: historical delivery is indeterminate; evidence held"
            ));
        } else if previous.version.is_some() || previous.has_weekly_baseline(date) {
            if unresolved_disposition(db, prior.id, e)? {
                let notice = "An earlier payment decision has no verified weekly allocation. The affected reconciliation is held.";
                if !plan.notices.iter().any(|text| text == notice) {
                    plan.notices.push(notice.into());
                }
            }
            // Weekly evidence is accounted for only by the weekly ledger.
        } else if previous.stage == Stage::Submitted {
            plan.notices.push(format!("{key}: original timesheet was sent; amend the original preparation and submit the replacement to use corrected hours"));
        } else if previous.stage == Stage::Settled {
            let unpaid = lifecycle::has_decision(db, prior.id, "unpaid", &fingerprint)?;
            if previous.submission.is_some() && unresolved_disposition(db, prior.id, e)? {
                let notice = "An earlier payment decision has no verified weekly allocation. The affected reconciliation is held.";
                if !plan.notices.iter().any(|text| text == notice) {
                    plan.notices.push(notice.into());
                }
            }
            let exact = lifecycle::has_exact_intervals(&previous.items);
            if exact && crate::shift_changes::prospective(db, &e.source, e.id)? && !unpaid {
                plan.notices.push(format!("{key}: new historical evidence requires reviewed Carry correction forward in its original payroll preparation"));
            } else if exact || !lifecycle::has_decision(db, prior.id, "already_paid", &fingerprint)? {
                if exact || unpaid {
                    plan.work.push(e.clone());
                } else if !historical_dismissed(db, prior.id, e)? {
                    let mut uses_shared_balance = false;
                    if let Some(sid) = previous.submission {
                        let week = (date - previous.start).num_days() / 7 + 1;
                        let balance = opaque_week_key(sid, week);
                        let has_shared_approval: bool = db.query_row(
                            "SELECT EXISTS(SELECT 1 FROM payroll_corrections
                             WHERE origin_payroll_timesheet_id=?1 AND submission_id=?2
                               AND evidence_key LIKE ?3)",
                            params![prior.id, sid, format!("{balance}|%|eligible-v1")],
                            |row| row.get(0),
                        )?;
                        if has_shared_approval {
                            uses_shared_balance = true;
                            let change = match weekly_reviews.entry(prior.id) {
                                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                                std::collections::btree_map::Entry::Vacant(entry) => entry.insert(
                                    changes_with_history(app, db, prior, pre, &history)?,
                                ),
                            };
                            let residual = change.components.iter().find(|c| c.key == balance);
                            if change.blocked || residual.is_some_and(|c| c.minutes < 0) {
                                let notice = "A historical weekly balance requires review in the original payroll.";
                                if !plan.notices.iter().any(|text| text == notice) {
                                    plan.notices.push(notice.into());
                                }
                            }
                            if change.blocked || !residual.is_some_and(|c| {
                                c.minutes > 0 && c.members.iter().any(|member| member == e)
                            }) {
                                continue;
                            }
                        }
                    }
                    if !uses_shared_balance
                        && covered_by_opaque_week(app, db, previous, date, &pre.eligible)?
                    {
                        continue;
                    }
                    plan.historical_reviews.push(HistoricalReview {
                        record: prior.clone(),
                        target: record.clone(),
                        submission: previous.submission,
                        evidence: e.clone(),
                    });
                }
            }
        }
    }
    for ((year, cycle), (paid, observed)) in payslip_cycles {
        use super::payslip_hours::Evidence;
        let message = match paid {
            Evidence::PaidMinutes(paid) => {
                let actual = observed.map_or_else(|| "unverified actual hours".to_string(),
                    |minutes| format!("{:.2} hours in currently unmatched actual records", minutes as f64 / 60.0));
                format!("Historical payslip for {year}, cycle {cycle}: {:.2} paid working hours and {actual}. The payslip supplies a cycle total. No weekly adjustment was inferred.", paid as f64 / 60.0)
            },
            Evidence::Unreadable => format!(
                "Historical payslip for {year}, cycle {cycle}: paid working hours could not be verified. Those historical hours are excluded from current preparation.",
            ),
            Evidence::Missing => continue,
        };
        plan.notices.push(message);
    }
    if !plan.overlap {
        let overlaps = history
            .iter()
            .filter(|entry| history.iter().any(|other| entry.overlaps(other)))
            .map(|entry| entry.record.id)
            .collect::<HashSet<_>>();
        if !overlaps.is_empty() {
            let mut statement = db.prepare(
                "SELECT id,origin_payroll_timesheet_id,minutes FROM payroll_corrections WHERE personal_assistant_id=?1",
            )?;
            for row in statement.query_map([record.personal_assistant_id], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })? {
                let (id, origin, minutes) = row?;
                if overlaps.contains(&origin)
                    && origin != record.id
                    && minutes != lifecycle::submitted_correction_minutes(db, id, Some(record.id))?
                {
                    plan.overlap = true;
                    break;
                }
            }
        }
    }
    if plan.overlap {
        plan.notices.push(OVERLAP.into());
    }
    Ok(plan)
}

pub(super) struct ReceivingWeekReview {
    pub origin: PayrollTimesheet,
    pub comparison: WeeklyComparison,
    pub signature: String,
    pub applied: i64,
    pub eligible: i64,
    pub pending: bool,
    pub held: bool,
    pub confirmed_zero: bool,
    pub requires_complete: bool,
}

impl ReceivingWeekReview {
    pub(super) fn approve(&self, app: &Application, complete: bool) -> Result<()> {
        carry_selected(app, &self.origin, &self.signature, complete, Some(&self.comparison.key))
    }
}

/// Read the same accepted comparisons and approval records used by allocation.
pub(super) fn receiving_week_reviews(
    app: &Application,
    target: &PayrollTimesheet,
    pre: &Preflight,
) -> Result<Vec<ReceivingWeekReview>> {
    let db = open(app)?;
    let (start, _) = period(app, target)?;
    let history = historical_periods(app, &db, target.personal_assistant_id)?;
    let eligible = outstanding(app, target)?;
    let mut reviews = Vec::new();
    for origin in history.iter().filter(|entry| {
        entry.end < start && matches!(entry.stage, Stage::Submitted | Stage::Settled)
    }) {
        if unresolved_in_period(pre, target.personal_assistant_id, origin.start, origin.end, &origin.items) {
            continue;
        }
        let change = changes_with_history(app, &db, &origin.record, pre, &history)?;
        let mut comparisons = change.weekly;
        // Retained dated work still uses the existing per-item calculation.
        // Present its approval here as well when the historical engine emits it.
        for component in change.components.iter().filter(|component| component.source.is_some()) {
            let Some(date) = component.date.as_deref().and_then(crate::models::parse_employment_date) else {
                continue;
            };
            if !origin.contains(date) {
                continue;
            }
            let source = format!("{}:{}", component.source.as_deref().unwrap_or_default(),
                                 component.source_id.unwrap_or_default());
            let submitted = origin.items.iter().find(|item| lifecycle::item_key(item).as_deref() == Some(&source))
                .map_or(0, |item| item.worked_minutes);
            let prior = net_corrections(&db, origin.record.id, &component.key)?;
            let actual = submitted + prior + component.minutes;
            let observed = pre.eligible.iter().any(|entry| entry.key() == source && entry.minutes > 0);
            let week = origin.start + chrono::Duration::weeks((date - origin.start).num_days() / 7);
            let mut comparison = WeeklyComparison::new(
                component.key.clone(), week, submitted, actual, observed, component.minutes, false,
            );
            comparison.work_date = Some(date);
            comparisons.push(comparison);
        }
        for comparison in comparisons {
            let mut applied = 0;
            let mut included = 0;
            let mut recorded = 0;
            let mut confirmed_zero = false;
            let mut corrections = db.prepare(
                "SELECT c.id,c.evidence_key,c.minutes,
                        EXISTS(SELECT 1 FROM payroll_reconciliation_decisions d
                               WHERE d.payroll_timesheet_id=c.origin_payroll_timesheet_id
                                 AND d.kind='complete_actuals'
                                 AND (d.evidence_key=substr(c.evidence_key,instr(c.evidence_key,'|')+1,64)
                                      OR d.evidence_key=substr(c.evidence_key,instr(c.evidence_key,'|')+1,64)||':'||substr(c.evidence_key,1,instr(c.evidence_key,'|')-1))),
                        EXISTS(SELECT 1 FROM payroll_correction_evidence e WHERE e.correction_id=c.id)
                 FROM payroll_corrections c WHERE c.origin_payroll_timesheet_id=?1",
            )?;
            for row in corrections.query_map([origin.record.id], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?,
                    row.get::<_, bool>(3)?, row.get::<_, bool>(4)?))
            })? {
                let (id, key, minutes, complete, has_members) = row?;
                if comparison.includes(&key) {
                    recorded += minutes;
                    applied += lifecycle::submitted_correction_minutes(&db, id, Some(target.id))?;
                    included += eligible.iter().find(|c| c.id == id).map_or(0, |c| c.minutes);
                    confirmed_zero |= comparison.actual.is_none() && minutes < 0 && complete && !has_members;
                }
            }
            let pending = change.components.iter().any(|c| c.key == comparison.key);
            if !pending && recorded == 0 {
                continue;
            }
            let requires_complete = change.components.iter().any(|c| c.key == comparison.key && c.aggregate && c.minutes < 0);
            reviews.push(ReceivingWeekReview {
                origin: origin.record.clone(),
                signature: change.signature.clone(),
                held: recorded != applied && included != recorded - applied,
                comparison,
                applied,
                eligible: included,
                pending,
                confirmed_zero,
                requires_complete,
            });
        }
    }
    reviews.sort_by_key(|review| review.comparison.start);
    Ok(reviews)
}

#[derive(Clone, Debug)]
pub struct CorrectionApplication {
    pub id: i64,
    pub minutes: i64,
    pub date: Option<String>,
    pub rate_id: Option<i64>,
    pub rate_date: Option<String>,
    pub rate: Option<f64>,
    pub reason: String,
    pub public_holiday: bool,
}
pub fn outstanding(
    app: &Application,
    record: &PayrollTimesheet,
) -> Result<Vec<CorrectionApplication>> {
    let db = open(app)?;
    let rows=db.prepare("SELECT id,minutes,work_date,pay_rate_id,pay_rate_effective_date,total_hourly_rate,reason FROM payroll_corrections WHERE personal_assistant_id=?1 AND origin_payroll_timesheet_id<>?2 ORDER BY created_at,id")?.query_map(params![record.personal_assistant_id,record.id],|r|Ok(CorrectionApplication{id:r.get(0)?,minutes:r.get(1)?,date:r.get(2)?,rate_id:r.get(3)?,rate_date:r.get(4)?,rate:r.get(5)?,reason:r.get(6)?,public_holiday:false}))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let (target_start, _) = period(app, record)?;
    let history = historical_periods(app, &db, record.personal_assistant_id)?;
    let mut holiday_preflight = None;
    let mut current = Vec::new();
    for mut correction in rows {
        let (origin, key): (i64, String) = db.query_row(
            "SELECT origin_payroll_timesheet_id,evidence_key FROM payroll_corrections WHERE id=?1",
            [correction.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if !correction_origin_accepted(&db, origin, &key)? {
            continue;
        }
        let baseline = history.iter().find(|entry| entry.record.id == origin);
        let origin_is_prior = if let Some(entry) = baseline {
            !entry.ambiguous_dates && entry.end < target_start
                && !history.iter().any(|other| entry.overlaps(other))
        } else if key.starts_with("submission:") || key.starts_with("version:")
            || estimate_binding(&key).is_some()
        {
            false
        } else {
            // Old standalone ledger entries may predate retained submissions.
            // Keep their existing balances only when their own dated period is clear.
            let legacy = app.payroll_timesheet_repository
                .get_all_for_personal_assistant(record.personal_assistant_id)?
                .into_iter().find(|row| row.id == origin);
            if let Some(row) = legacy {
                lifecycle::latest(&db, row.id)?.is_none()
                    && lifecycle::stage(&db, &row)? == Stage::Editable
                    && period(app, &row).is_ok_and(|(start, end)| {
                        end < target_start && !history.iter().any(|prior| prior.start <= end && start <= prior.end)
                    })
            } else { false }
        };
        if !origin_is_prior {
            continue;
        }
        if correction.date.as_deref()
            .and_then(crate::models::parse_employment_date)
            .is_some_and(|date| date >= target_start)
        {
            continue;
        }
        let version = baseline.and_then(|entry| entry.version.as_ref());
        correction.public_holiday = holiday::is_holiday_key(&key);
        if correction.public_holiday {
            let Some(origin) = baseline else { continue };
            let total_paid = lifecycle::submitted_correction_minutes(&db, correction.id, None)?;
            let elsewhere = lifecycle::submitted_correction_minutes(&db, correction.id, Some(record.id))?;
            if total_paid != elsewhere {
                correction.minutes = total_paid - elsewhere;
                current.push(correction);
                continue;
            }
            if holiday_preflight.is_none() {
                let raw = load_for_pa(&db, record.personal_assistant_id)?;
                holiday_preflight = Some(preflight_for_pa(&db, &raw, record.personal_assistant_id)?);
            }
            if !holiday::correction_is_current(app, &db, origin, record, &key, holiday_preflight.as_ref().unwrap())? {
                continue;
            }
        } else if let Some((week, estimated)) = estimate_binding(&key) {
            if baseline.and_then(|entry| entry.weekly_baselines.get(&week)) != Some(&estimated)
                || correction.date.as_deref().is_some_and(|date| {
                    crate::models::parse_employment_date(date)
                        .is_some_and(|date| date + chrono::Duration::days(6) >= target_start)
                })
            {
                continue;
            }
        } else if let Some(version) = &version {
            if !key.starts_with(&format!("version:{}:", version.document))
                || (correction.minutes < 0
                    && previous_week_correction(&key).is_some_and(|(week, _)| {
                        baseline.is_some_and(|entry| entry.weekly_baselines.contains_key(&week))
                    }))
            {
                continue;
            }
        }
        if crate::timesheet_delivery::correction_reserved(&db, record.id, correction.id)? {
            continue;
        }
        correction.minutes -= lifecycle::submitted_correction_minutes(&db, correction.id, Some(record.id))?;
        current.push(correction);
    }
    if !current.is_empty() {
        let unresolved = disputed_weekly_allocations(app, &db, record, &history)?;
        current.retain(|correction| !unresolved.contains(&correction.id));
    }
    let mut rows = current;
    rows.retain(|c| c.minutes != 0);
    Ok(rows)
}
fn disputed_weekly_allocations(
    app: &Application,
    db: &Connection,
    target: &PayrollTimesheet,
    history: &[HistoricalPeriod],
) -> Result<HashSet<i64>> {
    let (start, _) = period(app, target)?;
    let raw = load_for_pa(db, target.personal_assistant_id)?;
    let pre = preflight_for_pa(db, &raw, target.personal_assistant_id)?;
    let mut held = HashSet::new();
    for origin in history.iter().filter(|entry| entry.end < start && entry.record.id != target.id) {
        let held_reviews = origin.holiday_category_reviews(&pre.eligible);
        let held_weeks: HashSet<_> = held_reviews.iter()
            .filter(|review| review.confirmed.is_none() && !review.evidence.is_empty())
            .map(|review| (review.date - origin.start).num_days() / 7 + 1)
            .collect();
        let mut statement = db.prepare(
            "SELECT id,evidence_key,minutes,work_date FROM payroll_corrections WHERE origin_payroll_timesheet_id=?1",
        )?;
        let mut pending = Vec::new();
        for row in statement.query_map([origin.record.id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?))
        })? {
            let (id, key, minutes, date) = row?;
            let weekly = estimate_binding(&key).map(|(week, _)| week)
                .or_else(|| previous_week_correction(&key).map(|(week, _)| week));
            if holiday::is_holiday_key(&key) {
                if lifecycle::submitted_correction_minutes(db, id, Some(target.id))?
                    == lifecycle::submitted_correction_minutes(db, id, None)?
                    && !holiday::correction_is_current(app, db, origin, target, &key, &pre)?
                {
                    held.insert(id);
                }
                continue;
            }
            let category_held = weekly.map_or_else(
                || date.as_deref().and_then(crate::models::parse_employment_date)
                    .is_some_and(|date| held_reviews.iter().any(|review| review.date == date && review.confirmed.is_none() && !review.evidence.is_empty())),
                |week| held_weeks.contains(&week),
            );
            if category_held && minutes != lifecycle::submitted_correction_minutes(db, id, None)? {
                held.insert(id);
                continue;
            }
            if (estimate_binding(&key).is_some() || previous_week_correction(&key).is_some())
                && correction_origin_accepted(db, origin.record.id, &key)?
            {
                let remaining = minutes - lifecycle::submitted_correction_minutes(db, id, None)?;
                if remaining != 0 {
                    pending.push((id, key, remaining));
                }
            }
        }
        if pending.is_empty() {
            continue;
        }
        if unresolved_in_period(&pre, target.personal_assistant_id, origin.start, origin.end, &origin.items) {
            held.extend(pending.iter().map(|(id, _, _)| *id));
            continue;
        }
        let change = changes_with_history(app, db, &origin.record, &pre, history)?;
        // A nonempty verified comparison can contradict a prior provisional
        // balance. Missing or zero-duration evidence still needs explicit
        // completeness confirmation under the existing accounting policy.
        for comparison in change.weekly.iter().filter(|week| week.residual != 0 && week.actual.is_some()) {
            let matching = || pending.iter().filter(|(_, key, _)| comparison.includes(key));
            let unapplied: i64 = matching().map(|(_, _, minutes)| minutes).sum();
            if unapplied != 0 && unapplied.signum() != comparison.residual.signum() {
                held.extend(matching().map(|(id, _, _)| *id));
            }
        }
    }
    Ok(held)
}

pub(crate) fn verify_receiving_allocations(
    app: &Application,
    db: &Connection,
    target: &PayrollTimesheet,
) -> Result<()> {
    let allocated = db.prepare(
        "SELECT correction_id FROM payroll_correction_applications WHERE payroll_timesheet_id=?1",
    )?.query_map([target.id], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    if !allocated.is_empty() {
        let history = historical_periods(app, db, target.personal_assistant_id)?;
        if !allocated.is_disjoint(&disputed_weekly_allocations(app, db, target, &history)?) {
            return Err("An allocated historical correction requires reassessment; review and regenerate before sending".into());
        }
    }
    Ok(())
}

pub fn calculate(
    app: &Application,
    record: &PayrollTimesheet,
    weeks: &[NaiveDate; 4],
    legacy: Option<&crate::pay_rate_allocation::PreviousCycleContext>,
) -> Result<crate::pay_rate_allocation::ReconciledPayrollHours> {
    let db = open(app)?;
    if lifecycle::stage(&db, record)? != Stage::Editable {
        return Err(
            "Submitted, settled or uncertain payroll is protected from recalculation".into(),
        );
    }
    sync_settled_corrections(app, record.personal_assistant_id)?;
    let plan = plan(app, record)?;
    calculate_prepared(app, record, weeks, legacy, &plan)
}

/// Generation deliberately recalculates submitted payroll from current source data.
pub fn calculate_for_generation(
    app: &Application,
    record: &PayrollTimesheet,
    weeks: &[NaiveDate; 4],
    legacy: Option<&crate::pay_rate_allocation::PreviousCycleContext>,
) -> Result<crate::pay_rate_allocation::ReconciledPayrollHours> {
    if crate::timesheet_amendments::saved(&*open(app)?,record.id)? {
        lifecycle::ensure_generatable(&*open(app)?,record.id)?;
        verify_receiving_allocations(app, &*open(app)?, record)?;
        return crate::timesheet_amendments::hours(app,record);
    }
    if let Some(draft) = super::manual_preparation::latest(&*open(app)?, record.id)? {
        return super::manual_preparation::generate(app, record, weeks, &draft);
    }
    if let Some(hours) = crate::sickness_service::historical_hours(&*open(app)?, record.id)? {
        lifecycle::ensure_generatable(&*open(app)?, record.id)?;
        return Ok(hours);
    }
    if lifecycle::stage(&*open(app)?, record)? == Stage::Editable {
        return calculate(app, record, weeks, legacy);
    }
    lifecycle::ensure_generatable(&*open(app)?, record.id)?;
    sync_settled_corrections(app, record.personal_assistant_id)?;
    let plan = plan(app, record)?;
    calculate_plan(app, record, weeks, legacy, &plan)
}

// Used only immediately after refresh_record in preparation loading. The plan
// includes the full duplicate and historical safety checks, after settlement sync.
pub(crate) fn calculate_prepared(
    app: &Application,
    record: &PayrollTimesheet,
    weeks: &[NaiveDate; 4],
    legacy: Option<&crate::pay_rate_allocation::PreviousCycleContext>,
    plan: &Plan,
) -> Result<crate::pay_rate_allocation::ReconciledPayrollHours> {
    let db = open(app)?;
    if lifecycle::stage(&db, record)? != Stage::Editable {
        return Err(
            "Submitted, settled or uncertain payroll is protected from recalculation".into(),
        );
    }
    calculate_plan(app, record, weeks, legacy, plan)
}

fn calculate_plan(
    app: &Application,
    record: &PayrollTimesheet,
    weeks: &[NaiveDate; 4],
    legacy: Option<&crate::pay_rate_allocation::PreviousCycleContext>,
    plan: &Plan,
) -> Result<crate::pay_rate_allocation::ReconciledPayrollHours> {
    let db = open(app)?;
    // Preserve the established opaque historical-backfill path, not its old
    // previous-cycle-only membership scan. Dated late work is selected above.
    let empty: Vec<crate::models::TimesheetEntry> = Vec::new();
    let adjustments = app.payroll_worked_item_repository.get_manual_adjustments(record.id)?;
    let historical_backfill = adjustments
        .iter()
        .any(|a| {
            crate::historical_adjustment_compatibility::is_historical_adjustment_reason(
                a.reason.as_deref(),
            )
        });
    let legacy = if historical_backfill { legacy } else { None };
    let mut result = crate::pay_rate_allocation::reconcile_payroll_hours(
        &app.pay_rate_repository,
        &app.payroll_worked_item_repository,
        &empty,
        record.personal_assistant_id,
        record.id,
        weeks,
        legacy,
    )?;
    for e in &plan.work {
        let date = e.date()?;
        let late = date < weeks[0];
        let index = if late {
            0
        } else {
            ((date - weeks[0]).num_days() / 7) as usize
        };
        crate::pay_rate_allocation::add_evidence(
            &app.pay_rate_repository,
            &mut result,
            e,
            index,
            late,
            &app.context.config.payroll,
        )?;
    }
    for adjustment in &adjustments {
        if let Some((label, minutes)) = manual_target(adjustment.reason.as_deref()) {
            let index = (adjustment.week_number - 1) as usize;
            crate::pay_rate_allocation::apply_manual_target(
                &app.pay_rate_repository, &mut result, record.personal_assistant_id,
                weeks[index], index, minutes, label,
            )?;
        }
    }
    let corrections = outstanding(app, record)?;
    let applications = apply_balances(&mut result, &corrections)?;
    reserve_applications(&db, record.id, applications)?;
    Ok(result)
}

pub(super) fn apply_balances(
    result: &mut crate::pay_rate_allocation::ReconciledPayrollHours,
    corrections: &[CorrectionApplication],
) -> Result<Vec<(i64, i64)>> {
    let credits = corrections.iter().filter(|correction| !correction.public_holiday && correction.minutes > 0);
    let deductions = corrections.iter().filter(|correction| !correction.public_holiday && correction.minutes < 0);
    // Preserve preparations where credits cover a signed manual edit. Only
    // then allow approved deductions to take Week 1 below zero.
    let week_one_with_credits = credits.clone()
        .try_fold(result.week_totals_minutes[0], |total, correction| {
            total.checked_add(correction.minutes)
        })
        .ok_or("Worked hours overflow")?;
    if week_one_with_credits < 0 || result.week_totals_minutes[1..].iter().any(|minutes| *minutes < 0) {
        return Err("Negative underlying worked hours require review".into());
    }
    let mut applications = Vec::new();
    for correction in credits.chain(deductions) {
        let minutes = correction.minutes;
        result.week_totals_minutes[0] = result.week_totals_minutes[0]
            .checked_add(minutes)
            .ok_or("Worked hours overflow")?;
        result.previous_cycle_minutes = result.previous_cycle_minutes
            .checked_add(minutes)
            .ok_or("Previous-cycle hours overflow")?;
        applications.push((correction.id, minutes));
        result.snapshot_items.push(WorkedItemSnapshot {
            week_number: 1,
            source_type: "carry_correction".into(),
            timesheet_id: None,
            direct_shift_id: None,
            source_evidence: None,
            work_date: correction.date.clone(),
            worked_minutes: minutes,
            pay_rate_id: correction.rate_id,
            pay_rate_effective_date: correction.rate_date.clone(),
            total_hourly_rate: correction.rate,
            reason: Some(format!("Correction {}: {}", correction.id, correction.reason)),
        });
        result.weeks[0].push(crate::pay_rate_allocation::PayRatePortion {
            worked_minutes: minutes,
            total_hourly_rate: correction.rate,
            effective_date: correction.date.as_deref().and_then(crate::models::parse_employment_date),
            rate_id: correction.rate_id,
            is_previous_cycle: true,
            is_opaque_legacy: correction.rate.is_none(),
        });
    }
    for correction in corrections.iter().filter(|correction| correction.public_holiday) {
        applications.push((correction.id, correction.minutes));
    }
    Ok(applications)
}

/// Signed Week 1 holiday applications retain the actual historical dates for audit.
pub(crate) fn public_holiday_applications(db: &Connection, record: i64) -> Result<Vec<(NaiveDate, i64)>> {
    let mut query = db.prepare(
        "SELECT c.work_date,a.minutes FROM payroll_correction_applications a
         JOIN payroll_corrections c ON c.id=a.correction_id
         WHERE a.payroll_timesheet_id=?1 AND c.evidence_key LIKE 'public-holiday:%'
         ORDER BY c.work_date,c.id",
    )?;
    let rows = query.query_map([record], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    rows.map(|row| {
        let (date, minutes) = row?;
        Ok((date.parse()?, minutes))
    }).collect()
}

pub(super) fn reserve_applications(
    db: &Connection,
    record: i64,
    applications: Vec<(i64, i64)>,
) -> Result<()> {
    // Reservations are candidates, not consumption. Submitted applications are
    // copied into immutable history only after successful production send.
    let tx = db.unchecked_transaction()?;
    let existing=tx.prepare("SELECT correction_id,minutes FROM payroll_correction_applications WHERE payroll_timesheet_id=?1 ORDER BY correction_id")?.query_map([record],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let mut ordered = applications;
    ordered.sort();
    if existing != ordered {
        tx.execute(
            "DELETE FROM payroll_correction_applications WHERE payroll_timesheet_id=?1",
            [record],
        )?;
        for (id, minutes) in ordered {
            tx.execute(
                "INSERT INTO payroll_correction_applications VALUES (?1,?2,?3)",
                params![record, id, minutes],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// A concrete audited change to settled source evidence is its own authority.
/// A closed estimate week can generate an automatic credit from observed work.
/// A deduction requires confirmation of complete actuals.
pub fn sync_settled_corrections(app: &Application, pa: i64) -> Result<()> {
    let db = open(app)?;
    // Resolve periods and post differences under one writer transaction.
    let tx = rusqlite::Transaction::new_unchecked(&db, rusqlite::TransactionBehavior::Immediate)?;
    let history = historical_periods(app, &tx, pa)?;
    let candidates = history
        .iter()
        .filter(|entry| {
            !entry.ambiguous_dates
                && (!entry.items.is_empty() || !entry.weekly_baselines.is_empty())
                && (entry.stage == Stage::Settled
                    || (entry.stage == Stage::Submitted
                        && entry.submission.is_some()
                        && (entry.version.is_some()
                            || !entry.weekly_baselines.is_empty())))
                && !history.iter().any(|other| entry.overlaps(other))
        })
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Ok(());
    }
    let all = load_for_pa(&tx, pa)?;
    let pre = preflight_for_pa(&tx, &all, pa)?;
    for entry in candidates {
        if unresolved_in_period(&pre, pa, entry.start, entry.end, &entry.items) {
            continue;
        }
        let record = &entry.record;
        let authority = &entry.version;
        let old = &entry.items;
        let submission = entry.submission;
        let stage = entry.stage;
        let changes = changes_with_history(app, &tx, record, &pre, &history)?;
        let exact = lifecycle::has_exact_intervals(old);
        for c in &changes.components {
            if estimate_binding(&c.key).is_some() {
                if (submission.is_some() || authority.is_some()) && c.minutes > 0 {
                    insert_component(&tx, record, submission, None, c, &changes.signature)?;
                    archive_weekly_evidence(&tx, c, tx.last_insert_rowid())?;
                }
                continue;
            }
            if c.aggregate || (stage == Stage::Submitted && authority.is_none()) {
                continue;
            }
            let known_edit = c
                .source
                .as_ref()
                .zip(c.source_id)
                .is_some_and(|(source, id)| {
                    old.iter().any(|i| {
                        lifecycle::item_key(i).as_deref() == Some(&format!("{source}:{id}"))
                            && all
                                .iter()
                                .find(|e| e.source == *source && e.id == id)
                                .is_some_and(|e| e.deleted || e.minutes != i.worked_minutes)
                    })
                });
            // Stage 4 approvals concern source changes only. Financial carry-forward
            // still requires the existing explicit historical reconciliation action.
            let prospective = match (&c.source, c.source_id) {
                (Some(source), Some(id)) => crate::shift_changes::prospective(&tx, source, id)?,
                _ => false,
            };
            if (exact || known_edit || authority.is_some()) && !prospective {
                insert_component(&tx, record, submission, None, c, &changes.signature)?;
                if c.source.is_some() {
                    archive_source_correction(&tx, tx.last_insert_rowid(), c, &pre.eligible)?;
                } else {
                    archive_weekly_evidence(&tx, c, tx.last_insert_rowid())?;
                }
            }
        }
    }
    tx.commit()?;
    Ok(())
}

pub fn historical_save_notice(
    app: &Application,
    pa: i64,
    date: NaiveDate,
) -> Result<Option<String>> {
    let db = open(app)?;
    let history = historical_periods(app, &db, pa)?;
    let mut matches = history.iter().filter(|entry| entry.contains(date));
    if let Some(entry) = matches.next() {
        if matches.next().is_some() || history.iter().any(|other| entry.overlaps(other)) {
            return Ok(Some(OVERLAP.into()));
        }
        if entry.stage == Stage::Settled {
            if entry.version.is_some() {
                return Ok(Some("Actual hours saved. Subsequent payroll reconciles against the latest corrected timesheet; the historical submission does not lock new hours.".into()));
            }
            return Ok(Some("This shift belongs to a payroll period whose payslip has already been sent. Review it against paid evidence in the original Payroll Timesheet Preparation and explicitly approve any correction to carry forward. Settled payroll remains unchanged.".into()));
        }
    }
    Ok(None)
}
