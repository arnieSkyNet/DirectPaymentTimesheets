//! Four-PA production-path acceptance using disposable payroll and mock SMTP.
use super::*;

#[test]
fn january_acceptance_four_pa_with_signed_holidays() {
    use crate::payroll_evidence::{self, lifecycle, reconciliation};
    use crate::payroll_timesheet_repository::PayrollTimesheet;

    let (root, app, _) = historical_verification_fixture();
    let conn = db(&app);
    conn.execute("DELETE FROM timesheets", []).unwrap();
    conn.execute(
        "UPDATE personal_assistants SET employment_status='Inactive' WHERE id=5",
        [],
    )
    .unwrap();
    crate::public_holidays::tests::seed(&app.application.context.environment.cache_dir, 100);
    let schedule = |cycle, start| feature2_cycle_schedule(&app, cycle, start, start);
    let oct = schedule(8, "05/10/2026");
    let nov = schedule(9, "02/11/2026");
    let dec = schedule(10, "30/11/2026");
    let jan = schedule(11, "28/12/2026");
    let feb = schedule(12, "25/01/2027");
    let create = |s: &PayrollSchedule, pa| -> PayrollTimesheet {
        let repo = &app.application.payroll_timesheet_repository;
        let id = repo
            .insert("2026/27", s.cycle_number, pa, None, "fictional")
            .unwrap();
        let start = crate::date_utils::parse_legacy(&s.first_week_commencing).unwrap();
        let dates = std::array::from_fn(|n| {
            (start + chrono::Duration::weeks(n as i64))
                .format("%d/%m/%Y")
                .to_string()
        });
        repo.create_missing_weeks(id, &dates, &[0.; 4]).unwrap();
        repo.get_for_cycle_and_pa("2026/27", s.cycle_number, pa)
            .unwrap()
            .unwrap()
    };
    let october = [create(&oct, 1), create(&oct, 3)];
    let november = create(&nov, 3);
    let december = (1..=4).map(|pa| create(&dec, pa)).collect::<Vec<_>>();
    let january = (1..=4).map(|pa| create(&jan, pa)).collect::<Vec<_>>();
    let february = (1..=4).map(|pa| create(&feb, pa)).collect::<Vec<_>>();
    let estimates = |record: &PayrollTimesheet, minutes: [i64; 4]| {
        for (i, minutes) in minutes.into_iter().enumerate().filter(|(_, m)| *m != 0) {
            app.application
                .payroll_worked_item_repository
                .set_manual_adjustment(
                    record.id,
                    &crate::payroll_worked_item_repository::ManualHoursAdjustment {
                        week_number: i as i64 + 1,
                        adjustment_minutes: minutes,
                        reason: Some("estimate".into()),
                    },
                    "fictional",
                )
                .unwrap();
        }
    };
    for record in &october {
        estimates(record, [60, 0, 0, 0]);
    }
    for (record, weeks) in december.iter().zip([
        [120, 600, 600, 0],
        [300, 240, 180, 120],
        [0, 120, 60, 0],
        [120, 120, 120, 240],
    ]) {
        estimates(record, weeks);
    }
    let repo = &app.application.payroll_timesheet_repository;
    let holiday = |record: &PayrollTimesheet, week, date, hours| {
        let id = repo.insert_public_holiday(record.id, week, date).unwrap();
        conn.execute(
            "UPDATE payroll_timesheet_public_holidays SET hours=?1 WHERE id=?2",
            params![hours, id],
        )
        .unwrap();
        conn.execute(
            "UPDATE payroll_timesheet_weeks SET public_holiday_hours=public_holiday_hours+?1
             WHERE payroll_timesheet_id=?2 AND week_number=?3",
            params![hours, record.id, week],
        )
        .unwrap();
    };
    holiday(&december[0], 4, "25/12/2026", 0);
    holiday(&december[1], 4, "25/12/2026", 2);
    holiday(&november, 2, "09/11/2026", 1);
    holiday(&december[2], 4, "25/12/2026", 1);
    holiday(&december[3], 4, "25/12/2026", 4);
    holiday(&december[3], 4, "26/12/2026", 6);
    holiday(&december[3], 4, "27/12/2026", 1);
    let mut app = app;
    let set_date = |date: &str| {
        reconciliation::TEST_TODAY
            .with(|clock| clock.set(Some(crate::date_utils::parse_legacy(date).unwrap())))
    };
    let accept = |app: &DirectPaymentApp,
                  schedule: &PayrollSchedule,
                  record: &PayrollTimesheet,
                  date: &str| {
        crate::payroll_snapshot_service::send_production_candidate(
            &app.application.payroll_worked_item_repository,
            record.id,
            record.personal_assistant_id,
            "2026/27",
            schedule.cycle_number,
            &path(app, schedule, record.personal_assistant_id),
            "mock acceptance",
            || Ok(()),
        )
        .unwrap();
        let conn = db(app);
        let id = lifecycle::latest(&conn, record.id).unwrap().unwrap();
        conn.execute(
            "UPDATE payroll_submissions SET submitted_at=?1 WHERE id=?2",
            params![date, id],
        )
        .unwrap();
        id
    };
    let import = |app: &mut DirectPaymentApp, filename: &str, rows: &[(i64, &str, i64)]| {
        let folder = &app.application.context.config.folders.csv_import;
        crate::private_storage::ensure_private_dir(folder).unwrap();
        let mut csv =
            "Fictional payroll export\nPA,Start,End,Break,Worked,Rate,Amount,Note\n".to_string();
        for (pa, date, minutes) in rows {
            let start = if (*pa, *date, *minutes) == (4, "25/12/2026", 60) {
                15
            } else {
                7
            };
            let end = start * 60 + minutes;
            csv.push_str(&format!("PA{pa} Test,{date} at {start:02}:00:00,{date} at {:02}:{:02}:00,0h 00m,{}h {:02}m,12,0,fictional shift
",
                end / 60, end % 60, minutes / 60, minutes % 60));
        }
        crate::private_storage::write_new(&folder.join(filename), csv.as_bytes()).unwrap();
        app.begin_hours_csv_import();
        // The summaries are inspected; the optional clipboard fallback is not used.
        app.clipboard_import = None;
        let summary = app.last_import.as_ref().unwrap();
        assert!(!summary.has_failures(), "{:?}", summary.failure_messages);
        println!(
            "IMPORT {filename}: {} inserted, {} already imported file(s), {} rows skipped",
            summary.rows_imported, summary.files_already_imported, summary.rows_skipped
        );
        summary.rows_imported
    };
    set_date("30/10/2026");
    app.operational_payroll_period.select(&oct, None);
    assert_eq!(generate(&mut app, &[1, 3]).completed(), 2);
    for record in &october {
        accept(&app, &oct, record, "2026-10-30T12:00:00Z");
    }
    set_date("20/11/2026");
    assert_eq!(
        import(&mut app, "prior-actual.csv", &[(3, "05/10/2026", 180)]),
        1
    );
    app.operational_payroll_period.select(&nov, None);
    assert_eq!(generate(&mut app, &[3]).completed(), 1);
    let prior_receiving = accept(&app, &nov, &november, "2026-11-20T12:00:00Z");
    assert_eq!(
        lifecycle::weeks(&conn, prior_receiving).unwrap()[0].worked_hours,
        2.0
    );
    set_date("10/12/2026");
    assert_eq!(
        import(&mut app, "early-december.csv", &[(1, "07/12/2026", 390)]),
        1
    );
    app.operational_payroll_period.select(&dec, None);
    assert_eq!(generate(&mut app, &[1, 2, 3, 4]).completed(), 4);
    let submitted = december
        .iter()
        .map(|record| accept(&app, &dec, record, "2026-12-10T12:00:00Z"))
        .collect::<Vec<_>>();
    let dec_baseline = submitted
        .iter()
        .map(|id| {
            lifecycle::weeks(&conn, *id)
                .unwrap()
                .iter()
                .map(|w| w.worked_hours)
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>();
    assert_eq!(
        dec_baseline,
        vec![
            vec![2., 16.5, 10., 0.],
            vec![5., 4., 3., 2.],
            vec![0., 2., 1., 0.],
            vec![2., 2., 2., 4.],
        ]
    );
    println!("DECEMBER ACCEPTED {dec_baseline:?}");
    let dec_pdfs = (1..=4)
        .map(|pa| std::fs::read(path(&app, &dec, pa)).unwrap())
        .collect::<Vec<_>>();
    set_date("24/01/2027");
    app.operational_payroll_period.select(&jan, None);
    let prep = |ui: &mut egui::Ui, app: &mut DirectPaymentApp| {
        app.payroll_timesheet_screen
            .show(ui, &app.application, &jan, "January 2027");
    };
    let ctx = egui::Context::default();
    crate::theme::apply_theme(&ctx, crate::config::ApplicationTheme::Light);
    acceptance_labels(&ctx, &mut app, &prep, vec![]);
    let rows = [
        (1, "05/10/2026", 120),
        (1, "01/12/2026", 180),
        (1, "07/12/2026", 390),
        (1, "11/12/2026", 780),
        (1, "15/12/2026", 780),
        (1, "02/01/2027", 600),
        (1, "25/12/2026", 120),
        (2, "01/12/2026", 180),
        (2, "08/12/2026", 240),
        (2, "15/12/2026", 180),
        (2, "02/01/2027", 480),
        (3, "05/10/2026", 180),
        (3, "09/11/2026", 120),
        (3, "25/12/2026", 120),
        (3, "01/12/2026", 300),
        (3, "08/12/2026", 120),
        (3, "15/12/2026", 60),
        (3, "02/01/2027", 420),
        (4, "01/12/2026", 120),
        (4, "08/12/2026", 120),
        (4, "15/12/2026", 180),
        (4, "23/12/2026", 240),
        (4, "25/12/2026", 300),
        (4, "25/12/2026", 60),
        (4, "26/12/2026", 240),
        (4, "27/12/2026", 60),
        (4, "02/01/2027", 540),
    ];
    let new = import(&mut app, "january-actual.csv", &rows);
    assert_eq!(new, 25);
    assert_eq!(import(&mut app, "january-actual-copy.csv", &rows), 0);
    let labels = acceptance_labels(&ctx, &mut app, &prep, vec![]);
    assert!(labels
        .iter()
        .any(|(label, _)| label == "Historical weekly reconciliation"));
    assert_eq!(generate(&mut app, &[1, 2, 3, 4]).completed(), 4);
    let corrected_rows = [(1, "15/12/2026", 720)];
    assert_eq!(import(&mut app, "corrected-actual.csv", &corrected_rows), 1);
    let all = payroll_evidence::load_for_pa(&conn, 1).unwrap();
    let group = crate::shift_changes::linked_groups(&conn, &all)
        .unwrap()
        .into_iter()
        .find(|g| g.candidates.iter().any(|e| e.minutes == 720))
        .unwrap();
    let selected = group
        .candidates
        .iter()
        .find(|e| e.minutes == 720)
        .unwrap()
        .key();
    let review = crate::shift_changes::group_review(&conn, &group).unwrap();
    let reviews = std::collections::BTreeMap::from([(group.fingerprint.clone(), review.signature)]);
    payroll_evidence::resolve_reviewed(&conn, &all, &[(group.fingerprint, selected)], &reviews)
        .unwrap();
    app.payroll_timesheet_screen.historical_csv_imported();
    assert!(lifecycle::verify_candidate_evidence(&conn, january[0].id).is_err());
    assert!(
        reconciliation::verify_receiving_allocations(&app.application, &conn, &january[0]).is_err()
    );
    println!("STALE January allocation and PDF refused after revised source choice");

    accept_week_gui(
        &ctx,
        &mut app,
        &prep,
        "PA1 Test · 14/12/2026 to 20/12/2026",
        "I confirm actual evidence for this week is complete",
    );
    select_pa_gui(&ctx, &mut app, &prep, 1, 2);
    accept_week_gui(
        &ctx,
        &mut app,
        &prep,
        "PA2 Test · 30/11/2026 to 06/12/2026",
        "I confirm actual evidence for this week is complete",
    );
    accept_week_gui(
        &ctx,
        &mut app,
        &prep,
        "PA2 Test · 21/12/2026 to 27/12/2026",
        "I confirm no actual work took place in this week",
    );
    let resolved = reconciliation::changes(&app.application, &december[1]).unwrap();
    assert!(resolved.components.is_empty());
    assert!(
        reconciliation::carry(&app.application, &december[1], &resolved.signature, true).is_err()
    );
    println!("REPEATED approval refused; both PA2 negative components already recorded");
    let classify = |app: &DirectPaymentApp, target: &PayrollTimesheet, date: &str, actual: i64| {
        let date = crate::date_utils::parse_legacy(date).unwrap();
        let plan = reconciliation::plan(&app.application, target).unwrap();
        let review = plan
            .holiday_reviews
            .iter()
            .find(|review| review.date == date)
            .unwrap();
        let selected = review
            .evidence
            .iter()
            .filter(|entry| actual != 0 && entry.minutes == actual)
            .map(|entry| entry.key())
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(selected.len(), usize::from(actual != 0));
        reconciliation::confirm_holiday(&app.application, target, review, &selected).unwrap();
    };
    let allocation = |conn: &rusqlite::Connection, target: &PayrollTimesheet| {
        let rows = reconciliation::public_holiday_applications(conn, target.id).unwrap();
        (!rows.is_empty()).then(|| rows.iter().map(|(_, minutes)| minutes).sum::<i64>())
    };
    let select_revision = |app: &mut DirectPaymentApp, minutes| {
        let all = payroll_evidence::load_for_pa(&conn, 1).unwrap();
        let christmas = crate::date_utils::parse_legacy("25/12/2026").unwrap();
        let group = crate::shift_changes::linked_groups(&conn, &all)
            .unwrap()
            .into_iter()
            .find(|group| {
                group
                    .candidates
                    .iter()
                    .any(|entry| entry.date().ok() == Some(christmas) && entry.minutes == minutes)
            })
            .unwrap();
        let selected = group
            .candidates
            .iter()
            .find(|entry| entry.minutes == minutes)
            .unwrap()
            .key();
        let review = crate::shift_changes::group_review(&conn, &group).unwrap();
        let reviews =
            std::collections::BTreeMap::from([(group.fingerprint.clone(), review.signature)]);
        payroll_evidence::resolve_reviewed(&conn, &all, &[(group.fingerprint, selected)], &reviews)
            .unwrap();
        app.payroll_timesheet_screen.historical_csv_imported();
    };

    classify(&app, &january[0], "25/12/2026", 120);
    confirm_holiday_gui(
        &ctx,
        &mut app,
        &prep,
        "PA2 Test · Public Holiday · 25/12/2026",
        None,
    );
    classify(&app, &january[2], "09/11/2026", 120);
    classify(&app, &january[2], "25/12/2026", 120);
    select_pa_gui(&ctx, &mut app, &prep, 2, 4);
    confirm_holiday_gui(
        &ctx,
        &mut app,
        &prep,
        "PA4 Test · Public Holiday · 25/12/2026",
        Some("5.00h"),
    );
    classify(&app, &january[3], "26/12/2026", 240);
    classify(&app, &january[3], "27/12/2026", 60);
    classify(&app, &january[3], "27/12/2026", 60);
    assert_eq!(generate(&mut app, &[1]).completed(), 1);
    assert_eq!(allocation(&conn, &january[0]), Some(120));

    let before_acceptance = [(1, "25/12/2026", 180)];
    assert_eq!(
        import(
            &mut app,
            "holiday-revised-before-acceptance.csv",
            &before_acceptance
        ),
        1
    );
    select_revision(&mut app, 180);
    assert!(lifecycle::verify_candidate_evidence(&conn, january[0].id).is_err());
    assert!(
        reconciliation::verify_receiving_allocations(&app.application, &conn, &january[0]).is_err()
    );
    classify(&app, &january[0], "25/12/2026", 180);
    assert!(
        reconciliation::verify_receiving_allocations(&app.application, &conn, &january[0]).is_err()
    );
    let _ = historical_verification_calculate(&app, &february[0], "25/01/2027");
    assert_eq!(allocation(&conn, &february[0]), None);
    crate::payroll_timesheet_screen::tests::save_festive_holiday(
        &app.application,
        &jan,
        1,
        "01/01/2027",
        1.0,
    );
    crate::payroll_timesheet_screen::tests::save_festive_holiday(
        &app.application,
        &jan,
        2,
        "01/01/2027",
        3.0,
    );
    crate::payroll_timesheet_screen::tests::save_festive_holiday(
        &app.application,
        &jan,
        4,
        "28/12/2026",
        2.0,
    );
    drop(app);
    let mut app = DirectPaymentApp::new(
        crate::payroll_timesheet_screen::tests::reopen_test_application(root.path()),
    );
    app.operational_payroll_period.select(&jan, None);
    let restarted = egui::Context::default();
    crate::theme::apply_theme(&restarted, crate::config::ApplicationTheme::Light);

    let expected = [(420, 1020), (-240, 240), (300, 720), (120, 660)];
    // PA1: 3h − 0h. PA2: 0h − 2h. PA3: (2h − 1h) twice.
    // PA4: (5h − 4h) + (4h − 6h) + (1h − 1h).
    let expected_holidays = [180, -120, 120, -60];
    let dated_holidays = [1.0, 3.0, 0.0, 2.0];
    for (i, record) in january.iter().enumerate() {
        if i != 0 {
            select_pa_gui(&restarted, &mut app, &prep, i as i64, i as i64 + 1);
        }
        let labels = acceptance_labels(&restarted, &mut app, &prep, vec![]);
        assert!(labels
            .iter()
            .any(|(label, _)| label == &format!("Save PA{} Test", i + 1)));
        if i == 3 {
            assert!(labels
                .iter()
                .any(|(label, _)| label == "Historical public holiday reconciliation"));
        }
        let value = historical_verification_calculate(&app, record, "28/12/2026");
        println!(
            "JAN PA{} expected carry/work {:?}; actual ({}, {})",
            i + 1,
            expected[i],
            value.previous_cycle_minutes,
            value.week_totals_minutes[0]
        );
        assert_eq!(
            (value.previous_cycle_minutes, value.week_totals_minutes[0]),
            expected[i]
        );
        assert_eq!(allocation(&conn, record), Some(expected_holidays[i]));
        println!(
            "JAN PA{} signed holiday adjustment: {} minutes; current dated: {}h",
            i + 1,
            expected_holidays[i],
            dated_holidays[i]
        );
    }
    // Regenerate after reopening and again before acceptance.
    for _ in 0..2 {
        assert_eq!(generate(&mut app, &[1, 2, 3, 4]).completed(), 4);
    }
    for (i, record) in january.iter().enumerate() {
        let pdf = path(&app, &jan, record.personal_assistant_id);
        let text = pdf_extract::extract_text(&pdf).unwrap();
        let end_of_table = text.split_once("DECLARATION").unwrap().0;
        let tokens = end_of_table.split_whitespace().collect::<Vec<_>>();
        assert!(
            tokens
                .windows(2)
                .any(|pair| pair == ["28/12/2026", &(expected[i].1 / 60).to_string()]),
            "{end_of_table}"
        );
        assert!(text.contains(&format!(
            "(Info only {:+.2} hours)",
            expected[i].0 as f64 / 60.0
        )));
        let compact = tokens.join("");
        let signed = format!("{:+.2}(Prioradj.)", expected_holidays[i] as f64 / 60.0);
        assert_eq!(compact.matches(&signed).count(), 1, "{end_of_table}");
        assert!(!compact.contains("(25/12/2026)"));
        assert!(!compact.contains("(26/12/2026)"));
        assert!(text.contains("Historical Public Holiday adjustments (Info only)"));
        assert!(text
            .split_whitespace()
            .collect::<String>()
            .contains("25/12/2026"));
        if i == 3 {
            assert!(compact.contains("2(28/12/2026)"));
        }
        if i == 1 {
            assert!(compact.contains("3(01/01/2027)"));
        }
        let accepted = accept(&app, &jan, record, "2027-01-24T12:00:00Z");
        let accepted_weeks = lifecycle::weeks(&conn, accepted).unwrap();
        assert_eq!(accepted_weeks[0].worked_hours, expected[i].1 as f64 / 60.);
        assert_eq!(accepted_weeks[0].public_holiday_hours, dated_holidays[i]);
        let confirmed: i64 = conn
            .query_row(
                "SELECT SUM(a.minutes) FROM payroll_submission_corrections a
             JOIN payroll_corrections c ON c.id=a.correction_id WHERE a.submission_id=?1
             AND c.evidence_key LIKE 'public-holiday:%'",
                [accepted],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(confirmed, expected_holidays[i]);
    }
    for (i, record) in december.iter().enumerate() {
        assert_eq!(
            lifecycle::latest(&conn, record.id).unwrap(),
            Some(submitted[i])
        );
        assert_eq!(
            lifecycle::weeks(&conn, submitted[i])
                .unwrap()
                .iter()
                .map(|w| w.worked_hours)
                .collect::<Vec<_>>(),
            dec_baseline[i]
        );
        assert_eq!(
            std::fs::read(path(&app, &dec, record.personal_assistant_id)).unwrap(),
            dec_pdfs[i]
        );
    }
    assert_eq!(
        lifecycle::latest(&conn, november.id).unwrap(),
        Some(prior_receiving)
    );
    set_date("26/01/2027");
    app.operational_payroll_period.select(&feb, None);
    assert_eq!(import(&mut app, "january-actual-replay.csv", &rows), 0);
    assert_eq!(
        import(&mut app, "corrected-actual-replay.csv", &corrected_rows),
        0
    );
    for record in &february {
        let calc = historical_verification_calculate(&app, record, "25/01/2027");
        assert_eq!(calc.previous_cycle_minutes, 0);
        assert_eq!(allocation(&conn, record), None);
        println!(
            "FEB PA{} ordinary and holiday carry 0 after replay",
            record.personal_assistant_id
        );
    }
    let accepted_january = std::fs::read(path(&app, &jan, 1)).unwrap();
    assert_eq!(
        import(
            &mut app,
            "holiday-revised-after-acceptance.csv",
            &[(1, "25/12/2026", 60)]
        ),
        1
    );
    select_revision(&mut app, 60);
    classify(&app, &february[0], "25/12/2026", 60);
    assert_eq!(generate(&mut app, &[1]).completed(), 1);
    assert_eq!(allocation(&conn, &february[0]), Some(-120));
    let revised_pdf = pdf_extract::extract_text(&path(&app, &feb, 1)).unwrap();
    assert!(revised_pdf
        .split_whitespace()
        .collect::<String>()
        .contains("-2.00(Prioradj.)"));
    assert_eq!(
        std::fs::read(path(&app, &jan, 1)).unwrap(),
        accepted_january
    );
    accept(&app, &feb, &february[0], "2027-02-19T12:00:00Z");
    println!("FEB PA1 revision posted -120 minutes (1h actual less 3h already applied), without changing January");
    reconciliation::TEST_TODAY.with(|clock| clock.set(None));
}

fn confirm_holiday_gui(
    ctx: &egui::Context,
    app: &mut DirectPaymentApp,
    draw: &dyn Fn(&mut egui::Ui, &mut DirectPaymentApp),
    header: &str,
    selected: Option<&str>,
) {
    let below = |labels: &[(String, egui::Pos2)], predicate: &dyn Fn(&str) -> bool| {
        let y = labels
            .iter()
            .find(|(label, _)| label == header)
            .expect("Holiday review header")
            .1
            .y;
        labels
            .iter()
            .filter(|(label, pos)| pos.y > y && predicate(label))
            .min_by(|left, right| left.1.y.total_cmp(&right.1.y))
            .expect("Holiday review control")
            .1
    };
    if let Some(hours) = selected {
        let labels = acceptance_labels(ctx, app, draw, vec![]);
        acceptance_click(
            ctx,
            app,
            draw,
            below(&labels, &|label| {
                label.starts_with("Public Holiday · ") && label.ends_with(hours)
            }),
        );
    }
    let action = if selected.is_some() {
        "Confirm holiday actuals"
    } else {
        "Confirm zero holiday hours"
    };
    let labels = acceptance_labels(ctx, app, draw, vec![]);
    acceptance_click(ctx, app, draw, below(&labels, &|label| label == action));
    println!("GUI confirmed {header}");
}

fn acceptance_labels(
    ctx: &egui::Context,
    app: &mut DirectPaymentApp,
    draw: &dyn Fn(&mut egui::Ui, &mut DirectPaymentApp),
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Pos2)> {
    fn collect(shape: &egui::Shape, data: &mut Vec<(String, egui::Pos2)>) {
        match shape {
            egui::Shape::Text(text) => data.push((
                text.galley.job.text.clone(),
                text.pos + text.galley.size() / 2.,
            )),
            egui::Shape::Vec(shapes) => {
                for shape in shapes {
                    collect(shape, data);
                }
            }
            _ => {}
        }
    }
    ctx.style_mut(|s| s.animation_time = 0.);
    let out = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1500., 2300.),
            )),
            events,
            ..Default::default()
        },
        |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| draw(ui, app));
        },
    );
    let mut data = Vec::new();
    for clipped in out.shapes {
        collect(&clipped.shape, &mut data);
    }
    data
}

