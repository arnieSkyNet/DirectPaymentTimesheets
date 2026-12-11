use super::*;
use crate::payroll_timesheet_repository::PayrollTimesheet;
use crate::payroll_worked_item_repository::WorkedItemSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Editable,
    Submitted,
    Settled,
    Indeterminate,
}
pub fn stage(db: &Connection, record: &PayrollTimesheet) -> Result<Stage> {
    let status = |kind: &str| -> Result<Option<String>> {
        Ok(db.query_row("SELECT sent_at FROM payroll_timesheet_email_status WHERE personal_assistant_id=?1 AND payroll_year=?2 AND cycle_number=?3 AND email_type=?4",params![record.personal_assistant_id,record.payroll_year,record.cycle_number,kind],|r|r.get(0)).optional()?.flatten())
    };
    // Delivery uncertainty blocks mutations even when payroll was already settled.
    let has_ledger: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name='timesheet_delivery_attempts')",
        [],
        |r| r.get(0),
    )?;
    if has_ledger && crate::timesheet_delivery::blocked(db, record.id)? {
        return Ok(Stage::Indeterminate);
    }
    if let Some(sent) = status("payslip")? {
        return Ok(if sent.starts_with("indeterminate:") {
            Stage::Indeterminate
        } else {
            Stage::Settled
        });
    }
    let state: Option<String> = db
        .query_row(
            "SELECT state FROM payroll_timesheet_snapshot_states WHERE payroll_timesheet_id=?1",
            [record.id],
            |r| r.get(0),
        )
        .optional()?;
    if state.as_deref() == Some("indeterminate") {
        return Ok(Stage::Indeterminate);
    }
    let timesheet_status = status("timesheet")?;
    if timesheet_status
        .as_ref()
        .is_some_and(|s| s.starts_with("indeterminate:"))
    {
        return Ok(Stage::Indeterminate);
    }
    if state.as_deref() == Some("submitted") || timesheet_status.is_some()
        || crate::timesheet_amendments::saved(db,record.id)? {
        return Ok(Stage::Submitted);
    }
    Ok(Stage::Editable)
}
pub fn latest(db: &Connection, record: i64) -> Result<Option<i64>> {
    Ok(db.query_row("SELECT id FROM payroll_submissions WHERE payroll_timesheet_id=?1 ORDER BY id DESC LIMIT 1",[record],|r|r.get(0)).optional()?)
}
/// Called inside the same transaction as successful submission state persistence.
pub fn archive_submission(db: &Connection, record: i64, at: &str) -> Result<()> {
    verify_preserved_applications(db, record, None)?;
    let (path,digest):(String,String) = db.query_row("SELECT pdf_path,pdf_sha256 FROM payroll_timesheet_snapshot_states WHERE payroll_timesheet_id=?1",[record],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let retained:Option<Vec<u8>>=db.query_row("SELECT d.pdf_bytes FROM timesheet_documents d JOIN payroll_timesheet_snapshot_states s ON s.document_id=d.id WHERE s.payroll_timesheet_id=?1",[record],|r|r.get(0)).optional()?.flatten();
    let bytes = if retained.is_some() {
        retained
    } else if std::path::Path::new(&path).exists() {
        Some(std::fs::read(&path)?)
    } else {
        None
    };
    if bytes
        .as_ref()
        .is_some_and(|bytes| format!("{:x}", Sha256::digest(bytes)) != digest)
    {
        return Err("Submission attachment changed".into());
    }
    db.execute("INSERT INTO payroll_submissions(payroll_timesheet_id,submitted_at,supersedes_id,pdf_path,pdf_sha256,pdf_bytes,payroll_department_notes,document_id) VALUES (?1,?2,?3,?4,?5,?6,(SELECT payroll_department_notes FROM payroll_timesheets WHERE id=?1),(SELECT document_id FROM payroll_timesheet_snapshot_states WHERE payroll_timesheet_id=?1))",params![record,at,latest(db,record)?,path,digest,bytes])?;
    let id = db.last_insert_rowid();
    db.execute("INSERT INTO sickness_submission_evidence SELECT ?1,d.document_id,d.evidence,d.correction_id FROM sickness_document_evidence d JOIN payroll_timesheet_snapshot_states s ON s.document_id=d.document_id WHERE s.payroll_timesheet_id=?2",params![id,record])?;
    for (target, source) in [
        (
            "payroll_submission_items",
            "payroll_timesheet_worked_item_snapshots",
        ),
        ("payroll_submission_weeks", "payroll_timesheet_weeks"),
        ("payroll_submission_leave", "payroll_timesheet_annual_leave"),
        (
            "payroll_submission_holidays",
            "payroll_timesheet_public_holidays",
        ),
    ] {
        db.execute(
            &format!(
                "INSERT INTO {target} SELECT ?1,s.* FROM {source} s WHERE payroll_timesheet_id=?2"
            ),
            params![id, record],
        )?;
    }
    db.execute("INSERT INTO payroll_submission_corrections SELECT ?1,correction_id,minutes FROM payroll_correction_applications WHERE payroll_timesheet_id=?2",params![id,record])?;
    Ok(())
}
pub fn record_decision(
    db: &Connection,
    record: i64,
    submission: Option<i64>,
    kind: &str,
    key: &str,
    evidence: &str,
) -> Result<i64> {
    db.execute("INSERT OR IGNORE INTO payroll_reconciliation_decisions(payroll_timesheet_id,submission_id,kind,evidence_key,evidence,decided_at,actor) VALUES (?1,?2,?3,?4,?5,?6,'local_employer')",params![record,submission,kind,key,evidence,now()])?;
    Ok(db.query_row("SELECT id FROM payroll_reconciliation_decisions WHERE payroll_timesheet_id=?1 AND kind=?2 AND evidence_key=?3",params![record,kind,key],|r|r.get(0))?)
}
pub fn has_decision(db: &Connection, record: i64, kind: &str, key: &str) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM payroll_reconciliation_decisions WHERE payroll_timesheet_id=?1 AND kind=?2 AND evidence_key=?3)",params![record,kind,key],|r|r.get(0))?)
}
pub fn items(db: &Connection, submission: i64) -> Result<Vec<WorkedItemSnapshot>> {
    Ok(db.prepare("SELECT week_number,source_type,timesheet_id,work_date,worked_minutes,pay_rate_id,pay_rate_effective_date,total_hourly_rate,reason,direct_shift_id,source_evidence FROM payroll_submission_items WHERE submission_id=?1 ORDER BY id")?
        .query_map([submission], |r|Ok(WorkedItemSnapshot {week_number:r.get(0)?,source_type:r.get(1)?,timesheet_id:r.get(2)?,work_date:r.get(3)?,worked_minutes:r.get(4)?,pay_rate_id:r.get(5)?,pay_rate_effective_date:r.get(6)?,total_hourly_rate:r.get(7)?,reason:r.get(8)?,direct_shift_id:r.get(9)?,source_evidence:r.get(10)?}))?.collect::<rusqlite::Result<Vec<_>>>()?)
}
pub fn weeks(
    db: &Connection,
    submission: i64,
) -> Result<Vec<crate::payroll_timesheet_repository::PayrollTimesheetWeek>> {
    use crate::payroll_timesheet_repository::PayrollTimesheetWeek;
    let mut statement = db.prepare(
        "SELECT id,payroll_timesheet_id,week_number,week_commencing,worked_hours,
                annual_leave_hours,sick_leave_hours,public_holiday_hours,travel_miles
         FROM payroll_submission_weeks WHERE submission_id=?1 ORDER BY week_number",
    )?;
    let rows = statement.query_map([submission], |row| {
        Ok(PayrollTimesheetWeek {
            id: row.get(0)?,
            payroll_timesheet_id: row.get(1)?,
            week_number: row.get(2)?,
            week_commencing: row.get(3)?,
            worked_hours: row.get(4)?,
            annual_leave_hours: row.get(5)?,
            sick_leave_hours: row.get(6)?,
            public_holiday_hours: row.get(7)?,
            travel_miles: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn submitted_correction_minutes(
    db: &Connection,
    correction: i64,
    exclude_record: Option<i64>,
) -> rusqlite::Result<i64> {
    db.query_row(
        "SELECT COALESCE(SUM(a.minutes),0)
         FROM payroll_submission_corrections a JOIN payroll_submissions s ON s.id=a.submission_id
         WHERE a.correction_id=?1 AND (?2 IS NULL OR s.payroll_timesheet_id<>?2)
           AND s.id=(SELECT MAX(id) FROM payroll_submissions WHERE payroll_timesheet_id=s.payroll_timesheet_id)",
        params![correction, exclude_record],
        |row| row.get(0),
    )
}

pub fn item_key(item: &WorkedItemSnapshot) -> Option<String> {
    item.timesheet_id
        .map(|id| format!("imported:{id}"))
        .or_else(|| item.direct_shift_id.map(|id| format!("direct:{id}")))
}
pub fn submitted_items(
    db: &Connection,
    record: i64,
    app: &Application,
) -> Result<Vec<WorkedItemSnapshot>> {
    retained_items(db, record, app, latest(db, record)?)
}

pub(super) fn retained_items(
    db: &Connection,
    record: i64,
    app: &Application,
    submission: Option<i64>,
) -> Result<Vec<WorkedItemSnapshot>> {
    let mut retained = match submission {
        Some(id) => items(db, id)?,
        None if app.payroll_worked_item_repository.snapshot_metadata(record)?
            .is_some_and(|meta| meta.state == crate::payroll_worked_item_repository::SnapshotState::Submitted) =>
        {
            app.payroll_worked_item_repository.get_snapshot_items(record)?
        }
        None => Vec::new(),
    };
    let pa: Option<i64> = db
        .query_row(
            "SELECT personal_assistant_id FROM payroll_timesheets WHERE id=?1",
            [record],
            |r| r.get(0),
        )
        .optional()?;
    // Before schema 28 payroll used immutable raw imports. A retained submitted
    // source ID, matching worked date and matching duration can still establish
    // exact intervals from that original source. This is a read-time join, never
    // a fabricated snapshot/backfill or a lookup of mutable effective clocks.
    for item in &mut retained {
        if item.source_evidence.is_some() {
            continue;
        }
        let Some(id) = item.timesheet_id else {
            continue;
        };
        let Some(raw) = app.repository.get_raw_by_id(id)? else {
            continue;
        };
        let (Some(start), Some(end)) = (parse_clock(&raw.start_time), parse_clock(&raw.end_time))
        else {
            continue;
        };
        if raw.personal_assistant_id != pa
            || raw.worked_minutes != item.worked_minutes
            || item
                .work_date
                .as_deref()
                .and_then(crate::models::parse_employment_date)
                != Some(start.date())
        {
            continue;
        }
        let e = WorkEvidence {
            source: "imported".into(),
            id,
            pa: pa.ok_or("Submission PA unavailable")?,
            pa_name: raw.pa_name,
            start: start.format("%Y-%m-%dT%H:%M:%S").to_string(),
            end: end.format("%Y-%m-%dT%H:%M:%S").to_string(),
            break_minutes: raw.break_minutes,
            minutes: raw.worked_minutes,
            notes: raw.notes.unwrap_or_default(),
            deleted: false,
        };
        item.source_evidence = Some(toml::to_string(&e)?);
    }
    Ok(retained)
}

pub fn fingerprint(items: &[WorkEvidence]) -> String {
    let mut keys = items
        .iter()
        .map(WorkEvidence::fingerprint)
        .collect::<Vec<_>>();
    keys.sort();
    hash(&keys.join("|"))
}
pub fn payroll_items_equal(left: &[WorkedItemSnapshot], right: &[WorkedItemSnapshot]) -> bool {
    fn normalise(items: &[WorkedItemSnapshot]) -> Vec<WorkedItemSnapshot> {
        items
            .iter()
            .cloned()
            .map(|mut i| {
                if let Some(text) = &i.source_evidence {
                    if let Ok(mut e) = toml::from_str::<WorkEvidence>(text) {
                        e.notes.clear();
                        e.pa_name.clear();
                        i.source_evidence = toml::to_string(&e).ok();
                    }
                }
                i
            })
            .collect()
    }
    normalise(left) == normalise(right)
}
/// Validate retained candidate membership against current source evidence before
/// SMTP. New overlaps, material edits and changed duplicate choices require a
/// fresh preparation/PDF; a notes-only edit does not invalidate payroll.
pub fn verify_candidate_evidence(db: &Connection, record: i64) -> Result<()> {
    let items:Vec<Option<String>>=db.prepare("SELECT source_evidence FROM payroll_timesheet_worked_item_snapshots WHERE payroll_timesheet_id=?1")?.query_map([record],|r|r.get(0))?.collect::<rusqlite::Result<_>>()?;
    let captured = items
        .into_iter()
        .flatten()
        .map(|s| toml::from_str::<WorkEvidence>(&s))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    ensure_generatable(db, record)?;
    let uncaptured: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM payroll_timesheet_snapshot_states s WHERE s.payroll_timesheet_id=?1 AND s.document_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM sickness_document_evidence d WHERE d.document_id=s.document_id))",[record],|r|r.get(0))?;
    if uncaptured {
        return Err("This PDF predates structured sickness evidence; regenerate it before first delivery. Retained submitted PDFs may still be explicitly resent.".into());
    }
    verify_candidate_accounting(db, record)?;
    if crate::sickness_service::document_is_correction(db, record)? {
        crate::sickness_service::verify_candidate_correction(db, record)?;
        let signature: String = db.query_row(
            "SELECT evidence_signature FROM payroll_candidate_checks WHERE payroll_timesheet_id=?1",
            [record],
            |r| r.get(0),
        )?;
        if signature != generated_candidate_signature(db, record)? {
            return Err(
                "Sickness correction evidence changed; regenerate before first delivery".into(),
            );
        }
        return Ok(());
    }
    let recorded: Option<String> = db
        .query_row(
            "SELECT evidence_signature FROM payroll_candidate_checks WHERE payroll_timesheet_id=?1",
            [record],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(old) = recorded.as_ref() {
        if *old != generated_candidate_signature(db, record)? {
            return Err(
                "Payroll evidence changed after PDF generation; reopen preparation and regenerate"
                    .into(),
            );
        }
    }
    if recorded.is_none() && !allocated_corrections(db, record)?.is_empty() {
        return Err("Correction allocation lacks a generated candidate check; regenerate before sending".into());
    }
    if crate::timesheet_amendments::saved(db, record)? {
        return crate::timesheet_amendments::verify_generated(db, record);
    }
    if captured.is_empty() {
        return Ok(());
    } // Existing schema-19 candidates have no clock capture.
    let pa: i64 = db.query_row(
        "SELECT personal_assistant_id FROM payroll_timesheets WHERE id=?1",
        [record],
        |r| r.get(0),
    )?;
    let current = load_for_pa(db, pa)?;
    let pre = preflight_for_pa(db, &current, pa)?;
    for e in &captured {
        if !pre
            .eligible
            .iter()
            .any(|c| c.key() == e.key() && c.fingerprint() == e.fingerprint())
        {
            return Err("Worked evidence or duplicate selection changed; reopen preparation and regenerate before sending".into());
        }
    }
    let (pa,first):(i64,String)=db.query_row("SELECT p.personal_assistant_id,s.first_week_commencing FROM payroll_timesheets p JOIN payroll_schedules s ON s.payroll_year=p.payroll_year AND s.cycle_number=p.cycle_number WHERE p.id=?1",[record],|r|Ok((r.get(0)?,r.get(1)?)))?;
    let start = crate::models::parse_employment_date(&first).ok_or("Invalid schedule date")?;
    let end = start + chrono::Duration::days(27);
    if pre.unresolved.iter().any(|g| {
        g.candidates
            .iter()
            .any(|e| e.pa == pa && e.date().is_ok_and(|d| (start..=end).contains(&d)))
    }) {
        return Err("New possible duplicates require review before sending".into());
    }
    for e in pre
        .eligible
        .iter()
        .filter(|e| e.pa == pa && e.date().is_ok_and(|d| d >= start && d <= end) && e.minutes > 0)
    {
        if !captured.iter().any(|c| c.key() == e.key()) {
            return Err("A new shift was recorded after generation; reopen preparation and regenerate before sending".into());
        }
    }
    Ok(())
}

// All first sends, including amendments and sickness corrections, must still
// fit the accepted ledger by the time the delivery transaction claims them.
fn verify_candidate_accounting(db: &Connection, record: i64) -> Result<()> {
    verify_preserved_applications(db, record, None)?;
    let consumed: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM payroll_timesheet_worked_item_snapshots candidate
            JOIN payroll_submission_items i ON candidate.timesheet_id=i.timesheet_id
                                          OR candidate.direct_shift_id=i.direct_shift_id
            JOIN payroll_submissions s ON s.id=i.submission_id
            WHERE candidate.payroll_timesheet_id=?1 AND s.payroll_timesheet_id<>?1
              AND s.id=(SELECT MAX(id) FROM payroll_submissions WHERE payroll_timesheet_id=s.payroll_timesheet_id)
        )",
        [record],
        |row| row.get(0),
    )?;
    if consumed {
        return Err("Evidence was included in another submission; regenerate this payroll before sending".into());
    }
    let applications=db.prepare("SELECT a.minutes,c.minutes,c.id FROM payroll_correction_applications a JOIN payroll_corrections c ON c.id=a.correction_id WHERE a.payroll_timesheet_id=?1")?.query_map([record],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?,r.get::<_,i64>(2)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    for (applied, total, id) in applications {
        let remaining = total - submitted_correction_minutes(db, id, Some(record))?;
        if remaining.signum() != applied.signum()
            || applied.unsigned_abs() > remaining.unsigned_abs()
        {
            return Err(
                "Outstanding correction changed after generation; regenerate before sending".into(),
            );
        }
    }
    Ok(())
}

fn allocated_corrections(db: &Connection, record: i64) -> rusqlite::Result<Vec<(i64, i64)>> {
    db.prepare(
        "SELECT correction_id,minutes FROM payroll_correction_applications
         WHERE payroll_timesheet_id=?1 ORDER BY correction_id",
    )?
    .query_map([record], |row| Ok((row.get(0)?, row.get(1)?)))?
    .collect()
}

/// Retain accepted minutes in a replacement. An additional same-sign amount
/// is subject to the normal balance check at first-send claim; releasing or
/// reversing accepted minutes requires a separate accounting operation.
pub(crate) fn verify_preserved_applications(
    db: &Connection,
    record: i64,
    attempt: Option<i64>,
) -> Result<()> {
    let changed: bool = db.query_row(
        "SELECT EXISTS(
            SELECT 1 FROM payroll_submission_corrections a
            WHERE a.submission_id=(SELECT MAX(id) FROM payroll_submissions WHERE payroll_timesheet_id=?1)
              AND NOT EXISTS(
                SELECT 1 FROM payroll_correction_applications c
                WHERE ?2 IS NULL AND c.payroll_timesheet_id=?1
                  AND c.correction_id=a.correction_id
                  AND ((a.minutes>0 AND c.minutes>=a.minutes) OR (a.minutes<0 AND c.minutes<=a.minutes))
                UNION ALL
                SELECT 1 FROM timesheet_attempt_corrections c
                WHERE c.attempt_id=?2 AND c.correction_id=a.correction_id
                  AND ((a.minutes>0 AND c.minutes>=a.minutes) OR (a.minutes<0 AND c.minutes<=a.minutes))
              )
        )",
        params![record, attempt],
        |row| row.get(0),
    )?;
    if changed {
        return Err("Accepted correction allocations must be preserved in a replacement; review the accounting before sending".into());
    }
    Ok(())
}

pub(crate) fn generated_candidate_signature(db: &Connection, record: i64) -> Result<String> {
    let evidence = candidate_signature(db, record)?;
    let applications = allocated_corrections(db, record)?;
    let unresolved = crate::timesheet_delivery::unresolved_carry_attempts(db, record)?;
    if applications.is_empty() && unresolved.is_empty() {
        return Ok(evidence);
    }
    Ok(format!(
        "lifecycle-v1:{}",
        hash(&serde_json::to_string(&(evidence, applications, unresolved))?)
    ))
}

pub fn ensure_editable(db: &Connection, id: i64) -> Result<()> {
    ensure_mutable(db, id, false)
}

/// Preparation amendments and PDF generation retain all original submission history.
pub fn ensure_amendable(db: &Connection, id: i64) -> Result<()> {
    ensure_mutable(db, id, true)
}
pub fn ensure_generatable(db: &Connection, id: i64) -> Result<()> {
    ensure_mutable(db, id, true)
}

fn ensure_mutable(db: &Connection, id: i64, allow_submitted: bool) -> Result<()> {
    let record:Option<PayrollTimesheet>=db.query_row("SELECT id,personal_assistant_id,payroll_year,cycle_number,previous_cycle_hours,created_at,updated_at,payroll_department_notes,actual_in_lieu_hours,actual_in_lieu_updated_at FROM payroll_timesheets WHERE id=?1",[id],|r|Ok(PayrollTimesheet{id:r.get(0)?,personal_assistant_id:r.get(1)?,payroll_year:r.get(2)?,cycle_number:r.get(3)?,previous_cycle_hours:r.get(4)?,created_at:r.get(5)?,updated_at:r.get(6)?,payroll_department_notes:r.get(7)?,actual_in_lieu_hours:r.get(8)?,actual_in_lieu_updated_at:r.get(9)?})).optional()?;
    if let Some(record) = record {
        let stage = stage(db, &record)?;
        if stage != Stage::Editable
            && !(allow_submitted && matches!(stage, Stage::Submitted | Stage::Settled))
        {
            return Err("Submitted, settled or indeterminate payroll is protected".into());
        }
    }
    Ok(())
}
pub fn candidate_signature(db: &Connection, id: i64) -> Result<String> {
    let pa: Option<i64> = db
        .query_row(
            "SELECT personal_assistant_id FROM payroll_timesheets WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .optional()?;
    let Some(pa) = pa else {
        return Ok(String::new());
    };
    let first:Option<String>=db.query_row("SELECT s.first_week_commencing FROM payroll_timesheets p JOIN payroll_schedules s ON s.payroll_year=p.payroll_year AND s.cycle_number=p.cycle_number WHERE p.id=?1",[id],|r|r.get(0)).optional()?;
    let through = first
        .as_deref()
        .and_then(crate::models::parse_employment_date)
        .map(|d| d + chrono::Duration::days(27));
    if let Some(c) = crate::sickness_service::correction(db, id)? {
        let (sid, totals): (i64, String) = db.query_row(
            "SELECT original_submission_id,original_totals FROM sickness_corrections WHERE id=?1",
            [c],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        return Ok(hash(&format!(
            "sickness-correction:{c}:{sid}:{totals}:{}",
            crate::sickness_service::signature(db, id)?
        )));
    }
    let relevant = load_for_pa(db, pa)?
        .into_iter()
        .filter(|e| e.pa == pa && through.is_none_or(|end| e.date().is_ok_and(|d| d <= end)))
        .collect::<Vec<_>>();
    let group_keys = crate::shift_changes::linked_groups(db, &relevant)?
        .into_iter()
        .map(|g| g.fingerprint)
        .collect::<HashSet<_>>();
    let mut values = relevant
        .iter()
        .map(WorkEvidence::fingerprint)
        .collect::<Vec<_>>();
    values.push(format!("period:{first:?}"));
    // A schedule change can change which settled record owns identical work.
    // Bind historical dates and settlement evidence before a candidate can send.
    let mut prior = db.prepare(
        "SELECT p.id,s.first_week_commencing,
                (SELECT e.sent_at FROM payroll_timesheet_email_status e
                 WHERE e.personal_assistant_id=p.personal_assistant_id
                   AND e.payroll_year=p.payroll_year AND e.cycle_number=p.cycle_number
                   AND e.email_type='payslip')
         FROM payroll_timesheets p LEFT JOIN payroll_schedules s
           ON s.payroll_year=p.payroll_year AND s.cycle_number=p.cycle_number
         WHERE p.personal_assistant_id=?1 AND p.id<>?2",
    )?;
    for row in prior.query_map(params![pa, id], |row| {
        Ok(format!(
            "history-period:{}:{:?}:{:?}",
            row.get::<_, i64>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, Option<String>>(2)?
        ))
    })? {
        values.push(row?);
    }

    if crate::timesheet_amendments::saved(db,id)? {
        let revision:i64=db.query_row("SELECT MAX(id) FROM timesheet_amendment_versions WHERE payroll_timesheet_id=?1 AND event='save'",[id],|r|r.get(0))?;
        values.push(format!("saved-amendment:{revision}"));
    }
    values.push(crate::sickness_service::signature(db, id)?);
    let mut statement=db.prepare("SELECT group_fingerprint,winner_source,winner_id FROM payroll_duplicate_decisions WHERE invalidated_at IS NULL AND id IN (
        SELECT m.decision_id FROM payroll_duplicate_members m
        LEFT JOIN timesheets t ON m.source='imported' AND t.id=m.source_id
        LEFT JOIN direct_shifts d ON m.source='direct' AND d.id=m.source_id
        WHERE t.personal_assistant_id=?1 OR d.personal_assistant_id=?1
    ) ORDER BY id")?;
    for row in statement.query_map([pa], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })? {
        let (key, source, id) = row?;
        if group_keys.contains(&key) {
            values.push(format!("{key}:{source}:{id}"));
        }
    }
    let mut statement=db.prepare("SELECT id,effective_date,base_hourly_rate,employer_top_up_rate FROM personal_assistant_pay_rates WHERE personal_assistant_id=?1 ORDER BY id")?;
    for row in statement.query_map([pa], |r| {
        Ok(format!(
            "rate:{}:{}:{}:{}",
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, f64>(3)?
        ))
    })? {
        values.push(row?);
    }
    let mut statement=db.prepare("SELECT id,minutes,evidence_key FROM payroll_corrections WHERE personal_assistant_id=?1 ORDER BY id")?;
    for row in statement.query_map([pa], |r| {
        Ok(format!(
            "correction:{}:{}:{}",
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?,
            r.get::<_, String>(2)?
        ))
    })? {
        values.push(row?);
    }
    let mut statement=db.prepare("SELECT s.id,s.payroll_timesheet_id FROM payroll_submissions s JOIN payroll_timesheets p ON p.id=s.payroll_timesheet_id WHERE p.personal_assistant_id=?1 AND p.id<>?2 ORDER BY s.id")?;
    for row in statement.query_map(params![pa, id], |r| {
        Ok(format!(
            "submission:{}:{}",
            r.get::<_, i64>(0)?,
            r.get::<_, i64>(1)?
        ))
    })? {
        values.push(row?);
    }
    let mut statement = db.prepare(
        "SELECT d.id,d.submission_id,d.kind,d.evidence_key,d.evidence
         FROM payroll_reconciliation_decisions d
         JOIN payroll_timesheets p ON p.id=d.payroll_timesheet_id
         WHERE p.personal_assistant_id=?1",
    )?;
    for row in statement.query_map([pa], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, Option<i64>>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
        ))
    })? {
        values.push(format!("reconciliation:{}", hash(&serde_json::to_string(&row?)?)));
    }
    let mut statement = db.prepare(
        "SELECT e.id,e.review_signature FROM shift_change_events e
         JOIN payroll_timesheets p ON p.id=e.source_id
         WHERE e.source='historical_payment_dismissal' AND p.personal_assistant_id=?1",
    )?;
    for row in statement.query_map([pa], |row| {
        Ok(format!("dismissal:{}:{}", row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })? {
        values.push(row?);
    }
    values.sort();
    Ok(hash(&values.join("|")))
}

pub fn has_exact_intervals(items: &[WorkedItemSnapshot]) -> bool {
    let sources = items
        .iter()
        .filter(|i| i.source_type != "carry_correction")
        .collect::<Vec<_>>();
    !sources.is_empty()
        && sources.iter().all(|i| {
            i.source_evidence
                .as_deref()
                .and_then(|s| toml::from_str::<WorkEvidence>(s).ok())
                .is_some_and(|e| e.start_time().is_ok() && e.end_time().is_ok())
        })
}
