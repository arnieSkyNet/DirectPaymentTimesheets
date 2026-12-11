use super::lifecycle::Stage;
use super::*;
use crate::payroll_timesheet_repository::PayrollTimesheet;
use crate::payroll_worked_item_repository::SnapshotState;

fn e(source: &str, id: i64, start: &str, end: &str) -> WorkEvidence {
    WorkEvidence {
        source: source.into(),
        id,
        pa: 1,
        pa_name: "Test PA".into(),
        start: format!("2026-04-02T{start}:00"),
        end: format!("2026-04-02T{end}:00"),
        break_minutes: 0,
        minutes: 60,
        notes: String::new(),
        deleted: false,
    }
}
fn db() -> Connection {
    let db = crate::database::open_in_memory().unwrap();
    crate::database::create_schema(&db).unwrap();
    db
}
#[test]
fn groups_cover_both_sources_same_source_touching_pas_and_transitivity() {
    for sources in [
        ["imported", "direct"],
        ["imported", "imported"],
        ["direct", "direct"],
    ] {
        let rows = [
            e(sources[0], 1, "08:50", "09:45"),
            e(sources[1], 2, "09:00", "09:50"),
        ];
        assert_eq!(groups(&rows).unwrap()[0].candidates.len(), 2);
    }
    let mut rows = vec![
        e("imported", 1, "08:00", "09:00"),
        e("direct", 2, "09:00", "10:00"),
    ];
    assert!(groups(&rows).unwrap().is_empty());
    rows[1].start = "2026-04-02T08:30:00".into();
    rows[1].pa = 2;
    assert!(groups(&rows).unwrap().is_empty());
    let rows = [
        e("imported", 1, "08:00", "09:00"),
        e("direct", 2, "08:30", "10:00"),
        e("direct", 3, "09:30", "11:00"),
    ];
    assert_eq!(groups(&rows).unwrap()[0].candidates.len(), 3);
    let rows = [
        e("imported", 1, "08:50", "09:45"),
        e("direct", 2, "09:00", "09:50"),
        e("imported", 3, "09:00", "09:45"),
        e("direct", 4, "08:50", "09:50"),
    ];
    assert_eq!(groups(&rows).unwrap()[0].candidates.len(), 4);
}
#[test]
fn resolution_is_one_winner_retains_candidates_and_invalidates_material_edits() {
    let db = db();
    let mut rows = vec![
        e("imported", 1, "09:00", "10:00"),
        e("direct", 2, "09:00", "10:00"),
    ];
    let g = preflight(&db, &rows).unwrap().unresolved.remove(0);
    assert!(resolve(&db, &rows, &[(g.fingerprint.clone(), "missing".into())]).is_err());
    resolve(&db, &rows, &[(g.fingerprint, rows[0].key())]).unwrap();
    for _ in 0..2 {
        let p = preflight(&db, &rows).unwrap();
        assert!(p.unresolved.is_empty());
        assert_eq!(p.eligible.len(), 1);
    }
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM payroll_duplicate_members", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap(),
        2
    );
    rows[1].notes = "Descriptive correction".into();
    assert!(preflight(&db, &rows).unwrap().unresolved.is_empty());
    rows[1].start = "2026-04-02T11:00:00".into();
    rows[1].end = "2026-04-02T12:00:00".into();
    let p = preflight(&db, &rows).unwrap();
    assert!(p.unresolved.is_empty());
    assert_eq!(p.eligible.len(), 2);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM payroll_duplicate_decisions WHERE invalidated_at IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    rows.push(e("direct", 3, "09:30", "10:30"));
    assert_eq!(preflight(&db, &rows).unwrap().unresolved.len(), 1);
}
fn setup() -> (crate::private_storage::PrivateTempDir, Application) {
    let (dir, app) = crate::payroll_timesheet_screen::tests::test_application();
    let db = open(&app).unwrap();
    db.execute_batch("INSERT INTO personal_assistants(id,first_name,surname,employment_status) VALUES (1,'Example','PA','Active'),(2,'Other','PA','Active');
        INSERT INTO personal_assistant_pay_rates(personal_assistant_id,effective_date,base_hourly_rate,employer_top_up_rate,created_at) VALUES (1,'01/01/2025',12,0,'test'),(2,'01/01/2025',13,0,'test');").unwrap();
    (dir, app)
}
fn period(app: &Application, n: i64, start: &str, pa: i64) -> (PayrollTimesheet, [NaiveDate; 4]) {
    let start = NaiveDate::parse_from_str(start, "%Y-%m-%d").unwrap();
    let db = open(app).unwrap();
    db.execute("INSERT OR IGNORE INTO payroll_schedules(payroll_year,cycle_number,first_week_commencing,latest_posting_date,pay_date,created_at,payslips_sent) VALUES ('2026/27',?1,?2,?2,?2,'test',0)",params![n,start.format("%d/%m/%Y").to_string()]).unwrap();
    let id = app
        .payroll_timesheet_repository
        .insert("2026/27", n, pa, None, "test")
        .unwrap();
    let dates = std::array::from_fn(|i| start + chrono::Duration::days(i as i64 * 7));
    app.payroll_timesheet_repository
        .create_missing_weeks(
            id,
            &dates.map(|d| d.format("%d/%m/%Y").to_string()),
            &[0.0; 4],
        )
        .unwrap();
    (
        app.payroll_timesheet_repository
            .get_for_cycle_and_pa("2026/27", n, pa)
            .unwrap()
            .unwrap(),
        dates,
    )
}
fn direct(app: &Application, start: &str, end: &str) -> i64 {
    let start = crate::direct_shift_repository::parse_shift_time(start).unwrap();
    let end = crate::direct_shift_repository::parse_shift_time(end).unwrap();
    let shift = app
        .direct_shift_repository
        .clock_in(1, start, "test")
        .unwrap();
    app.direct_shift_repository
        .complete(shift.id, end, 0, Some("actual"), "test")
        .unwrap();
    shift.id
}
fn candidate(
    app: &Application,
    r: &PayrollTimesheet,
    weeks: &[NaiveDate; 4],
) -> std::path::PathBuf {
    let db = open(app).unwrap();
    let hours = if crate::timesheet_amendments::saved(&db, r.id).unwrap() {
        crate::timesheet_amendments::hours(app, r).unwrap()
    } else {
        reconciliation::calculate(app, r, weeks, None).unwrap()
    };
    let path = app
        .context
        .environment
        .data_dir
        .join(format!("test-{}.pdf", r.id));
    std::fs::write(&path, b"%PDF-test").unwrap();
    let ids = app
        .payroll_timesheet_repository
        .get_weeks(r.id)
        .unwrap()
        .iter()
        .map(|w| w.id)
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    app.payroll_worked_item_repository
        .replace_candidate(
            r.id,
            &hours.snapshot_items,
            path.to_str().unwrap(),
            &crate::payroll_snapshot_service::sha256_file(&path).unwrap(),
            "test",
            hours.previous_cycle_minutes,
            &ids,
            &hours.week_totals_minutes,
        )
        .unwrap();
    crate::timesheet_amendments::record_generation(&db, r.id, hours.week_totals_minutes, hours.previous_cycle_minutes, &hours.snapshot_items).unwrap();
    path
}
fn save_amendment(app: &Application, record: &PayrollTimesheet, hours: f64) {
    let mut weeks = app
        .payroll_timesheet_repository
        .get_weeks(record.id)
        .unwrap();
    weeks[0].worked_hours = hours;
    let adjustments = weeks
        .iter()
        .map(
            |w| crate::payroll_worked_item_repository::ManualHoursAdjustment {
                week_number: w.week_number,
                adjustment_minutes: 0,
                reason: None,
            },
        )
        .collect::<Vec<_>>();
    let holidays = app
        .payroll_timesheet_repository
        .get_public_holidays(record.id)
        .unwrap();
    let leave = app
        .payroll_timesheet_repository
        .get_annual_leave(record.id)
        .unwrap();
    app.payroll_timesheet_repository
        .save_preparation_atomically(
            record,
            &weeks,
            &holidays,
            &leave,
            &adjustments,
            "test amendment",
        )
        .unwrap();
}

fn submit(app: &Application, r: &PayrollTimesheet, weeks: &[NaiveDate; 4]) {
    let path = candidate(app, r, weeks);
    crate::payroll_snapshot_service::send_production_candidate(
        &app.payroll_worked_item_repository,
        r.id,
        r.personal_assistant_id,
        &r.payroll_year,
        r.cycle_number,
        &path,
        "2026-04-15T10:00:00Z",
        || Ok(()),
    )
    .unwrap();
}
fn settle(app: &Application, r: &PayrollTimesheet) {
    app.payroll_timesheet_email_repository
        .mark_sent(
            r.personal_assistant_id,
            &r.payroll_year,
            r.cycle_number,
            "payslip",
            "2026-04-30T10:00:00Z",
        )
        .unwrap();
}
#[test]
fn completed_direct_flows_into_preparation_running_deleted_and_other_pas_do_not() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    let id = direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    let deleted = direct(&app, "2026-04-03T09:00", "2026-04-03T10:00");
    app.direct_shift_repository
        .soft_delete_completed(deleted, "test")
        .unwrap();
    app.direct_shift_repository
        .clock_in(
            1,
            crate::direct_shift_repository::parse_shift_time("2026-04-04T09:00").unwrap(),
            "test",
        )
        .unwrap();
    let result = reconciliation::calculate(&app, &r, &w, None).unwrap();
    assert_eq!(result.week_totals_minutes, [60, 0, 0, 0]);
    assert_eq!(result.snapshot_items[0].direct_shift_id, Some(id));
    assert_eq!(result.snapshot_items[0].timesheet_id, None);
    assert_eq!(app.repository.get_all_raw().unwrap().len(), 0);
}
#[test]
fn reopening_stored_evidence_sees_new_internal_work_without_import() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    assert_eq!(
        reconciliation::calculate(&app, &r, &w, None)
            .unwrap()
            .week_totals_minutes,
        [0; 4]
    );
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    assert_eq!(
        reconciliation::calculate(&app, &r, &w, None)
            .unwrap()
            .week_totals_minutes,
        [60, 0, 0, 0]
    );
    direct(&app, "2026-04-02T09:30", "2026-04-02T10:30");
    assert!(reconciliation::calculate(&app, &r, &w, None).is_err());
    assert_eq!(
        open(&app)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM import_audit", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn submitted_then_saved_amendment_keeps_original_pdf_and_items() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    let id = direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    open(&app)
        .unwrap()
        .execute(
            "UPDATE payroll_timesheets SET payroll_department_notes=?1 WHERE id=?2",
            params!["Original payroll note\nPreserved", r.id],
        )
        .unwrap();
    submit(&app, &r, &w);
    let db = open(&app).unwrap();
    let first = lifecycle::latest(&db, r.id).unwrap().unwrap();
    reviewed_edit(
        &app,
        id,
        crate::direct_shift_repository::parse_shift_time("2026-04-02T09:00").unwrap(),
        crate::direct_shift_repository::parse_shift_time("2026-04-02T11:00").unwrap(),
        0,
        None,
        "changed",
    )
    .unwrap();
    assert_eq!(lifecycle::stage(&db, &r).unwrap(), Stage::Submitted);
    assert!(reconciliation::calculate(&app, &r, &w, None).is_err());
    assert_eq!(lifecycle::items(&db, first).unwrap()[0].worked_minutes, 60);
    let change = reconciliation::changes(&app, &r).unwrap();
    assert!(change.changed);
    save_amendment(&app, &r, 2.0);
    db.execute(
        "UPDATE payroll_timesheets SET payroll_department_notes=?1 WHERE id=?2",
        params!["Replacement payroll note", r.id],
    )
    .unwrap();
    submit(&app, &r, &w);
    let second = lifecycle::latest(&db, r.id).unwrap().unwrap();
    assert_ne!(first, second);
    let note = |id| {
        db.query_row::<String, _, _>(
            "SELECT payroll_department_notes FROM payroll_submissions WHERE id=?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
    };
    assert_eq!(note(first), "Original payroll note\nPreserved");
    assert_eq!(note(second), "Replacement payroll note");
    assert_eq!(lifecycle::items(&db, first).unwrap()[0].worked_minutes, 60);
    assert_eq!(
        lifecycle::items(&db, second).unwrap().iter().map(|item| item.worked_minutes).sum::<i64>(),
        120
    );
    assert_eq!(
        db.query_row(
            "SELECT supersedes_id FROM payroll_submissions WHERE id=?1",
            [second],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        first
    );
    assert_eq!(
        db.query_row(
            "SELECT pdf_bytes FROM payroll_submissions WHERE id=?1",
            [first],
            |r| r.get::<_, Vec<u8>>(0)
        )
        .unwrap(),
        b"%PDF-test"
    );
}
#[test]
fn carry_is_explicit_preserves_submission_and_positive_persists_until_submitted() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    submit(&app, &r, &w);
    direct(&app, "2026-04-02T11:00", "2026-04-02T12:00");
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    assert_eq!(
        reconciliation::calculate(&app, &next, &nw, None)
            .unwrap()
            .week_totals_minutes,
        [0; 4]
    );
    let change = reconciliation::changes(&app, &r).unwrap();
    reconciliation::carry(&app, &r, &change.signature, false).unwrap();
    for _ in 0..2 {
        assert_eq!(
            reconciliation::calculate(&app, &next, &nw, None)
                .unwrap()
                .week_totals_minutes,
            [60, 0, 0, 0]
        );
    }
    assert_eq!(
        app.payroll_worked_item_repository
            .get_snapshot_items(r.id)
            .unwrap()[0]
            .worked_minutes,
        60
    );
    submit(&app, &next, &nw);
    settle(&app, &next);
    let (third, tw) = period(&app, 3, "2026-05-27", 1);
    assert_eq!(
        reconciliation::calculate(&app, &third, &tw, None)
            .unwrap()
            .week_totals_minutes,
        [0; 4]
    );
}
#[test]
fn settled_aggregate_historical_shift_requires_paid_unpaid_review() {
    for paid in [true, false] {
        let (_dir, app) = setup();
        let (old, _) = period(&app, 1, "2026-04-01", 1);
        settle(&app, &old);
        direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
        let (next, w) = period(&app, 5, "2026-07-22", 1);
        assert!(reconciliation::historical_save_notice(
            &app,
            1,
            NaiveDate::from_ymd_opt(2026, 4, 2).unwrap()
        )
        .unwrap()
        .is_some());
        let p = reconciliation::plan(&app, &next).unwrap();
        assert_eq!(p.historical_reviews.len(), 1);
        assert!(p.work.is_empty());
        reconciliation::historical_decision(&app, &p.historical_reviews[0], if paid { reconciliation::HistoricalDecision::AlreadyPaid } else { reconciliation::HistoricalDecision::Unpaid }).unwrap();
        let result = reconciliation::calculate(&app, &next, &w, None).unwrap();
        assert_eq!(result.week_totals_minutes[0], if paid { 0 } else { 60 });
        if !paid {
            assert_eq!(
                result.snapshot_items[0].work_date.as_deref(),
                Some("2026-04-02")
            );
            assert_eq!(result.snapshot_items[0].total_hourly_rate, Some(12.0));
        }
        let (third, tw) = period(&app, 6, "2026-08-19", 1);
        assert_eq!(
            reconciliation::calculate(&app, &third, &tw, None)
                .unwrap()
                .week_totals_minutes[0],
            if paid { 0 } else { 60 }
        );
    }
}
#[test]
fn overlapping_historical_periods_hold_reviews_and_carry_in_either_order() {
    for first_cycle in [1, 2] {
        let (_dir, app) = setup();
        let (old, weeks) = period(&app, first_cycle, "2026-04-01", 1);
        submit(&app, &old, &weeks);
        settle(&app, &old);
        save_amendment(&app, &old, 0.5);
        submit(&app, &old, &weeks);
        direct(&app, "2026-04-03T09:00", "2026-04-03T10:00");
        let (next, next_weeks) = period(&app, 3, "2026-04-29", 1);
        let result = reconciliation::calculate(&app, &next, &next_weeks, None).unwrap();
        assert_eq!(result.previous_cycle_minutes, 30);
        candidate(&app, &next, &next_weeks);
        let db = open(&app).unwrap();
        assert!(lifecycle::verify_candidate_evidence(&db, next.id).is_ok());
        let before = db
            .query_row("SELECT COUNT(*) FROM payroll_corrections", [], |row| {
                row.get::<_, i64>(0)
            })
            .unwrap();

        let (overlap, _) = period(&app, 3 - first_cycle, "2026-04-02", 1);
        settle(&app, &overlap);
        let plan = reconciliation::plan(&app, &next).unwrap();
        assert!(plan.overlap);
        assert!(plan.historical_reviews.is_empty() && plan.work.is_empty());
        assert_eq!(plan.notices.len(), 1);
        assert_eq!(reconciliation::calculate(&app, &next, &next_weeks, None).unwrap().previous_cycle_minutes, 0);
        assert!(reconciliation::outstanding(&app, &next).unwrap().is_empty());
        for historical in [&old, &overlap] {
            let change = reconciliation::changes(&app, historical).unwrap();
            assert!(change.blocked && change.components.is_empty());
            assert!(reconciliation::carry(&app, historical, &change.signature, true).is_err());
        }
        assert!(lifecycle::verify_candidate_evidence(&db, next.id).is_err());
        assert_eq!(
            db.query_row("SELECT COUNT(*) FROM payroll_corrections", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            before
        );
    }
}

#[test]
fn payslip_settlement_is_per_pa_and_paid_evidence_never_reappears() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    let (other, _) = period(&app, 1, "2026-04-01", 2);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    submit(&app, &r, &w);
    settle(&app, &r);
    let db = open(&app).unwrap();
    assert_eq!(lifecycle::stage(&db, &r).unwrap(), Stage::Settled);
    assert_eq!(lifecycle::stage(&db, &other).unwrap(), Stage::Editable);
    let (next, nw) = period(&app, 6, "2026-08-19", 1);
    assert_eq!(
        reconciliation::calculate(&app, &next, &nw, None)
            .unwrap()
            .week_totals_minutes,
        [0; 4]
    );
    assert!(reconciliation::calculate(&app, &r, &w, None).is_err());
}
#[test]
fn aggregate_negative_requires_audited_completeness_and_is_applied_once() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-04-01", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 1,
            adjustment_minutes: 180,
            reason: Some("Manual current-period estimate".into()),
        },
        "synthetic accepted estimate",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    let change = reconciliation::changes(&app, &old).unwrap();
    assert!(change.requires_complete);
    assert!(reconciliation::carry(&app, &old, &change.signature, false).is_err());
    reconciliation::carry(&app, &old, &change.signature, true).unwrap();
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    direct(&app, "2026-04-30T09:00", "2026-04-30T11:00");
    let result = reconciliation::calculate(&app, &next, &nw, None).unwrap();
    assert_eq!(result.week_totals_minutes, [-60, 0, 0, 0]);
    assert_eq!(result.previous_cycle_minutes, -180);
    submit(&app, &next, &nw);
    settle(&app, &next);
    let (third, tw) = period(&app, 3, "2026-05-27", 1);
    let outstanding = reconciliation::outstanding(&app, &third).unwrap();
    assert!(outstanding.is_empty());
    assert_eq!(
        reconciliation::calculate(&app, &third, &tw, None)
            .unwrap()
            .week_totals_minutes,
        [0; 4]
    );
    assert!(reconciliation::outstanding(&app, &third).unwrap().is_empty());
    assert_eq!(open(&app).unwrap().query_row("SELECT COUNT(*) FROM payroll_reconciliation_decisions WHERE kind='complete_actuals'",[],|r|r.get::<_,i64>(0)).unwrap(),1);
}
#[test]
fn concrete_settled_edit_creates_difference_without_blanket_completeness() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    let id = direct(&app, "2026-04-02T09:00", "2026-04-02T12:00");
    submit(&app, &r, &w);
    settle(&app, &r);
    reviewed_edit(
        &app,
        id,
        crate::direct_shift_repository::parse_shift_time("2026-04-02T09:00").unwrap(),
        crate::direct_shift_repository::parse_shift_time("2026-04-02T10:00").unwrap(),
        0,
        None,
        "changed",
    )
    .unwrap();
    reconciliation::sync_settled_corrections(&app, 1).unwrap();
    assert_eq!(
        open(&app)
            .unwrap()
            .query_row::<i64, _, _>("SELECT COUNT(*) FROM payroll_corrections", [], |r| r.get(0))
            .unwrap(),
        0
    );
    let change = reconciliation::changes(&app, &r).unwrap();
    reconciliation::carry(&app, &r, &change.signature, false).unwrap();
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    reconciliation::calculate(&app, &next, &nw, None).unwrap();
    assert_eq!(
        reconciliation::outstanding(&app, &next).unwrap()[0].minutes,
        -120
    );
    assert_eq!(open(&app).unwrap().query_row("SELECT COUNT(*) FROM payroll_reconciliation_decisions WHERE kind='complete_actuals'",[],|r|r.get::<_,i64>(0)).unwrap(),0);
}
#[test]
fn separate_corrections_consolidate_without_losing_components() {
    let cs = [120, -180, -60].map(|minutes| reconciliation::CorrectionApplication {
        public_holiday: false,
        id: minutes,
        minutes,
        date: None,
        rate_id: None,
        rate_date: None,
        rate: None,
        reason: "test".into(),
    });
    let mut result = crate::pay_rate_allocation::ReconciledPayrollHours {
        weeks: Default::default(),
        week_totals_minutes: [60, 0, 0, 0],
        previous_cycle_minutes: 0,
        snapshot_items: Vec::new(),
    };
    let applied = reconciliation::apply_balances(&mut result, &cs).unwrap();
    assert_eq!(result.week_totals_minutes, [-60, 0, 0, 0]);
    assert_eq!(applied, [(120, 120), (-180, -180), (-60, -60)]);
    assert_eq!(result.snapshot_items.iter().map(|item| item.worked_minutes).collect::<Vec<_>>(), [120, -180, -60]);
}
#[test]
fn notes_only_does_not_invalidate_candidate_but_new_shift_does() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    let id = direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    let path = candidate(&app, &r, &w);
    reviewed_edit(
        &app,
        id,
        crate::direct_shift_repository::parse_shift_time("2026-04-02T09:00").unwrap(),
        crate::direct_shift_repository::parse_shift_time("2026-04-02T10:00").unwrap(),
        0,
        Some("notes only"),
        "changed",
    )
    .unwrap();
    crate::payroll_snapshot_service::verify_candidate(
        &app.payroll_worked_item_repository,
        r.id,
        &path,
    )
    .unwrap();
    let recalculated = reconciliation::calculate(&app, &r, &w, None).unwrap();
    assert!(lifecycle::payroll_items_equal(
        &app.payroll_worked_item_repository
            .get_snapshot_items(r.id)
            .unwrap(),
        &recalculated.snapshot_items
    ));
    direct(&app, "2026-04-03T09:00", "2026-04-03T10:00");
    assert!(crate::payroll_snapshot_service::verify_candidate(
        &app.payroll_worked_item_repository,
        r.id,
        &path
    )
    .is_err());
    assert_eq!(
        app.payroll_worked_item_repository
            .snapshot_metadata(r.id)
            .unwrap()
            .unwrap()
            .state,
        SnapshotState::Candidate
    );
}