fn acceptance_click(
    ctx: &egui::Context,
    app: &mut DirectPaymentApp,
    draw: &dyn Fn(&mut egui::Ui, &mut DirectPaymentApp),
    pos: egui::Pos2,
) {
    for pressed in [true, false] {
        acceptance_labels(
            ctx,
            app,
            draw,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
}

fn select_pa_gui(
    ctx: &egui::Context,
    app: &mut DirectPaymentApp,
    draw: &dyn Fn(&mut egui::Ui, &mut DirectPaymentApp),
    current: i64,
    next: i64,
) {
    let labels = acceptance_labels(ctx, app, draw, vec![]);
    let pos = labels
        .iter()
        .find(|(s, _)| s == &format!("PA{current} Test"))
        .unwrap_or_else(|| panic!("Selection missing: {labels:?}"))
        .1;
    acceptance_click(ctx, app, draw, pos);
    let labels = acceptance_labels(ctx, app, draw, vec![]);
    let pos = labels
        .iter()
        .find(|(s, _)| s == &format!("PA{next} Test"))
        .unwrap_or_else(|| panic!("Option missing: {labels:?}"))
        .1;
    acceptance_click(ctx, app, draw, pos);
    let labels = acceptance_labels(ctx, app, draw, vec![]);
    assert!(
        labels
            .iter()
            .any(|(label, _)| label == &format!("Save PA{next} Test")),
        "{labels:?}"
    );
    println!("GUI selected PA{next} via preparation combo");
}

fn accept_week_gui(
    ctx: &egui::Context,
    app: &mut DirectPaymentApp,
    draw: &dyn Fn(&mut egui::Ui, &mut DirectPaymentApp),
    header: &str,
    confirm: &str,
) {
    let find = |labels: &[(String, egui::Pos2)], target: &str| {
        let top = labels
            .iter()
            .find(|(s, _)| s == header)
            .unwrap_or_else(|| panic!("Missing {header}: {labels:?}"))
            .1
            .y;
        labels
            .iter()
            .filter(|(s, pos)| s == target && pos.y > top)
            .min_by(|a, b| a.1.y.total_cmp(&b.1.y))
            .unwrap_or_else(|| panic!("Missing {target} beneath {header}: {labels:?}"))
            .1
    };
    let data = acceptance_labels(ctx, app, draw, vec![]);
    let button = find(&data, "Carry correction forward");
    acceptance_click(ctx, app, draw, button);
    let data = acceptance_labels(ctx, app, draw, vec![]);
    acceptance_click(ctx, app, draw, find(&data, confirm));
    let data = acceptance_labels(ctx, app, draw, vec![]);
    acceptance_click(ctx, app, draw, find(&data, "Carry correction forward"));
    acceptance_labels(ctx, app, draw, vec![]);
    println!("GUI confirmed and approved {header}");
}
