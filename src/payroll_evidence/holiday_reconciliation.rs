//! Date-level classifications and signed applications in the shared correction ledger.
use super::*;

const PREFIX: &str = "public-holiday:";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Classification {
    date: String,
    signature: String,
    selected: Vec<String>,
    actual_minutes: i64,
    submitted_minutes: i64,
    previously_applied_minutes: i64,
    receiving_start: String,
}

#[derive(Clone)]
pub(crate) struct HolidayCategoryReview {
    pub origin: i64,
    pub date: NaiveDate,
    pub submitted_hours: f64,
    pub observed_minutes: i64,
    pub evidence: Vec<WorkEvidence>,
    pub confirmed: Option<i64>,
    pub signature: String,
    pub selected: Vec<String>,
}

pub(super) fn decisions(
    db: &Connection,
    origin: i64,
    submission: Option<i64>,
) -> Result<BTreeMap<NaiveDate, (i64, Classification)>> {
    let mut decisions = BTreeMap::new();
    let mut query = db.prepare(
        "SELECT id,evidence FROM payroll_reconciliation_decisions
         WHERE payroll_timesheet_id=?1 AND submission_id=?2 AND kind='complete_actuals'
         AND evidence_key LIKE 'public-holiday:%' ORDER BY id",
    )?;
    for row in query.query_map(params![origin, submission], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })? {
        let (id, raw) = row?;
        let review: Classification = toml::from_str(&raw)?;
        decisions.insert(review.date.parse()?, (id, review));
    }
    Ok(decisions)
}

impl HistoricalPeriod {
    fn holiday_candidates<'a>(
        &self,
        date: NaiveDate,
        evidence: &'a [WorkEvidence],
    ) -> Vec<&'a WorkEvidence> {
        evidence
            .iter()
            .filter(|entry| {
                entry.pa == self.record.personal_assistant_id
                    // A calendar suggestion prompts review of imports. Direct
                    // clocked work needs a dated entry in the accepted baseline.
                    && (entry.source == "imported" || self.dated_holidays.contains(&date))
                    && entry.date().ok() == Some(date)
                    && !self.items.iter().any(|item| {
                        lifecycle::item_key(item).as_deref() == Some(entry.key().as_str())
                            && item
                                .source_evidence
                                .as_deref()
                                .and_then(|raw| toml::from_str::<WorkEvidence>(raw).ok())
                                .is_some_and(|saved| saved.fingerprint() == entry.fingerprint())
                    })
            })
            .collect()
    }

    fn holiday_signature(&self, date: NaiveDate, evidence: &[&WorkEvidence]) -> String {
        let mut fingerprints = evidence
            .iter()
            .map(|entry| entry.fingerprint())
            .collect::<Vec<_>>();
        fingerprints.sort();
        hash(&format!(
            "{:?}:{date}:{}:{fingerprints:?}",
            self.submission, self.accepted_holidays[&date]
        ))
    }

    pub(super) fn current_holiday_decision(
        &self,
        date: NaiveDate,
        evidence: &[WorkEvidence],
    ) -> Option<&(i64, Classification)> {
        if !self.accepted_holidays.contains_key(&date) {
            return None;
        }
        self.holiday_decisions.get(&date).filter(|(_, decision)| {
            decision.signature
                == self.holiday_signature(date, &self.holiday_candidates(date, evidence))
        })
    }

    pub(super) fn holiday_category_reviews(
        &self,
        evidence: &[WorkEvidence],
    ) -> Vec<HolidayCategoryReview> {
        self.accepted_holidays
            .iter()
            .filter_map(|(&date, &submitted_hours)| {
                let candidates = self.holiday_candidates(date, evidence);
                let prior = self.holiday_decisions.get(&date);
                if submitted_hours == 0.0 && candidates.is_empty() && prior.is_none() {
                    return None;
                }
                Some(HolidayCategoryReview {
                    origin: self.record.id,
                    date,
                    submitted_hours,
                    observed_minutes: candidates.iter().map(|entry| entry.minutes).sum(),
                    confirmed: self
                        .current_holiday_decision(date, evidence)
                        .map(|(_, decision)| decision.actual_minutes),
                    signature: self.holiday_signature(date, &candidates),
                    selected: self
                        .current_holiday_decision(date, evidence)
                        .map_or_else(Vec::new, |(_, decision)| decision.selected.clone()),
                    evidence: candidates.into_iter().cloned().collect(),
                })
            })
            .collect()
    }

    pub(super) fn excludes_holiday_work(
        &self,
        entry: &WorkEvidence,
        evidence: &[WorkEvidence],
    ) -> bool {
        let Ok(date) = entry.date() else { return false };
        if !self.accepted_holidays.contains_key(&date) || entry.minutes <= 0 {
            return false;
        }
        if let Some((_, decision)) = self.current_holiday_decision(date, evidence) {
            return decision.selected.contains(&entry.key());
        }
        self.holiday_candidates(date, std::slice::from_ref(entry))
            .len()
            == 1
    }

    pub(super) fn category_held_weeks(&self, evidence: &[WorkEvidence]) -> HashSet<i64> {
        self.holiday_category_reviews(evidence)
            .into_iter()
            .filter(|review| review.confirmed.is_none() && !review.evidence.is_empty())
            .map(|review| (review.date - self.start).num_days() / 7 + 1)
            .collect()
    }
}