#[test]
fn migration_28_preserves_legacy_submission_facts_and_rolls_back_on_failure() {
    let db = db();
    crate::database::tests::remove_schema_28_fixture(&db);
    db.execute_batch("INSERT INTO payroll_timesheets(id,personal_assistant_id,payroll_year,cycle_number,created_at,updated_at) VALUES (1,1,'2026/27',1,'old','old');
        INSERT INTO payroll_timesheet_snapshot_states(payroll_timesheet_id,state,pdf_path,pdf_sha256,generated_at,submitted_at) VALUES (1,'submitted','retained.pdf','retained-digest','generated','submitted');
        INSERT INTO payroll_timesheet_worked_item_snapshots(id,payroll_timesheet_id,week_number,source_type,timesheet_id,work_date,worked_minutes,pay_rate_id,pay_rate_effective_date,total_hourly_rate,captured_at) VALUES (9,1,1,'imported_shift',42,'2026-04-02',90,1,'01/01/2026',12,'captured');
        CREATE TABLE payroll_duplicate_decisions(block INTEGER);").unwrap();
    assert!(migrate(&db).is_err());
    assert_eq!(
        db.query_row("SELECT version FROM schema_version", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        27
    );
    assert_eq!(
        db.query_row(
            "SELECT worked_minutes FROM payroll_timesheet_worked_item_snapshots WHERE id=9",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        90
    );
    db.execute("DROP TABLE payroll_duplicate_decisions", [])
        .unwrap();
    migrate(&db).unwrap();
    crate::database::create_schema(&db).unwrap();
    assert_eq!(
        db.query_row("SELECT version FROM schema_version", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        crate::database::CURRENT_SCHEMA_VERSION
    );
    let sid = lifecycle::latest(&db, 1).unwrap().unwrap();
    let items = lifecycle::items(&db, sid).unwrap();
    assert_eq!(items[0].timesheet_id, Some(42));
    assert_eq!(items[0].source_evidence, None);
    assert_eq!(items[0].direct_shift_id, None);
    assert_eq!(
        db.query_row("SELECT submitted_at FROM payroll_submissions", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "submitted"
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name LIKE 'payroll_timesheet_revision%'",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}
#[test]
fn paid_duplicate_replacement_reconciles_only_the_difference() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    submit(&app, &r, &w);
    settle(&app, &r);
    let replacement = direct(&app, "2026-04-02T09:00", "2026-04-02T11:00");
    let all = load(&app).unwrap();
    let g = preflight(&*open(&app).unwrap(), &all)
        .unwrap()
        .unresolved
        .remove(0);
    approve_group(
        &*open(&app).unwrap(),
        &all,
        &[(g.fingerprint, format!("direct:{replacement}"))],
    )
    .unwrap();
    let change = reconciliation::changes(&app, &r).unwrap();
    reconciliation::carry(&app, &r, &change.signature, false).unwrap();
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    let result = reconciliation::calculate(&app, &next, &nw, None).unwrap();
    assert_eq!(result.week_totals_minutes, [60, 0, 0, 0]);
    assert_eq!(reconciliation::outstanding(&app, &next).unwrap().len(), 2);
}
#[test]
fn mixed_imported_and_direct_selected_evidence_is_paid_once_with_historical_rates() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    app.repository
        .insert(&crate::models::TimesheetEntry {
            id: 0,
            pa_name: "Example PA".into(),
            personal_assistant_id: Some(1),
            start_time: "02 April 2026 at 09:00:00".into(),
            end_time: "02 April 2026 at 10:00:00".into(),
            break_minutes: 0,
            worked_minutes: 60,
            hourly_rate: 99.0,
            amount: 99.0,
            notes: Some("CSV evidence".into()),
        })
        .unwrap();
    let initial = reconciliation::calculate(&app, &r, &w, None).unwrap();
    assert_eq!(initial.week_totals_minutes, [60, 0, 0, 0]);
    assert_eq!(initial.snapshot_items[0].total_hourly_rate, Some(12.0));
    direct(&app, "2026-04-03T09:00", "2026-04-03T10:00");
    assert_eq!(
        reconciliation::calculate(&app, &r, &w, None)
            .unwrap()
            .week_totals_minutes,
        [120, 0, 0, 0]
    );
    direct(&app, "2026-04-02T09:30", "2026-04-02T10:30");
    let all = load(&app).unwrap();
    let group = preflight(&*open(&app).unwrap(), &all)
        .unwrap()
        .unresolved
        .remove(0);
    approve_group(
        &*open(&app).unwrap(),
        &all,
        &[(
            group.fingerprint,
            format!("imported:{}", app.repository.get_all_raw().unwrap()[0].id),
        )],
    )
    .unwrap();
    assert_eq!(
        reconciliation::calculate(&app, &r, &w, None)
            .unwrap()
            .week_totals_minutes,
        [120, 0, 0, 0]
    );
    assert_eq!(load(&app).unwrap().len(), 3);
}
#[test]
fn missing_historical_rate_is_not_fabricated() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    open(&app)
        .unwrap()
        .execute("DELETE FROM personal_assistant_pay_rates", [])
        .unwrap();
    assert!(reconciliation::calculate(&app, &r, &w, None)
        .unwrap_err()
        .to_string()
        .contains("No pay rate"));
}
#[test]
fn aggregate_carry_retains_actual_membership_without_adding_full_shift_again() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-04-01", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 1,
            adjustment_minutes: 60,
            reason: Some("Manual current-period estimate".into()),
        },
        "synthetic accepted estimate",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    direct(&app, "2026-04-02T09:00", "2026-04-02T11:00");
    let change = reconciliation::changes(&app, &old).unwrap();
    reconciliation::carry(&app, &old, &change.signature, false).unwrap();
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    let result = reconciliation::calculate(&app, &next, &nw, None).unwrap();
    assert_eq!(result.week_totals_minutes, [60, 0, 0, 0]);
    assert!(reconciliation::plan(&app, &next)
        .unwrap()
        .historical_reviews
        .is_empty());
}
#[test]
fn two_open_candidates_cannot_submit_the_same_historical_shift_twice() {
    let (_dir, app) = setup();
    let (first, fw) = period(&app, 2, "2026-04-29", 1);
    let (second, sw) = period(&app, 3, "2026-05-27", 1);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    let stale = candidate(&app, &second, &sw);
    submit(&app, &first, &fw);
    assert!(crate::payroll_snapshot_service::verify_candidate(
        &app.payroll_worked_item_repository,
        second.id,
        &stale
    )
    .is_err());
}

#[test]
fn direct_preparation_manual_adjustment_and_carry_still_reconcile_final_hours() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-04-01", 1);
    submit(&app, &old, &weeks);
    settle(&app, &old);
    direct(&app, "2026-04-02T09:00", "2026-04-02T12:00");
    let change = reconciliation::changes(&app, &old).unwrap();
    reconciliation::carry(&app, &old, &change.signature, false).unwrap();
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    direct(&app, "2026-04-30T09:00", "2026-04-30T11:00");
    app.payroll_worked_item_repository
        .set_manual_adjustment(
            next.id,
            &crate::payroll_worked_item_repository::ManualHoursAdjustment {
                week_number: 1,
                adjustment_minutes: -240,
                reason: Some("Explicit preparation correction".into()),
            },
            "test",
        )
        .unwrap();
    let result = reconciliation::calculate(&app, &next, &nw, None).unwrap();
    assert_eq!(result.week_totals_minutes, [60, 0, 0, 0]);
    for week in 1..=4 {
        assert_eq!(
            result
                .snapshot_items
                .iter()
                .filter(|i| i.week_number == week)
                .map(|i| i.worked_minutes)
                .sum::<i64>(),
            result.week_totals_minutes[(week - 1) as usize]
        );
    }
}
#[test]
fn pending_replacement_keeps_original_membership_reserved_elsewhere() {
    let (_dir, app) = setup();
    let (old, ow) = period(&app, 1, "2026-04-01", 1);
    let id = direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    submit(&app, &old, &ow);
    reviewed_edit(
        &app,
        id,
        crate::direct_shift_repository::parse_shift_time("2026-04-02T09:00").unwrap(),
        crate::direct_shift_repository::parse_shift_time("2026-04-02T11:00").unwrap(),
        0,
        None,
        "test",
    )
    .unwrap();
    save_amendment(&app, &old, 2.0);
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    assert_eq!(
        reconciliation::calculate(&app, &next, &nw, None)
            .unwrap()
            .week_totals_minutes,
        [0; 4]
    );
}
#[test]
fn indeterminate_payslip_is_not_settled_and_refuses_reconciliation() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    app.payroll_timesheet_email_repository
        .protect_payslip_for_send(1, "2026/27", 1, "attempt")
        .unwrap();
    assert_eq!(
        lifecycle::stage(&*open(&app).unwrap(), &r).unwrap(),
        Stage::Indeterminate
    );
    assert!(reconciliation::calculate(&app, &r, &w, None).is_err());
}

#[test]
fn individual_then_aggregate_negative_differences_are_not_counted_twice() {
    let (_dir, app) = setup();
    let (r, w) = period(&app, 1, "2026-04-01", 1);
    let id = direct(&app, "2026-04-02T09:00", "2026-04-02T11:00");
    app.payroll_worked_item_repository
        .set_manual_adjustment(
            r.id,
            &crate::payroll_worked_item_repository::ManualHoursAdjustment {
                week_number: 1,
                adjustment_minutes: 180,
                reason: Some("Estimated portion".into()),
            },
            "test",
        )
        .unwrap();
    submit(&app, &r, &w);
    settle(&app, &r);
    reviewed_edit(
        &app,
        id,
        crate::direct_shift_repository::parse_shift_time("2026-04-02T09:00").unwrap(),
        crate::direct_shift_repository::parse_shift_time("2026-04-02T10:00").unwrap(),
        0,
        None,
        "changed",
    )
    .unwrap();
    reconciliation::sync_settled_corrections(&app, 1).unwrap();
    let change = reconciliation::changes(&app, &r).unwrap();
    assert_eq!(change.components.len(), 1);
    assert!(change.components[0].aggregate);
    assert_eq!(change.components[0].minutes, -240);
    assert!(change.requires_complete);

    // An older build could have posted the retained shift's -60 separately.
    // The weekly proposal must credit that ledger entry rather than repeat it.
    let db = open(&app).unwrap();
    let sid = lifecycle::latest(&db, r.id).unwrap().unwrap();
    let key = format!("submission:{sid}:direct:{id}|fictional-prior-approval|0");
    db.execute(
        "INSERT INTO payroll_corrections
            (personal_assistant_id,origin_payroll_timesheet_id,submission_id,evidence_key,
             source,source_id,work_date,minutes,reason,created_at)
         VALUES (1,?1,?2,?3,'direct',?4,'2026-04-02',-60,'fictional prior approval','fixture')",
        rusqlite::params![r.id, sid, key, id],
    ).unwrap();
    let change = reconciliation::changes(&app, &r).unwrap();
    assert_eq!(
        change
            .components
            .iter()
            .filter(|c| c.aggregate)
            .map(|c| c.minutes)
            .sum::<i64>(),
        -180
    );
    reconciliation::carry(&app, &r, &change.signature, true).unwrap();
    let (next, _) = period(&app, 2, "2026-04-29", 1);
    assert_eq!(
        reconciliation::outstanding(&app, &next)
            .unwrap()
            .iter()
            .map(|c| c.minutes)
            .sum::<i64>(),
        -240
    );
}