pub(crate) fn confirm(
    app: &Application,
    target: &PayrollTimesheet,
    review: &HolidayCategoryReview,
    selected: &HashSet<String>,
) -> Result<()> {
    let db = open(app)?;
    let _delivery_lock = crate::timesheet_delivery::production_lock(&db)?;
    let tx = rusqlite::Transaction::new_unchecked(&db, rusqlite::TransactionBehavior::Immediate)?;
    if lifecycle::stage(&tx, target)? != Stage::Editable
        || lifecycle::latest(&tx, target.id)?.is_some()
    {
        return Err(
            "Open an unsubmitted receiving payroll period to review historical holiday work".into(),
        );
    }
    let (start, _) = period(app, target)?;
    let pa = target.personal_assistant_id;
    let history = historical_periods(app, &tx, pa)?;
    let origin = history
        .iter()
        .find(|origin| {
            origin.record.id == review.origin
                && origin.end < start
                && !origin.ambiguous_dates
                && matches!(origin.stage, Stage::Submitted | Stage::Settled)
                && !history.iter().any(|other| origin.overlaps(other))
        })
        .ok_or("The accepted holiday baseline changed. Reopen payroll preparation")?;
    let raw = load_for_pa(&tx, pa)?;
    let pre = preflight_for_pa(&tx, &raw, pa)?;
    if unresolved_in_period(&pre, pa, review.date, review.date, &[]) {
        return Err(
            "Resolve possible duplicate work on this date before confirming holiday actuals".into(),
        );
    }
    let current = origin
        .holiday_category_reviews(&pre.eligible)
        .into_iter()
        .find(|row| row.date == review.date && row.signature == review.signature)
        .ok_or("Holiday evidence changed. Reopen payroll preparation")?;
    let key = format!("{PREFIX}{}", review.date);
    let mut corrections = tx.prepare(
        "SELECT id FROM payroll_corrections WHERE origin_payroll_timesheet_id=?1 AND evidence_key LIKE ?2",
    )?;
    let ids = corrections
        .query_map(params![origin.record.id, format!("{key}|%")], |row| {
            row.get::<_, i64>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(corrections);
    let mut paid = 0i64;
    for id in ids {
        if crate::timesheet_delivery::correction_reserved(&tx, -1, id)? {
            return Err(
                "Resolve uncertain delivery of this holiday adjustment before revising it".into(),
            );
        }
        paid = paid
            .checked_add(lifecycle::submitted_correction_minutes(&tx, id, None)?)
            .ok_or("Historical public holiday adjustment overflow")?;
    }
    let mut actual = 0i64;
    let mut selection = Vec::new();
    for entry in current
        .evidence
        .iter()
        .filter(|entry| selected.contains(&entry.key()))
    {
        if origin
            .items
            .iter()
            .any(|item| lifecycle::item_key(item).as_deref() == Some(entry.key().as_str()))
            || consumed_elsewhere(app, &tx, &origin.record, entry)?
            || used_by_ordinary_correction(&tx, entry)?
            || crate::timesheet_delivery::work_reserved(&tx, -1, &entry.source, entry.id)?
        {
            return Err("Selected work is already included or awaiting delivery as Worked. Resolve the ordinary payroll entry before classifying it as holiday work".into());
        }
        actual = actual
            .checked_add(entry.minutes)
            .ok_or("Historical public holiday actual hours overflow")?;
        selection.push(entry.key());
    }
    if selection.len() != selected.len() {
        return Err("The selected holiday work is no longer available".into());
    }
    selection.sort();
    if origin
        .current_holiday_decision(review.date, &pre.eligible)
        .is_some_and(|(_, existing)| existing.selected == selection)
    {
        return Ok(());
    }
    let decision = Classification {
        date: review.date.to_string(),
        signature: current.signature,
        selected: selection,
        actual_minutes: actual,
        submitted_minutes: (current.submitted_hours * 60.0).round() as i64,
        previously_applied_minutes: paid,
        receiving_start: start.to_string(),
    };
    let serial: i64 = tx.query_row(
        "SELECT COALESCE(MAX(id),0)+1 FROM payroll_reconciliation_decisions",
        [],
        |row| row.get(0),
    )?;
    let decision_id = lifecycle::record_decision(
        &tx,
        origin.record.id,
        origin.submission,
        "complete_actuals",
        &format!("{key}|{serial}"),
        &toml::to_string(&decision)?,
    )?;
    let difference = actual
        .checked_sub(decision.submitted_minutes)
        .and_then(|total| total.checked_sub(paid))
        .ok_or("Historical public holiday adjustment overflow")?;
    if difference != 0 {
        tx.execute(
            "INSERT INTO payroll_corrections
             (personal_assistant_id,origin_payroll_timesheet_id,submission_id,decision_id,
             evidence_key,work_date,minutes,reason,created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                pa,
                origin.record.id,
                origin.submission,
                decision_id,
                format!("{key}|{decision_id}"),
                review.date.to_string(),
                difference,
                "Confirmed historical public holiday difference",
                now()
            ],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn used_by_ordinary_correction(db: &Connection, entry: &WorkEvidence) -> Result<bool> {
    let mut query = db.prepare(
        "SELECT c.id FROM payroll_corrections c WHERE c.personal_assistant_id=?1
           AND c.evidence_key NOT LIKE 'public-holiday:%'
           AND ((c.source=?2 AND c.source_id=?3) OR EXISTS(
               SELECT 1 FROM payroll_correction_evidence e WHERE e.correction_id=c.id
                 AND e.source=?2 AND e.source_id=?3
           ))",
    )?;
    for id in query.query_map(params![entry.pa, entry.source, entry.id], |row| {
        row.get::<_, i64>(0)
    })? {
        let id = id?;
        if lifecycle::submitted_correction_minutes(db, id, None)? > 0
            || crate::timesheet_delivery::correction_reserved(db, -1, id)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn correction_is_current(
    app: &Application,
    db: &Connection,
    origin: &HistoricalPeriod,
    target: &PayrollTimesheet,
    key: &str,
    pre: &Preflight,
) -> Result<bool> {
    let Some((date, decision_id)) = key.strip_prefix(PREFIX).and_then(|key| key.split_once('|'))
    else {
        return Ok(false);
    };
    let Ok(date) = date.parse::<NaiveDate>() else {
        return Ok(false);
    };
    let pa = origin.record.personal_assistant_id;
    if unresolved_in_period(pre, pa, date, date, &[]) {
        return Ok(false);
    }
    let Some((id, decision)) = origin.current_holiday_decision(date, &pre.eligible) else {
        return Ok(false);
    };
    let first: NaiveDate = decision.receiving_start.parse()?;
    let (target_start, _) = period(app, target)?;
    if decision_id.parse::<i64>() != Ok(*id)
        || target_start < first
        || lifecycle::latest(db, target.id)?.is_some()
    {
        return Ok(false);
    }
    for record in app
        .payroll_timesheet_repository
        .get_all_for_personal_assistant(pa)?
    {
        if record.id != target.id
            && period(app, &record).is_ok_and(|(start, _)| (first..target_start).contains(&start))
            && lifecycle::latest(db, record.id)?.is_none()
            && lifecycle::stage(db, &record)? != Stage::Settled
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn is_holiday_key(key: &str) -> bool {
    key.starts_with(PREFIX)
}