#[test]
fn retained_legacy_import_membership_uses_matching_original_intervals_without_fabrication() {
    let (_dir, app) = setup();
    let (old, w) = period(&app, 1, "2026-04-01", 1);
    app.repository
        .insert(&crate::models::TimesheetEntry {
            id: 0,
            pa_name: "Example PA".into(),
            personal_assistant_id: Some(1),
            start_time: "02 April 2026 at 09:00:00".into(),
            end_time: "02 April 2026 at 10:00:00".into(),
            break_minutes: 0,
            worked_minutes: 60,
            hourly_rate: 12.0,
            amount: 12.0,
            notes: None,
        })
        .unwrap();
    submit(&app, &old, &w);
    settle(&app, &old);
    let db = open(&app).unwrap();
    db.execute(
        "UPDATE payroll_submission_items SET source_evidence=NULL",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE payroll_timesheet_worked_item_snapshots SET source_evidence=NULL",
        [],
    )
    .unwrap();
    direct(&app, "2026-04-03T09:00", "2026-04-03T10:00");
    let change = reconciliation::changes(&app, &old).unwrap();
    reconciliation::carry(&app, &old, &change.signature, false).unwrap();
    let (next, nw) = period(&app, 2, "2026-04-29", 1);
    assert!(reconciliation::plan(&app, &next)
        .unwrap()
        .historical_reviews
        .is_empty());
    assert_eq!(
        reconciliation::calculate(&app, &next, &nw, None)
            .unwrap()
            .week_totals_minutes,
        [60, 0, 0, 0]
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM payroll_submission_items WHERE source_evidence IS NOT NULL",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
}

fn restore_schema_28(db: &Connection) {
    crate::database::tests::remove_schema_32_fixture(db);
    db.execute_batch("DROP TABLE payroll_legacy_cutover; DROP TABLE payroll_legacy_evidence; DROP TABLE payroll_legacy_settlements; UPDATE schema_version SET version=28;").unwrap();
}
fn write_cutover(
    app: &Application,
    evidence: Vec<WorkEvidence>,
    settled: Vec<legacy_baseline::Settlement>,
) {
    let inventory = legacy_baseline::Inventory {
        provenance: "Operator-verified pre-cutover inventory; no migration timestamp inferred"
            .into(),
        evidence,
        settled,
    };
    std::fs::write(
        legacy_baseline::inventory_path(&*open(app).unwrap())
            .unwrap()
            .unwrap(),
        toml::to_string(&inventory).unwrap(),
    )
    .unwrap();
}
#[test]
fn migration_29_repairs_live_shape_preserves_duplicate_and_excludes_post_cutover_six() {
    let (_dir, app) = setup();
    let (old, _) = period(&app, 1, "2026-04-01", 1);
    settle(&app, &old);
    let (next, _) = period(&app, 5, "2026-07-22", 1);
    for day in 2..=7 {
        direct(
            &app,
            &format!("2026-04-{day:02}T09:00"),
            &format!("2026-04-{day:02}T10:00"),
        );
    }
    let db = open(&app).unwrap();
    // Both ordinary and duplicate candidates remain original evidence.
    db.execute("UPDATE direct_shifts SET start_time='2026-04-02T09:15',end_time='2026-04-02T10:15' WHERE id=2",[]).unwrap();
    let all = load(&app).unwrap();
    let group = groups(&all).unwrap().remove(0);
    approve_group(&db, &all, &[(group.fingerprint.clone(), all[0].key())]).unwrap();
    let decisions: String = db
        .query_row(
            "SELECT decided_at FROM payroll_duplicate_decisions",
            [],
            |r| r.get(0),
        )
        .unwrap();
    restore_schema_28(&db);
    write_cutover(
        &app,
        all.into_iter().filter(|e| e.id <= 5).collect(),
        vec![legacy_baseline::Settlement {
            record: old.id,
            sent_at: "2026-04-30T10:00:00Z".into(),
        }],
    );
    crate::database::create_schema(&db).unwrap();
    drop(db);
    // Restart/idempotent migration does not absorb later evidence or reset choices.
    let db = open(&app).unwrap();
    crate::database::create_schema(&db).unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM payroll_legacy_evidence", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        5
    );
    assert_eq!(
        db.query_row(
            "SELECT decided_at FROM payroll_duplicate_decisions WHERE invalidated_at IS NULL",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        decisions
    );
    assert!(preflight(&db, &load(&app).unwrap())
        .unwrap()
        .unresolved
        .is_empty());
    let plan = reconciliation::plan(&app, &next).unwrap();
    assert!(plan.work.is_empty());
    assert_eq!(plan.historical_reviews.len(), 1);
    assert_eq!(plan.historical_reviews[0].evidence.id, 6);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM payroll_reconciliation_decisions",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM payroll_corrections", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM payroll_submission_items", [], |r| r
            .get::<_, i64>(
            0
        ))
        .unwrap(),
        0
    );
    // Baseline does not disable duplicate review; new overlapping evidence reopens it.
    direct(&app, "2026-04-02T09:30", "2026-04-02T10:30");
    assert_eq!(
        preflight(&db, &load(&app).unwrap())
            .unwrap()
            .unresolved
            .len(),
        1
    );
}
#[test]
fn migration_29_pre_cutover_unsettled_evidence_is_not_paid_and_later_settlement_is_not_baselined() {
    let (_dir, app) = setup();
    let (old, _) = period(&app, 1, "2026-04-01", 1);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    let (next, _) = period(&app, 5, "2026-07-22", 1);
    let db = open(&app).unwrap();
    restore_schema_28(&db);
    write_cutover(&app, load(&app).unwrap(), vec![]);
    crate::database::create_schema(&db).unwrap();
    assert_eq!(reconciliation::plan(&app, &next).unwrap().work.len(), 1);
    settle(&app, &old);
    assert_eq!(
        reconciliation::plan(&app, &next)
            .unwrap()
            .historical_reviews
            .len(),
        1
    );
}
#[test]
fn migration_29_invalid_inventory_rolls_back_and_unknown_28_never_guesses() {
    let (_dir, app) = setup();
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    let db = open(&app).unwrap();
    restore_schema_28(&db);
    let mut evidence = load(&app).unwrap();
    evidence[0].minutes += 1;
    write_cutover(&app, evidence, vec![]);
    assert!(crate::database::create_schema(&db).is_err());
    assert_eq!(
        db.query_row("SELECT version FROM schema_version", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        28
    );
    std::fs::remove_file(legacy_baseline::inventory_path(&db).unwrap().unwrap()).unwrap();
    crate::database::create_schema(&db).unwrap();
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM payroll_legacy_evidence", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}
#[test]
fn migration_29_pre_28_upgrade_captures_inventory_once_and_material_edits_reassess() {
    let (_dir, app) = setup();
    let (old, _) = period(&app, 1, "2026-04-01", 1);
    settle(&app, &old);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    let (next, _) = period(&app, 5, "2026-07-22", 1);
    let db = open(&app).unwrap();
    crate::database::tests::remove_schema_28_fixture(&db);
    crate::database::create_schema(&db).unwrap();
    assert!(reconciliation::plan(&app, &next)
        .unwrap()
        .historical_reviews
        .is_empty());
    db.execute(
        "UPDATE direct_shifts SET notes='descriptive only' WHERE id=1",
        [],
    )
    .unwrap();
    assert!(reconciliation::plan(&app, &next)
        .unwrap()
        .historical_reviews
        .is_empty());
    db.execute(
        "UPDATE direct_shifts SET end_time='2026-04-02T11:00' WHERE id=1",
        [],
    )
    .unwrap();
    assert_eq!(
        reconciliation::plan(&app, &next)
            .unwrap()
            .historical_reviews
            .len(),
        1
    );
}

#[test]
fn migration_29_imported_baseline_preserves_totals_but_later_import_requires_review() {
    let (_dir, app) = setup();
    let (old, _) = period(&app, 1, "2026-04-01", 1);
    settle(&app, &old);
    let (next, _) = period(&app, 5, "2026-07-22", 1);
    let db = open(&app).unwrap();
    db.execute(
        "UPDATE payroll_timesheet_weeks SET worked_hours=17.5 WHERE payroll_timesheet_id=?1",
        [old.id],
    )
    .unwrap();
    db.execute_batch("INSERT INTO timesheets (id,personal_assistant_id,pa_name,start_time,end_time,break_minutes,worked_minutes,hourly_rate,amount,notes) VALUES (1,1,'Example PA','2026-04-02T09:00','2026-04-02T10:00',0,60,12,12,'original');").unwrap();
    restore_schema_28(&db);
    write_cutover(
        &app,
        load(&app).unwrap(),
        vec![legacy_baseline::Settlement {
            record: old.id,
            sent_at: "2026-04-30T10:00:00Z".into(),
        }],
    );
    crate::database::create_schema(&db).unwrap();
    let plan = reconciliation::plan(&app, &next).unwrap();
    assert!(plan.historical_reviews.is_empty());
    assert!(plan.work.is_empty());
    reconciliation::sync_settled_corrections(&app, 1).unwrap();
    assert!(reconciliation::changes(&app, &old)
        .unwrap()
        .components
        .is_empty());
    assert_eq!(
        db.query_row(
            "SELECT SUM(worked_hours) FROM payroll_timesheet_weeks WHERE payroll_timesheet_id=?1",
            [old.id],
            |r| r.get::<_, f64>(0)
        )
        .unwrap(),
        70.0
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM payroll_corrections", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    db.execute_batch("INSERT INTO timesheets (id,personal_assistant_id,pa_name,start_time,end_time,break_minutes,worked_minutes,hourly_rate,amount) VALUES (2,1,'Example PA','2026-04-03T09:00','2026-04-03T10:00',0,60,12,12);").unwrap();
    crate::database::create_schema(&db).unwrap();
    let plan = reconciliation::plan(&app, &next).unwrap();
    assert_eq!(plan.historical_reviews.len(), 1);
    assert_eq!(plan.historical_reviews[0].evidence.key(), "imported:2");
}

fn rounding_sources(app: &Application) {
    direct(app, "2026-04-02T19:26", "2026-04-02T20:00");
    open(app).unwrap().execute_batch("INSERT INTO timesheets (id,personal_assistant_id,pa_name,start_time,end_time,break_minutes,worked_minutes,hourly_rate,amount) VALUES (1,1,'Example PA','2026-04-02T20:00','2026-04-02T20:34',0,34,12,6.8);").unwrap();
}
#[test]
fn shared_rounding_preserves_both_raw_sources_and_exact_duplicate_intervals() {
    for (increment, direction, expected) in [
        (15, "Up", 45),
        (15, "Down", 30),
        (10, "Up", 40),
        (10, "Down", 30),
        (1, "Up", 34),
        (1, "Down", 34),
        (5, "Up", 35),
        (5, "Down", 30),
        (30, "Up", 60),
        (30, "Down", 30),
        (60, "Up", 60),
        (60, "Down", 0),
    ] {
        for late in [false, true] {
            let (_dir, mut app) = setup();
            app.context.config.payroll.rounding_minutes = increment;
            app.context.config.payroll.rounding_direction = direction.into();
            rounding_sources(&app);
            let raw = load(&app).unwrap();
            assert!(raw.iter().all(|e| e.minutes == 34));
            // Rounding the first duration to 45 minutes must not create an overlap.
            assert!(groups(&raw).unwrap().is_empty());
            let (record, weeks) = period(
                &app,
                if late { 5 } else { 1 },
                if late { "2026-07-22" } else { "2026-04-01" },
                1,
            );
            let result = reconciliation::calculate(&app, &record, &weeks, None).unwrap();
            assert_eq!(result.week_totals_minutes, [2 * expected, 0, 0, 0]);
            assert_eq!(
                result.previous_cycle_minutes,
                if late { 2 * expected } else { 0 }
            );
            assert_eq!(result.snapshot_items.len(), 2);
            for item in result.snapshot_items {
                assert_eq!(item.worked_minutes, expected);
                let source: WorkEvidence =
                    toml::from_str(item.source_evidence.as_deref().unwrap()).unwrap();
                assert_eq!(source.minutes, 34);
                assert!(raw.contains(&source));
            }
            assert_eq!(load(&app).unwrap(), raw);
            // A genuine one-minute overlap is still a duplicate even with Down rounding.
            let mut overlapping = raw.clone();
            overlapping[0].start = "2026-04-02T19:59:00".into();
            assert_eq!(groups(&overlapping).unwrap().len(), 1);
        }
    }
}
#[test]
fn rounding_changes_do_not_recalculate_submitted_settled_or_correction_history() {
    let (_dir, mut app) = setup();
    rounding_sources(&app);
    let (old, weeks) = period(&app, 1, "2026-04-01", 1);
    app.context.config.payroll.rounding_minutes = 15;
    app.context.config.payroll.rounding_direction = "Up".into();
    submit(&app, &old, &weeks);
    let db = open(&app).unwrap();
    let sid = lifecycle::latest(&db, old.id).unwrap().unwrap();
    let submitted = lifecycle::items(&db, sid).unwrap();
    assert!(submitted.iter().all(|i| i.worked_minutes == 45));
    assert!(reconciliation::changes(&app, &old)
        .unwrap()
        .components
        .is_empty());
    app.context.config.payroll.rounding_direction = "Down".into();
    assert!(reconciliation::calculate(&app, &old, &weeks, None).is_err());
    assert!(reconciliation::changes(&app, &old)
        .unwrap()
        .components
        .is_empty());
    settle(&app, &old);
    assert!(reconciliation::calculate(&app, &old, &weeks, None).is_err());
    let (next, nw) = period(&app, 5, "2026-07-22", 1);
    assert_eq!(
        reconciliation::calculate(&app, &next, &nw, None)
            .unwrap()
            .week_totals_minutes,
        [0; 4]
    );
    assert_eq!(lifecycle::items(&db, sid).unwrap(), submitted);
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM payroll_corrections", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    // Existing corrections are already payable values, not new raw shifts.
    db.execute("INSERT INTO payroll_corrections(personal_assistant_id,origin_payroll_timesheet_id,evidence_key,minutes,reason,created_at) VALUES (1,?1,'retained-correction',7,'retained','original')",[old.id]).unwrap();
    assert_eq!(
        reconciliation::calculate(&app, &next, &nw, None)
            .unwrap()
            .week_totals_minutes,
        [7, 0, 0, 0]
    );
    assert_eq!(
        db.query_row("SELECT minutes FROM payroll_corrections", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        7
    );
}

fn reviewed_edit(
    app: &Application,
    id: i64,
    start: chrono::NaiveDateTime,
    end: chrono::NaiveDateTime,
    break_minutes: i64,
    notes: Option<&str>,
    at: &str,
) -> std::result::Result<
    crate::direct_shift_repository::DirectShift,
    crate::direct_shift_repository::DirectShiftError,
> {
    let before = app
        .direct_shift_repository
        .get_including_deleted(id)?
        .unwrap();
    let db = open(app).unwrap();
    let review =
        crate::shift_changes::direct_review(&db, &before, start, end, break_minutes, notes)
            .unwrap();
    app.direct_shift_repository.edit_completed_reviewed(
        &before,
        start,
        end,
        break_minutes,
        notes,
        at,
        "Reviewed regression correction",
        &review.signature,
    )
}
fn approve_group(
    db: &Connection,
    all: &[WorkEvidence],
    selections: &[(String, String)],
) -> Result<()> {
    let groups = crate::shift_changes::linked_groups(db, all)?;
    let mut reviews = std::collections::BTreeMap::new();
    for g in groups {
        reviews.insert(
            g.fingerprint.clone(),
            crate::shift_changes::group_review(db, &g)?.signature,
        );
    }
    resolve_reviewed(db, all, selections, &reviews)
}

#[path = "stage4_tests.rs"]
mod stage4_tests;

#[path = "stage7_tests.rs"]
mod stage7_tests;

fn carry_review_frame(
    ctx: &egui::Context,
    review: &mut review_ui::ReviewUi,
    app: &Application,
    record: &PayrollTimesheet,
    events: Vec<egui::Event>,
    preparation_dirty: bool,
) -> (bool, Vec<(String, egui::Rect)>) {
    fn labels(shape: &egui::Shape, found: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => found.push((
                text.galley.text().into(),
                egui::Rect::from_min_size(text.pos, text.galley.size()),
            )),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    labels(shape, found);
                }
            }
            _ => {}
        }
    }
    let mut changed = false;
    let output = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000., 1000.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                changed = review.show_pa(ui, app, record, "Synthetic PA", preparation_dirty);
            });
        },
    );
    let mut found = Vec::new();
    for shape in &output.shapes {
        labels(&shape.shape, &mut found);
    }
    (changed, found)
}
fn click_carry_review(
    ctx: &egui::Context,
    review: &mut review_ui::ReviewUi,
    app: &Application,
    record: &PayrollTimesheet,
    label: &str,
    preparation_dirty: bool,
) -> bool {
    let (_, labels) = carry_review_frame(ctx, review, app, record, vec![], preparation_dirty);
    let pos = labels
        .iter()
        .find(|(text, _)| text == label)
        .expect(label)
        .1
        .center();
    let mut changed = false;
    for pressed in [true, false] {
        changed |= carry_review_frame(
            ctx,
            review,
            app,
            record,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
            preparation_dirty,
        )
        .0;
    }
    changed
}
fn refresh_carry_review(
    review: &mut review_ui::ReviewUi,
    app: &Application,
    record: &PayrollTimesheet,
) {
    let db = open(app).unwrap();
    let raw = load_for_pa(&db, record.personal_assistant_id).unwrap();
    let pre = preflight_for_pa(&db, &raw, record.personal_assistant_id).unwrap();
    review.refresh_record(app, record, false, &pre).unwrap();
}

#[test]
fn carry_review_ui_requires_completeness_and_retains_settled_totals() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-04-01", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 1,
            adjustment_minutes: 180,
            reason: Some("Manual current-period estimate".into()),
        },
        "synthetic accepted estimate",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    let db = open(&app).unwrap();
    let ctx = egui::Context::default();
    let mut review = review_ui::ReviewUi::default();
    refresh_carry_review(&mut review, &app, &old);
    for _ in 0..3 {
        carry_review_frame(&ctx, &mut review, &app, &old, vec![], false);
    }
    assert!(!click_carry_review(
        &ctx,
        &mut review,
        &app,
        &old,
        "Carry correction forward",
        false
    ));
    assert_eq!(
        db.query_row::<i64, _, _>("SELECT COUNT(*) FROM payroll_corrections", [], |r| r.get(0))
            .unwrap(),
        0
    );
    click_carry_review(
        &ctx,
        &mut review,
        &app,
        &old,
        "I confirm actual evidence for the displayed aggregate reconciliation is complete",
        false,
    );
    assert!(!click_carry_review(
        &ctx,
        &mut review,
        &app,
        &old,
        "Carry correction forward",
        true
    ));
    assert!(click_carry_review(
        &ctx,
        &mut review,
        &app,
        &old,
        "Carry correction forward",
        false
    ));
    assert_eq!(
        db.query_row::<i64, _, _>(
            "SELECT COUNT(*) FROM payroll_reconciliation_decisions WHERE kind='complete_actuals'",
            [],
            |r| r.get(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(db.query_row::<f64,_,_>("SELECT worked_hours FROM payroll_timesheet_weeks WHERE payroll_timesheet_id=?1 AND week_number=1", [old.id], |r|r.get(0)).unwrap(), 3.);
    assert_eq!(lifecycle::stage(&db, &old).unwrap(), Stage::Settled);
    let (_, labels) = carry_review_frame(&ctx, &mut review, &app, &old, vec![], false);
    assert!(!labels
        .iter()
        .any(|(text, _)| text == "Carry correction forward"));
    let (next, dates) = period(&app, 2, "2026-04-29", 1);
    direct(&app, "2026-04-30T09:00", "2026-04-30T11:00");
    let result = reconciliation::calculate(&app, &next, &dates, None).unwrap();
    assert_eq!(result.week_totals_minutes, [-60, 0, 0, 0]);
    assert_eq!(result.previous_cycle_minutes, -180);
}

#[test]
fn carry_review_ui_rejects_stale_evidence_then_carries_without_resubmitting() {
    for settled in [false, true] {
        let (_dir, app) = setup();
        let (record, dates) = period(&app, 1, "2026-04-01", 1);
        let shift = direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
        submit(&app, &record, &dates);
        if settled {
            settle(&app, &record);
        }
        let db = open(&app).unwrap();
        let original = lifecycle::latest(&db, record.id).unwrap().unwrap();
        let edit = |end: &str| {
            reviewed_edit(
                &app,
                shift,
                crate::direct_shift_repository::parse_shift_time("2026-04-02T09:00").unwrap(),
                crate::direct_shift_repository::parse_shift_time(end).unwrap(),
                0,
                None,
                "Synthetic reviewed correction",
            )
            .unwrap()
        };
        edit("2026-04-02T11:00");
        let ctx = egui::Context::default();
        let mut review = review_ui::ReviewUi::default();
        refresh_carry_review(&mut review, &app, &record);
        for _ in 0..3 {
            carry_review_frame(&ctx, &mut review, &app, &record, vec![], false);
        }
        edit("2026-04-02T12:00");
        assert!(!click_carry_review(
            &ctx,
            &mut review,
            &app,
            &record,
            "Carry correction forward",
            false
        ));
        let (_, labels) = carry_review_frame(&ctx, &mut review, &app, &record, vec![], false);
        assert!(labels
            .iter()
            .any(|(text, _)| text.contains("refresh before deciding")));
        refresh_carry_review(&mut review, &app, &record);
        assert!(click_carry_review(
            &ctx,
            &mut review,
            &app,
            &record,
            "Carry correction forward",
            false
        ));
        assert_eq!(lifecycle::latest(&db, record.id).unwrap(), Some(original));
        assert_eq!(
            lifecycle::items(&db, original).unwrap()[0].worked_minutes,
            60
        );
        assert_eq!(
            lifecycle::stage(&db, &record).unwrap(),
            if settled {
                Stage::Settled
            } else {
                Stage::Submitted
            }
        );
        assert_eq!(
            db.query_row::<i64, _, _>("SELECT SUM(minutes) FROM payroll_corrections", [], |r| r
                .get(0))
                .unwrap(),
            120
        );
        let (_, labels) = carry_review_frame(&ctx, &mut review, &app, &record, vec![], false);
        assert!(!labels
            .iter()
            .any(|(text, _)| text == "Carry correction forward"));
    }
}

#[test]
fn configurable_csv_methods_round_once_per_shift_without_rewriting_sources() {
    for (method, raw, payable) in [
        (crate::csv_import::HoursMethod::WorkedHours, 17, 30),
        (crate::csv_import::HoursMethod::WorkedHoursMinusBreak, 7, 15),
        (crate::csv_import::HoursMethod::EndMinusStartMinusBreak, 24, 30),
        (crate::csv_import::HoursMethod::EndMinusStart, 34, 45),
    ] {
        let (_dir, mut app) = setup();
        app.context.config.csv_import.hours_method = method;
        app.context.config.payroll.rounding_minutes = 15;
        app.context.config.payroll.rounding_direction = "Up".into();
        let (record, weeks) = period(&app, 1, "2026-04-01", 1);
        let input = crate::paths::expand_path(&app.context.config.folders.csv_import);
        std::fs::create_dir_all(&input).unwrap();
        let bytes=b"period\nPA,Start,End,Break,Worked\nExample PA,2 April 2026 at 09:00,2 April 2026 at 09:34,0h 10m,0h 17m\nExample PA,2 April 2026 at 10:00,2 April 2026 at 10:34,0h 10m,0h 17m\n";
        std::fs::write(input.join("stage1.csv"), bytes).unwrap();
        let imported = app.create_import_service().run().unwrap();
        assert_eq!(imported.rows_imported, 2, "{:?}", imported.failure_messages);
        let original = app.repository.get_all_raw().unwrap();
        assert!(original.iter().all(|e| e.worked_minutes == raw));
        for _ in 0..2 {
            let result = reconciliation::calculate(&app, &record, &weeks, None).unwrap();
            assert_eq!(result.week_totals_minutes, [2 * payable, 0, 0, 0]);
            assert!(result
                .snapshot_items
                .iter()
                .all(|i| i.worked_minutes == payable));
            assert_eq!(
                crate::pay_rate_allocation::format_total_minutes(result.week_totals_minutes[0]),
                match payable { 15 => "0.5", 30 => "1", _ => "1.5" }
            );
        }
        assert!(app
            .repository
            .get_all_raw()
            .unwrap()
            .iter()
            .all(|e| e.worked_minutes == raw));
        assert_eq!(std::fs::read(&imported.archived_paths[0]).unwrap(), bytes);
        submit(&app, &record, &weeks);
        let db = open(&app).unwrap();
        let sid = lifecycle::latest(&db, record.id).unwrap().unwrap();
        let submitted = lifecycle::items(&db, sid).unwrap();
        app.context.config.csv_import.hours_method = crate::csv_import::HoursMethod::EndMinusStart;
        app.context.config.payroll.rounding_direction = "Down".into();
        assert!(reconciliation::calculate(&app, &record, &weeks, None).is_err());
        assert_eq!(lifecycle::items(&db, sid).unwrap(), submitted);
        assert!(reconciliation::changes(&app, &record)
            .unwrap()
            .components
            .is_empty());
    }
}

#[test]
fn manual_preparation_leaves_seven_reviews_open_and_carries_only_selected_balances() {
    use super::manual_preparation;
    let (_dir, app) = setup();
    let (old, _) = period(&app, 1, "2026-04-01", 1);
    settle(&app, &old);
    for day in 15..=21 {
        direct(
            &app,
            &format!("2026-04-{day}T09:00"),
            &format!("2026-04-{day}T10:00"),
        );
    }
    direct(&app, "2026-05-01T09:00", "2026-05-01T11:00");
    let (current, weeks) = period(&app, 2, "2026-04-29", 1);
    let db = open(&app).unwrap();
    db.execute(
        "INSERT INTO payroll_corrections(personal_assistant_id,origin_payroll_timesheet_id,evidence_key,work_date,minutes,reason,created_at)
         VALUES(1,?1,'fictional-existing-carry','2026-04-08',30,'Verified synthetic balance','test')",
        [old.id],
    ).unwrap();
    let correction_id = db.last_insert_rowid();
    assert_eq!(
        reconciliation::plan(&app, &current)
            .unwrap()
            .historical_reviews
            .len(),
        7
    );
    let ordinary = reconciliation::calculate_for_generation(&app, &current, &weeks, None).unwrap();
    assert_eq!(ordinary.week_totals_minutes, [150, 0, 0, 0]);
    assert_eq!(ordinary.previous_cycle_minutes, 30);

    let mut review_ui = review_ui::ReviewUi::default();
    let evidence = load_for_pa(&db, 1).unwrap();
    let pre = preflight_for_pa(&db, &evidence, 1).unwrap();
    review_ui
        .refresh_record(&app, &current, false, &pre)
        .unwrap();
    let ctx = egui::Context::default();
    let label = "Open manual preparation";
    let (button, _) = crate::gui_controls::acceptance::frame(
        &ctx,
        vec![],
        |ui| review_ui.show_manual(ui, &app, &current),
        label,
    );
    for pressed in [true, false] {
        let _ = crate::gui_controls::acceptance::frame(
            &ctx,
            vec![
                egui::Event::PointerMoved(button),
                egui::Event::PointerButton {
                    pos: button,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
            |ui| review_ui.show_manual(ui, &app, &current),
            if pressed {
                label
            } else {
                "Final worked hours: 2"
            },
        );
    }

    let preview = manual_preparation::preview(&app, &current, &weeks).unwrap();
    assert_eq!(preview.actual, [120, 0, 0, 0]);
    let totals = [150, 45, 0, 0];
    assert!(manual_preparation::save(&app, &current, &weeks, &preview, totals, &[9999]).is_err());
    manual_preparation::save(&app, &current, &weeks, &preview, totals, &[]).unwrap();
    let generated = reconciliation::calculate_for_generation(&app, &current, &weeks, None).unwrap();
    assert_eq!(generated.week_totals_minutes, totals);
    assert_eq!(generated.previous_cycle_minutes, 0);
    assert_eq!(
        generated
            .snapshot_items
            .iter()
            .filter(|item| item.direct_shift_id.is_some())
            .count(),
        1
    );

    let preview = manual_preparation::preview(&app, &current, &weeks).unwrap();
    manual_preparation::save(&app, &current, &weeks, &preview, totals, &[correction_id]).unwrap();
    let generated = reconciliation::calculate_for_generation(&app, &current, &weeks, None).unwrap();
    assert_eq!(generated.week_totals_minutes, [180, 45, 0, 0]);
    assert_eq!(generated.previous_cycle_minutes, 30);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM payroll_correction_applications",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        1
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM payroll_reconciliation_decisions",
            [],
            |row| row.get::<_, i64>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        reconciliation::plan(&app, &current)
            .unwrap()
            .historical_reviews
            .len(),
        7
    );

    direct(&app, "2026-05-02T09:00", "2026-05-02T10:00");
    assert!(reconciliation::calculate_for_generation(&app, &current, &weeks, None).is_err());
    assert!(manual_preparation::save(&app, &current, &weeks, &preview, totals, &[]).is_err());
}

#[test]
fn stage2a_business_examples_deduction_stays_in_week_one() {
    let deduction = reconciliation::CorrectionApplication {
        public_holiday: false,
        id: 1,
        minutes: -960,
        date: None,
        rate_id: None,
        rate_date: None,
        rate: None,
        reason: "synthetic confirmed deduction".into(),
    };
    let mut hours = crate::pay_rate_allocation::ReconciledPayrollHours {
        weeks: Default::default(),
        week_totals_minutes: [720, 180, 0, 0],
        previous_cycle_minutes: 0,
        snapshot_items: Vec::new(),
    };
    assert_eq!(
        reconciliation::apply_balances(&mut hours, &[deduction]).unwrap(),
        [(1, -960)]
    );
    assert_eq!(hours.week_totals_minutes, [-240, 180, 0, 0]);
    assert_eq!(hours.previous_cycle_minutes, -960);
}

#[path = "stage2c_revised_tests.rs"]
mod stage2c_revised_tests;

#[test]
fn settled_aggregate_with_nine_later_rows_below_accepted_totals_needs_no_review() {
    let (dir, mut app) = setup();
    app.context.config.folders.payslip_folder = dir.path().join("payslips");
    let (historical, dates) = period(&app, 1, "2026-04-01", 1);
    for week in [3, 4] {
        app.payroll_worked_item_repository.set_manual_adjustment(
            historical.id,
            &crate::payroll_worked_item_repository::ManualHoursAdjustment {
                week_number: week,
                adjustment_minutes: 600,
                reason: None,
            },
            "synthetic",
        ).unwrap();
    }
    submit(&app, &historical, &dates);
    let schedule = app.payroll_schedule_repository.get_for_year_and_cycle("2026/27", 1)
        .unwrap().unwrap();
    let filename = crate::payroll_file_naming::payslip_filename("Example PA", &schedule).unwrap();
    let pdf = dir.path().join(filename);
    stage2c_revised_tests::synthetic_pdf(&pdf, &["Synthetic payslip", "Total Payments 250.00"]);
    assert_eq!(app.import_payroll_documents(&pdf, Some(&schedule)).unwrap().payslips_imported, 1);
    settle(&app, &historical);
    let (latest, latest_dates) = period(&app, 2, "2026-04-29", 1);
    let db = open(&app).unwrap();
    for day in 15..=23 {
        db.execute(
            "INSERT INTO timesheets(personal_assistant_id,pa_name,start_time,end_time,break_minutes,worked_minutes,hourly_rate,amount)
             VALUES (1,'Example PA',?1,?2,0,60,12,12)",
            params![format!("2026-04-{day}T09:00:00"), format!("2026-04-{day}T10:00:00")],
        ).unwrap();
        db.execute(
            "INSERT INTO shift_change_events(source,source_id,before_evidence,after_evidence,reason,review_signature,recorded_at,actor)
             VALUES ('imported',?1,'','synthetic','New CSV evidence','synthetic-batch','2026-05-15T09:00:00Z','local_employer')",
            [db.last_insert_rowid()],
        ).unwrap();
    }
    submit(&app, &latest, &latest_dates);
    let (next, next_dates) = period(&app, 3, "2026-05-27", 1);
    let prior = lifecycle::latest(&db, historical.id).unwrap().unwrap();
    let before = lifecycle::weeks(&db, prior).unwrap().iter().map(|w| w.worked_hours).collect::<Vec<_>>();
    let plan = reconciliation::plan(&app, &next).unwrap();
    assert_eq!(plan.historical_reviews.len(), 0);
    assert!(plan.work.is_empty());
    assert!(plan.notices.is_empty());
    assert_eq!(reconciliation::calculate(&app, &next, &next_dates, None).unwrap().week_totals_minutes, [0; 4]);
    assert_eq!(lifecycle::weeks(&db, prior).unwrap().iter().map(|w| w.worked_hours).collect::<Vec<_>>(), before);
    assert_eq!(db.query_row("SELECT COUNT(*) FROM payroll_reconciliation_decisions", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
}

#[test]
fn historical_dismissal_is_distinct_persistent_and_financially_inert() {
    let (_dir, app) = setup();
    let (historical, _) = period(&app, 1, "2026-04-01", 1);
    settle(&app, &historical);
    direct(&app, "2026-04-02T09:00", "2026-04-02T10:00");
    let (current, dates) = period(&app, 2, "2026-04-29", 1);
    let initial = reconciliation::plan(&app, &current).unwrap();
    assert_eq!(initial.historical_reviews.len(), 1);
    let review = &initial.historical_reviews[0];
    reconciliation::historical_decision(&app, review, reconciliation::HistoricalDecision::Dismiss).unwrap();
    assert!(reconciliation::historical_decision(&app, review, reconciliation::HistoricalDecision::Unpaid).is_err());
    let db = open(&app).unwrap();
    assert_eq!(db.query_row("SELECT COUNT(*) FROM shift_change_events WHERE source='historical_payment_dismissal'", [], |row| row.get::<_,u32>(0)).unwrap(), 1);
    for table in ["payroll_corrections", "payroll_reconciliation_decisions"] {
        assert_eq!(db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| row.get::<_,u32>(0)).unwrap(), 0);
    }
    drop(db);
    let app = crate::payroll_timesheet_screen::tests::reopen_test_application(_dir.path());
    assert!(reconciliation::plan(&app, &current).unwrap().historical_reviews.is_empty());
    assert_eq!(reconciliation::calculate(&app, &current, &dates, None).unwrap().week_totals_minutes, [0;4]);
}

#[test]
fn stage2b2_individual_then_opaque_weekly_approval_keeps_disjoint_evidence() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-11-30", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 3, adjustment_minutes: 60, reason: Some("Fictional opaque weekly amount".into()),
        },
        "synthetic",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    let (next, dates) = period(&app, 2, "2026-12-28", 1);
    direct(&app, "2026-12-15T09:00", "2026-12-15T11:00");
    direct(&app, "2026-12-16T09:00", "2026-12-16T11:00");
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 5)));
    let plan = reconciliation::plan(&app, &next).unwrap();
    assert_eq!(plan.historical_reviews.len(), 2);
    let first = &plan.historical_reviews[0];
    reconciliation::historical_decision(&app, first, reconciliation::HistoricalDecision::Unpaid).unwrap();
    let weekly = reconciliation::changes(&app, &old).unwrap();
    assert_eq!(weekly.components.iter().map(|c| c.minutes).collect::<Vec<_>>(), [60]);
    reconciliation::carry(&app, &old, &weekly.signature, false).unwrap();
    let hours = reconciliation::calculate(&app, &next, &dates, None).unwrap();
    assert_eq!(hours.previous_cycle_minutes, 180);
    assert!(reconciliation::plan(&app, &next).unwrap().historical_reviews.is_empty());
    assert!(reconciliation::historical_decision(&app, first, reconciliation::HistoricalDecision::Unpaid).is_err());
    assert!(reconciliation::carry(&app, &old, &weekly.signature, false).is_err());
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b2_old_unpaid_decision_cannot_pay_a_whole_shift_in_a_mixed_estimate() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-11-30", 1);
    direct(&app, "2026-12-07T09:00", "2026-12-07T15:30");
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 2, adjustment_minutes: 600, reason: Some("estimate".into()),
        }, "synthetic estimate",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    let (next, dates) = period(&app, 2, "2026-12-28", 1);
    let id = direct(&app, "2026-12-11T09:00", "2026-12-11T16:00");
    direct(&app, "2026-12-12T09:00", "2026-12-12T15:00");
    let db = open(&app).unwrap();
    let source = load_for_pa(&db, 1).unwrap().into_iter()
        .find(|entry| entry.source == "direct" && entry.id == id).unwrap();
    lifecycle::record_decision(&db, old.id, lifecycle::latest(&db, old.id).unwrap(),
        "unpaid", &source.fingerprint(), &toml::to_string(&source).unwrap()).unwrap();
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 5)));
    assert_eq!(reconciliation::calculate(&app, &next, &dates, None).unwrap().previous_cycle_minutes, 180);
    assert!(reconciliation::plan(&app, &next).unwrap().work.is_empty());
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b2_aggregate_first_archives_eligible_winners_and_later_residual_once() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-11-30", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 3, adjustment_minutes: 60, reason: Some("Fictional opaque amount".into()),
        }, "synthetic",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    let db = open(&app).unwrap();
    let sid = lifecycle::latest(&db, old.id).unwrap().unwrap();
    db.execute("UPDATE payroll_submissions SET submitted_at='2026-12-10T12:00:00Z' WHERE id=?1", [sid]).unwrap();
    let winner = direct(&app, "2026-12-15T09:00", "2026-12-15T11:00");
    let loser = direct(&app, "2026-12-15T09:00", "2026-12-15T11:00");
    let second = direct(&app, "2026-12-16T09:00", "2026-12-16T11:00");
    let excluded = direct(&app, "2026-12-17T09:00", "2026-12-17T11:00");
    db.execute("UPDATE direct_shifts SET deleted_at='2026-12-17T12:00:00',deleted_by='local_employer' WHERE id=?1", [excluded]).unwrap();
    let all = load_for_pa(&db, 1).unwrap();
    let group = crate::shift_changes::linked_groups(&db, &all).unwrap().remove(0);
    assert!(group.candidates.iter().any(|e| e.id == loser));
    approve_group(&db, &all, &[(group.fingerprint, format!("direct:{winner}"))]).unwrap();
    let (january, jan) = period(&app, 2, "2026-12-28", 1);
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 5)));
    let stale = reconciliation::plan(&app, &january).unwrap().historical_reviews.remove(0);
    let weekly = reconciliation::changes(&app, &old).unwrap();
    assert_eq!(weekly.components.iter().map(|c| c.minutes).collect::<Vec<_>>(), [180]);
    reconciliation::carry(&app, &old, &weekly.signature, false).unwrap();
    assert!(reconciliation::historical_decision(&app, &stale, reconciliation::HistoricalDecision::Unpaid).is_err());
    assert!(reconciliation::carry(&app, &old, &weekly.signature, false).is_err());
    let members = db.prepare("SELECT source_id FROM payroll_correction_evidence ORDER BY source_id").unwrap()
        .query_map([], |row| row.get::<_, i64>(0)).unwrap().collect::<rusqlite::Result<Vec<_>>>().unwrap();
    assert_eq!(members, [winner, second]);
    assert!(reconciliation::plan(&app, &january).unwrap().historical_reviews.is_empty());

    submit(&app, &january, &jan);
    let jan_submission = lifecycle::latest(&db, january.id).unwrap().unwrap();
    assert_eq!(lifecycle::weeks(&db, jan_submission).unwrap()[0].worked_hours, 3.0);
    let (february, feb) = period(&app, 3, "2027-01-25", 1);
    let folder = crate::paths::expand_path(&app.context.config.folders.csv_import);
    std::fs::create_dir_all(&folder).unwrap();
    let csv = b"fictional export
PA,Start,End,Break,Worked
Example PA,18 December 2026 at 09:00,18 December 2026 at 10:00,0h 00m,1h 00m
";
    for (name, inserted) in [("later.csv", 1), ("later-copy.csv", 0)] {
        std::fs::write(folder.join(name), csv).unwrap();
        let result = app.create_import_service().run().unwrap();
        assert!(!result.has_failures());
        assert_eq!(result.rows_imported, inserted);
    }
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 26)));
    let mut plan = reconciliation::plan(&app, &february).unwrap();
    assert_eq!(plan.historical_reviews.len(), 1);
    let review = plan.historical_reviews.remove(0);
    reconciliation::historical_decision(&app, &review, reconciliation::HistoricalDecision::Unpaid).unwrap();
    assert_eq!(reconciliation::calculate(&app, &february, &feb, None).unwrap().previous_cycle_minutes, 60);
    assert!(reconciliation::historical_decision(&app, &review, reconciliation::HistoricalDecision::Unpaid).is_err());
    assert_eq!(lifecycle::weeks(&db, sid).unwrap()[2].worked_hours, 1.0);
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b2_individual_approval_caps_at_weekly_residual() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-11-30", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 3, adjustment_minutes: 180, reason: Some("Fictional opaque amount".into()),
        }, "synthetic",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    direct(&app, "2026-12-15T09:00", "2026-12-15T11:00");
    direct(&app, "2026-12-16T09:00", "2026-12-16T11:00");
    let (next, dates) = period(&app, 2, "2026-12-28", 1);
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 5)));
    let plan = reconciliation::plan(&app, &next).unwrap();
    assert_eq!(plan.historical_reviews.len(), 2);
    let aggregate = reconciliation::changes(&app, &old).unwrap();
    reconciliation::historical_decision(
        &app, &plan.historical_reviews[0], reconciliation::HistoricalDecision::Unpaid,
    ).unwrap();
    assert!(reconciliation::carry(&app, &old, &aggregate.signature, false).is_err());
    assert!(reconciliation::historical_decision(
        &app, &plan.historical_reviews[1], reconciliation::HistoricalDecision::Unpaid,
    ).is_err());
    assert_eq!(reconciliation::calculate(&app, &next, &dates, None).unwrap().previous_cycle_minutes, 60);
    assert!(reconciliation::plan(&app, &next).unwrap().historical_reviews.is_empty());
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b2_dismissal_holds_only_the_affected_week_without_assuming_payment() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-11-30", 1);
    for week_number in [3, 4] {
        app.payroll_worked_item_repository.set_manual_adjustment(
            old.id,
            &crate::payroll_worked_item_repository::ManualHoursAdjustment {
                week_number, adjustment_minutes: 60, reason: Some("Fictional opaque amount".into()),
            }, "synthetic",
        ).unwrap();
    }
    submit(&app, &old, &weeks);
    settle(&app, &old);
    let dismissed = direct(&app, "2026-12-15T09:00", "2026-12-15T11:00");
    let peer = direct(&app, "2026-12-16T09:00", "2026-12-16T11:00");
    direct(&app, "2026-12-22T09:00", "2026-12-22T11:00");
    let (next, dates) = period(&app, 2, "2026-12-28", 1);
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 5)));
    let plan = reconciliation::plan(&app, &next).unwrap();
    let stale_week = reconciliation::changes(&app, &old).unwrap();
    let review = plan.historical_reviews.iter().find(|r| r.evidence.id == dismissed).unwrap();
    reconciliation::historical_decision(&app, review, reconciliation::HistoricalDecision::Dismiss).unwrap();
    let other = plan.historical_reviews.iter().find(|r| r.evidence.id == peer).unwrap();
    assert!(reconciliation::historical_decision(&app, other, reconciliation::HistoricalDecision::Unpaid).is_err());
    assert!(reconciliation::carry(&app, &old, &stale_week.signature, false).is_err());
    let weekly = reconciliation::changes(&app, &old).unwrap();
    assert_eq!(weekly.components.iter().map(|c| c.minutes).collect::<Vec<_>>(), [60]);
    reconciliation::carry(&app, &old, &weekly.signature, false).unwrap();
    assert_eq!(reconciliation::calculate(&app, &next, &dates, None).unwrap().previous_cycle_minutes, 60);
    let refreshed = reconciliation::plan(&app, &next).unwrap();
    assert!(refreshed.notices.iter().any(|notice| notice.contains("no verified weekly allocation")));
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b2_legacy_broad_membership_is_a_hold_not_proof_of_payment() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-11-30", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 3, adjustment_minutes: 60, reason: Some("Fictional opaque amount".into()),
        }, "synthetic",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    let (next, _) = period(&app, 2, "2026-12-28", 1);
    let first = direct(&app, "2026-12-15T09:00", "2026-12-15T11:00");
    let second = direct(&app, "2026-12-16T09:00", "2026-12-16T11:00");
    let db = open(&app).unwrap();
    let sid = lifecycle::latest(&db, old.id).unwrap().unwrap();
    db.execute("INSERT INTO payroll_corrections
        (personal_assistant_id,origin_payroll_timesheet_id,submission_id,evidence_key,minutes,reason,created_at)
        VALUES (1,?1,?2,?3,60,'fictional old aggregate','fictional')",
        rusqlite::params![old.id, sid, format!("submission:{sid}:aggregate:3|old|0")]).unwrap();
    let correction = db.last_insert_rowid();
    // A legacy approval excluded the unpaid shift from its arithmetic but
    // included it in the broad archive. It is unsafe to infer coverage.
    for evidence in load_for_pa(&db, 1).unwrap().into_iter().filter(|e| [first, second].contains(&e.id)) {
        if evidence.id == first {
            lifecycle::record_decision(&db, old.id, Some(sid), "unpaid",
                &evidence.fingerprint(), &toml::to_string(&evidence).unwrap()).unwrap();
        }
        db.execute("INSERT INTO payroll_correction_evidence VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![correction, evidence.source, evidence.id, evidence.fingerprint(),
                toml::to_string(&evidence).unwrap()]).unwrap();
    }
    let new = direct(&app, "2026-12-18T09:00", "2026-12-18T10:00");
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 5)));
    let plan = reconciliation::plan(&app, &next).unwrap();
    assert!(plan.notices.iter().any(|notice| notice.contains("does not establish which shifts")));
    assert!(plan.work.iter().all(|work| work.id != first));
    assert_eq!(plan.historical_reviews.iter().map(|row| row.evidence.id).collect::<Vec<_>>(), [new]);
    assert_eq!(reconciliation::changes(&app, &old).unwrap().components.iter().map(|c| c.minutes).collect::<Vec<_>>(), [60]);
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b2_residual_after_deduction_is_visible_below_the_original_total() {
    let (_dir, app) = setup();
    let (old, weeks) = period(&app, 1, "2026-11-30", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        old.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 3, adjustment_minutes: 180, reason: Some("Fictional opaque amount".into()),
        }, "synthetic",
    ).unwrap();
    submit(&app, &old, &weeks);
    settle(&app, &old);
    direct(&app, "2026-12-15T09:00", "2026-12-15T10:00");
    let (january, jan) = period(&app, 2, "2026-12-28", 1);
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 5)));
    let change = reconciliation::changes(&app, &old).unwrap();
    assert_eq!(change.components.iter().map(|c| c.minutes).collect::<Vec<_>>(), [-120]);
    assert!(reconciliation::carry(&app, &old, &change.signature, false).is_err());
    reconciliation::carry(&app, &old, &change.signature, true).unwrap();
    submit(&app, &january, &jan);
    let new = direct(&app, "2026-12-16T09:00", "2026-12-16T10:00");
    let (february, feb) = period(&app, 3, "2027-01-25", 1);
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 26)));
    let plan = reconciliation::plan(&app, &february).unwrap();
    assert_eq!(plan.historical_reviews.iter().map(|r| r.evidence.id).collect::<Vec<_>>(), [new]);
    reconciliation::historical_decision(
        &app, &plan.historical_reviews[0], reconciliation::HistoricalDecision::Unpaid,
    ).unwrap();
    assert_eq!(reconciliation::calculate(&app, &february, &feb, None).unwrap().previous_cycle_minutes, 60);
    assert!(reconciliation::plan(&app, &february).unwrap().historical_reviews.is_empty());
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b3_generated_candidate_rejects_changed_correction_allocation() {
    let (_dir, app) = setup();
    let (december, _) = period(&app, 1, "2026-11-30", 1);
    let (january, weeks) = period(&app, 2, "2026-12-28", 1);
    let db = open(&app).unwrap();
    db.execute(
        "INSERT INTO payroll_corrections(id,personal_assistant_id,origin_payroll_timesheet_id,
         evidence_key,minutes,reason,created_at) VALUES(1,1,?1,'synthetic',180,'test','test')",
        [december.id],
    ).unwrap();
    candidate(&app, &january, &weeks);
    lifecycle::verify_candidate_evidence(&db, january.id).unwrap();
    let reserved = db.execute(
        "INSERT OR REPLACE INTO payroll_correction_applications VALUES(?1,1,60)",
        [january.id],
    ).unwrap();
    assert_eq!(reserved, 1);
    assert!(lifecycle::verify_candidate_evidence(&db, january.id).is_err());
}

#[test]
fn stage2b3_generated_candidate_tracks_historical_review_for_its_pa() {
    let (_dir, app) = setup();
    let (december, _) = period(&app, 1, "2026-11-30", 1);
    let (other, _) = period(&app, 1, "2026-11-30", 2);
    let (january, weeks) = period(&app, 2, "2026-12-28", 1);
    let db = open(&app).unwrap();
    candidate(&app, &january, &weeks);
    lifecycle::record_decision(&db, other.id, None, "complete_actuals", "other", "synthetic").unwrap();
    lifecycle::verify_candidate_evidence(&db, january.id).unwrap();
    lifecycle::record_decision(&db, december.id, None, "complete_actuals", "changed", "synthetic").unwrap();
    assert!(lifecycle::verify_candidate_evidence(&db, january.id).is_err());
}

#[test]
fn stage2b3_replacement_cannot_silently_release_an_accepted_application() {
    let (_dir, app) = setup();
    let (december, _) = period(&app, 1, "2026-11-30", 1);
    let (january, weeks) = period(&app, 2, "2026-12-28", 1);
    let db = open(&app).unwrap();
    candidate(&app, &january, &weeks);
    db.execute(
        "INSERT INTO payroll_corrections(id,personal_assistant_id,origin_payroll_timesheet_id,
         evidence_key,minutes,reason,created_at) VALUES(1,1,?1,'synthetic',180,'test','test')",
        [december.id],
    ).unwrap();
    db.execute(
        "INSERT INTO payroll_submissions(payroll_timesheet_id,submitted_at,pdf_path,pdf_sha256)
         VALUES(?1,'2027-01-24','synthetic','synthetic')",
        [january.id],
    ).unwrap();
    db.execute("INSERT INTO payroll_submission_corrections VALUES(?1,1,180)",
               [db.last_insert_rowid()]).unwrap();
    assert_eq!(lifecycle::submitted_correction_minutes(&db, 1, None).unwrap(), 180);
    assert!(lifecycle::verify_candidate_evidence(&db, january.id)
        .unwrap_err().to_string().contains("Accepted correction allocations"));
}

#[test]
fn stage2b3_reopened_drafts_and_repeated_imports_preserve_a_later_signed_residual() {
    let (_dir, app) = setup();
    let (december, dec) = period(&app, 1, "2026-11-30", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        december.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 3, adjustment_minutes: 600, reason: Some("Synthetic estimate".into()),
        }, "synthetic",
    ).unwrap();
    submit(&app, &december, &dec);
    settle(&app, &december);
    let db = open(&app).unwrap();
    let original = lifecycle::latest(&db, december.id).unwrap().unwrap();
    db.execute("UPDATE payroll_submissions SET submitted_at='2026-12-10T12:00:00Z' WHERE id=?1", [original]).unwrap();
    let input = crate::paths::expand_path(&app.context.config.folders.csv_import);
    std::fs::create_dir_all(&input).unwrap();
    let import = |name: &str, end: &str, hours: i64| {
        std::fs::write(input.join(name), format!(
            "fictional export\nPA,Start,End,Break,Worked\nExample PA,15 December 2026 at 07:00,15 December 2026 at {end},0h 00m,{hours}h 00m\n"
        )).unwrap();
        app.create_import_service().run().unwrap().rows_imported
    };
    assert_eq!(import("original.csv", "20:00", 13), 1);
    let (january, jan) = period(&app, 2, "2026-12-28", 1);
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 24)));
    for _ in 0..2 {
        assert_eq!(reconciliation::calculate(&app, &january, &jan, None).unwrap().previous_cycle_minutes, 180);
        candidate(&app, &january, &jan);
        let reopened = open(&app).unwrap();
        assert!(lifecycle::latest(&reopened, january.id).unwrap().is_none());
        assert_eq!(reconciliation::outstanding(&app, &january).unwrap()[0].minutes, 180);
    }
    submit(&app, &january, &jan);
    let accepted = lifecycle::latest(&db, january.id).unwrap().unwrap();
    assert_eq!(lifecycle::weeks(&db, accepted).unwrap()[0].worked_hours, 3.0);
    let correction = db.query_row(
        "SELECT correction_id FROM payroll_submission_corrections WHERE submission_id=?1",
        [accepted], |row| row.get::<_, i64>(0),
    ).unwrap();
    save_amendment(&app, &january, 4.0);
    candidate(&app, &january, &jan);
    assert_eq!(lifecycle::latest(&db, january.id).unwrap(), Some(accepted));
    assert_eq!(lifecycle::submitted_correction_minutes(&db, correction, None).unwrap(), 180);
    submit(&app, &january, &jan);
    let amended = lifecycle::latest(&db, january.id).unwrap().unwrap();
    assert_ne!(accepted, amended);
    assert_eq!(lifecycle::weeks(&db, amended).unwrap()[0].worked_hours, 4.0);
    assert_eq!(lifecycle::submitted_correction_minutes(&db, correction, None).unwrap(), 180);
    assert_eq!(import("identical.csv", "20:00", 13), 0);
    let (february, feb) = period(&app, 3, "2027-01-25", 1);
    let (other, other_weeks) = period(&app, 3, "2027-01-25", 2);
    assert_eq!(reconciliation::calculate(&app, &february, &feb, None).unwrap().previous_cycle_minutes, 0);
    assert_eq!(import("corrected.csv", "19:00", 12), 1);
    let all = load_for_pa(&db, 1).unwrap();
    let group = crate::shift_changes::linked_groups(&db, &all).unwrap().remove(0);
    let corrected = group.candidates.iter().find(|e| e.minutes == 720).unwrap();
    approve_group(&db, &all, &[(group.fingerprint, corrected.key())]).unwrap();
    let change = reconciliation::changes(&app, &december).unwrap();
    assert_eq!(change.components.iter().map(|c| c.minutes).collect::<Vec<_>>(), [-60]);
    assert!(reconciliation::carry(&app, &december, &change.signature, false).is_err());
    reconciliation::carry(&app, &december, &change.signature, true).unwrap();
    assert!(reconciliation::carry(&app, &december, &change.signature, true).is_err());
    assert_eq!(reconciliation::calculate(&app, &february, &feb, None).unwrap().previous_cycle_minutes, -60);
    assert_eq!(reconciliation::calculate(&app, &other, &other_weeks, None).unwrap().previous_cycle_minutes, 0);
    assert_eq!(lifecycle::weeks(&db, original).unwrap()[2].worked_hours, 10.0);
    assert_eq!(lifecycle::weeks(&db, accepted).unwrap()[0].worked_hours, 3.0);
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

#[test]
fn stage2b3_interrupted_carry_attempt_blocks_competing_same_pa_first_send() {
    use crate::timesheet_delivery as delivery;
    let (_dir, app) = setup();
    let (december, _) = period(&app, 1, "2026-11-30", 1);
    let (jan, jan_weeks) = period(&app, 2, "2026-12-28", 1);
    let (feb, feb_weeks) = period(&app, 3, "2027-01-25", 1);
    let (other, other_weeks) = period(&app, 3, "2027-01-25", 2);
    let db = open(&app).unwrap();
    db.execute(
        "INSERT INTO payroll_corrections(id,personal_assistant_id,origin_payroll_timesheet_id,
         evidence_key,work_date,minutes,reason,created_at) VALUES(1,1,?1,'synthetic','2026-12-15',180,'test','test')",
        [december.id],
    ).unwrap();
    candidate(&app, &jan, &jan_weeks);
    let intent = delivery::capture(&db, jan.id).unwrap();
    let pdf = delivery::bytes(&db, &intent).unwrap();
    let delivery::Claim::Claimed(attempt) = delivery::claim(&db, &intent, "mock", "mock-jan", &pdf).unwrap() else { panic!("expected claim") };
    assert_eq!(lifecycle::submitted_correction_minutes(&db, 1, None).unwrap(), 0);
    drop(db);
    let mut reopened = open(&app).unwrap();
    assert!(delivery::capture(&reopened, jan.id).is_err());
    candidate(&app, &feb, &feb_weeks);
    let later = delivery::capture(&reopened, feb.id).unwrap();
    let later_pdf = delivery::bytes(&reopened, &later).unwrap();
    assert!(delivery::claim(&reopened, &later, "mock", "mock-feb", &later_pdf).is_err());
    candidate(&app, &other, &other_weeks);
    let independent = delivery::capture(&reopened, other.id).unwrap();
    let independent_pdf = delivery::bytes(&reopened, &independent).unwrap();
    assert!(delivery::execute(&reopened, &independent, "mock", "mock-other", &independent_pdf, |_| Ok(()), || Ok(())).unwrap());
    delivery::review(&mut reopened, attempt, "confirmed_not_sent", "Mock operator verified non-delivery").unwrap();
    assert!(lifecycle::verify_candidate_evidence(&reopened, feb.id).is_err());
    candidate(&app, &jan, &jan_weeks);
    let retry = delivery::capture(&reopened, jan.id).unwrap();
    assert!(delivery::execute(&reopened, &retry, "mock", "mock-retry", &pdf, |_| Ok(()), || Ok(())).unwrap());
    assert_eq!(lifecycle::submitted_correction_minutes(&reopened, 1, None).unwrap(), 180);
    assert!(!delivery::execute(&reopened, &retry, "mock", "mock-retry", &pdf, |_| Ok(()), || panic!("retry called transport")).unwrap());
}

#[test]
fn stage2b3_mock_acceptance_with_local_failure_rolls_back_and_recovers_once() {
    use crate::timesheet_delivery as delivery;
    let (_dir, app) = setup();
    let (december, _) = period(&app, 1, "2026-11-30", 1);
    let (jan, weeks) = period(&app, 2, "2026-12-28", 1);
    let db = open(&app).unwrap();
    db.execute(
        "INSERT INTO payroll_corrections(id,personal_assistant_id,origin_payroll_timesheet_id,
         evidence_key,work_date,minutes,reason,created_at) VALUES(1,1,?1,'synthetic','2026-12-15',180,'test','test')",
        [december.id],
    ).unwrap();
    candidate(&app, &jan, &weeks);
    let intent = delivery::capture(&db, jan.id).unwrap();
    let pdf = delivery::bytes(&db, &intent).unwrap();
    db.execute_batch("CREATE TRIGGER synthetic_failure BEFORE INSERT ON payroll_submission_corrections
                      BEGIN SELECT RAISE(ABORT,'synthetic finalisation failure'); END").unwrap();
    let sent = delivery::execute(&db, &intent, "mock", "mock-accepted", &pdf, |_| Ok(()), || Ok(()));
    assert!(sent.unwrap_err().to_string().contains("SMTP reported acceptance"));
    assert!(lifecycle::latest(&db, jan.id).unwrap().is_none());
    assert_eq!(lifecycle::submitted_correction_minutes(&db, 1, None).unwrap(), 0);
    assert!(delivery::blocked(&db, jan.id).unwrap());
    db.execute_batch("DROP TRIGGER synthetic_failure").unwrap();
    drop(db);
    let mut reopened = open(&app).unwrap();
    assert!(delivery::execute(&reopened, &intent, "mock", "mock-accepted", &pdf, |_| Ok(()), || panic!("duplicate delivery")).is_err());
    let attempt = reopened.query_row("SELECT id FROM timesheet_delivery_attempts WHERE intent_id=?1",
                                     [&intent.intent_id], |row| row.get(0)).unwrap();
    delivery::review(&mut reopened, attempt, "accepted", "Mock operator verified acceptance").unwrap();
    assert_eq!(lifecycle::submitted_correction_minutes(&reopened, 1, None).unwrap(), 180);
    assert!(delivery::review(&mut reopened, attempt, "accepted", "Mock replay").is_err());
    assert!(!delivery::execute(&reopened, &intent, "mock", "mock-accepted", &pdf, |_| Ok(()), || panic!("duplicate delivery")).unwrap());
}

#[test]
fn stage2b3_individual_review_cannot_change_accounting_during_publication_or_send() {
    let (_dir, app) = setup();
    let (december, _) = period(&app, 1, "2026-11-30", 1);
    settle(&app, &december);
    direct(&app, "2026-12-15T09:00", "2026-12-15T10:00");
    let (january, _) = period(&app, 2, "2026-12-28", 1);
    let plan = reconciliation::plan(&app, &january).unwrap();
    let review = &plan.historical_reviews[0];
    let db = open(&app).unwrap();
    let guard = crate::timesheet_delivery::production_lock(&db).unwrap();
    assert!(reconciliation::historical_decision(&app, review, reconciliation::HistoricalDecision::Unpaid).is_err());
    drop(guard);
    reconciliation::historical_decision(&app, review, reconciliation::HistoricalDecision::Unpaid).unwrap();
}

#[test]
fn january_changed_actuals_hold_an_unaccepted_allocation() {
    let (_dir, app) = setup();
    let (december, dec) = period(&app, 1, "2026-11-30", 1);
    app.payroll_worked_item_repository.set_manual_adjustment(
        december.id,
        &crate::payroll_worked_item_repository::ManualHoursAdjustment {
            week_number: 3, adjustment_minutes: 600, reason: Some("Synthetic estimate".into()),
        }, "synthetic",
    ).unwrap();
    submit(&app, &december, &dec);
    settle(&app, &december);
    let db = open(&app).unwrap();
    let original = lifecycle::latest(&db, december.id).unwrap().unwrap();
    db.execute("UPDATE payroll_submissions SET submitted_at='2026-12-10T12:00:00Z' WHERE id=?1", [original]).unwrap();
    let input = crate::paths::expand_path(&app.context.config.folders.csv_import);
    std::fs::create_dir_all(&input).unwrap();
    let import = |name: &str, end: &str, hours: i64| {
        std::fs::write(input.join(name), format!(
            "fictional export\nPA,Start,End,Break,Worked\nExample PA,15 December 2026 at 07:00,15 December 2026 at {end},0h 00m,{hours}h 00m\n"
        )).unwrap();
        app.create_import_service().run().unwrap().rows_imported
    };
    assert_eq!(import("original.csv", "20:00", 13), 1);
    let (january, jan) = period(&app, 2, "2026-12-28", 1);
    reconciliation::TEST_TODAY.with(|clock| clock.set(NaiveDate::from_ymd_opt(2027, 1, 24)));
    assert_eq!(reconciliation::calculate(&app, &january, &jan, None).unwrap().previous_cycle_minutes, 180);
    candidate(&app, &january, &jan);
    assert_eq!(import("corrected.csv", "19:00", 12), 1);
    let all = load_for_pa(&db, 1).unwrap();
    let group = crate::shift_changes::linked_groups(&db, &all).unwrap().remove(0);
    let corrected = group.candidates.iter().find(|e| e.minutes == 720).unwrap();
    approve_group(&db, &all, &[(group.fingerprint, corrected.key())]).unwrap();
    let change = reconciliation::changes(&app, &december).unwrap();
    assert_eq!(change.components.iter().map(|c| c.minutes).collect::<Vec<_>>(), [-60]);
    assert!(lifecycle::verify_candidate_evidence(&db, january.id).is_err());
    assert!(reconciliation::verify_receiving_allocations(&app, &db, &january).is_err());
    let draft = reconciliation::calculate(&app, &january, &jan, None).unwrap();
    assert_eq!(draft.previous_cycle_minutes, 0, "Stale credit remained payable after confirmed source choice");
    assert!(reconciliation::carry(&app, &december, &change.signature, false).is_err());
    reconciliation::carry(&app, &december, &change.signature, true).unwrap();
    assert_eq!(reconciliation::calculate(&app, &january, &jan, None).unwrap().previous_cycle_minutes, 120);
    submit(&app, &january, &jan);
    let accepted = lifecycle::latest(&db, january.id).unwrap().unwrap();
    assert_eq!(lifecycle::weeks(&db, accepted).unwrap()[0].worked_hours, 2.0);
    assert_eq!(lifecycle::weeks(&db, original).unwrap()[2].worked_hours, 10.0);
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}
