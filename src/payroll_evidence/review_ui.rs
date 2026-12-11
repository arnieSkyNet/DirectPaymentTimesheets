use super::lifecycle::Stage;
use super::*;
#[derive(Default)]
pub struct ReviewUi {
    complete: HashSet<(i64, String)>,
    holiday_selection: std::collections::HashMap<(i64, NaiveDate, String), HashSet<String>>,
    cached: std::collections::HashMap<i64, ReviewData>,
    error: String,
    #[cfg(test)]
    manual: std::collections::HashMap<i64, super::manual_preparation::Editor>,
    historical_rows: std::collections::HashMap<i64, Vec<HistoricalRow>>,
}
const INCLUDED: &str = "Already included in previous payroll";
const CARRY_FORWARD: &str = "Extra hours not included in previous payroll — carry forward";

struct HistoricalRow {
    review: reconciliation::HistoricalReview,
    eligible_minutes: Option<i64>,
}

struct ReviewData {
    stage: Stage,
    replacement: bool,
    manual_saved: bool,
    plan: Option<reconciliation::Plan>,
    change: Option<reconciliation::Changes>,
    receiving_weeks: Vec<reconciliation::ReceivingWeekReview>,
    audit: Vec<audit::Entry>,
}
impl ReviewUi {
    pub fn refresh_record(
        &mut self,
        app: &Application,
        record: &crate::payroll_timesheet_repository::PayrollTimesheet,
        duplicates: bool,
        preflight: &Preflight,
    ) -> Result<()> {
        self.cached.remove(&record.id);
        let db = open(app)?;
        let stage = lifecycle::stage(&db, record)?;
        let manual_saved = stage == Stage::Editable
            && super::manual_preparation::latest(&db, record.id)?.is_some();
        let plan = if stage == Stage::Editable && !duplicates {
            let plan = reconciliation::plan_prepared(app, record, preflight)?;
            if !manual_saved {
                reconciliation::sync_settled_corrections(app, record.personal_assistant_id)?;
                Some(reconciliation::plan_prepared(app, record, preflight)?)
            } else {
                Some(plan)
            }
        } else {
            None
        };
        let change = if matches!(stage, Stage::Submitted | Stage::Settled) && !duplicates {
            Some(reconciliation::changes_prepared(app, record, preflight)?)
        } else {
            None
        };
        let receiving_weeks = if plan.is_some() {
            reconciliation::receiving_week_reviews(app, record, preflight)?
        } else {
            Vec::new()
        };
        let rows = self.historical_rows.entry(record.id).or_default();
        let reviews = plan
            .as_ref()
            .map_or(&[][..], |plan| plan.historical_reviews.as_slice());
        rows.clear();
        rows.extend(reviews.iter().cloned().map(|review| {
            let eligible_minutes = reconciliation::individual_review_minutes(app, &review).ok().flatten();
            HistoricalRow { review, eligible_minutes }
        }));
        self.cached.insert(
            record.id,
            ReviewData {
                stage,
                manual_saved,
                replacement: stage == Stage::Editable
                    && lifecycle::latest(&db, record.id)?.is_some(),
                plan,
                change,
                receiving_weeks,
                audit: audit::history(app, record)?,
            },
        );
        Ok(())
    }
    pub fn preparation_plan(&self, id: i64) -> Option<&reconciliation::Plan> {
        self.cached.get(&id).and_then(|data| data.plan.as_ref())
    }
    pub fn unresolved(&self, id: i64) -> bool {
        self.cached.get(&id).is_some_and(|d| {
            d.replacement
                || d.stage == Stage::Indeterminate
                || d.plan
                    .as_ref()
                    .is_some_and(|p| !p.historical_reviews.is_empty() || !p.notices.is_empty())
                || d.change.as_ref().is_some_and(|c| c.changed || c.blocked)
        })
    }
    pub fn refresh_audit(&mut self,app:&Application,record:&crate::payroll_timesheet_repository::PayrollTimesheet)->Result<()> {
        if let Some(data)=self.cached.get_mut(&record.id) {data.audit=audit::history(app,record)?;}
        Ok(())
    }
    pub fn historical(&self,id:i64)->bool {
        self.cached.get(&id).is_some_and(|d|matches!(d.stage,Stage::Submitted|Stage::Settled))
    }
    pub fn blocks_preparation(&self, id: i64) -> bool {
        self.cached.get(&id).is_some_and(|data| {
            data.manual_saved
        })
    }

    #[cfg(test)]
    pub(crate) fn show_manual(
        &mut self,
        ui: &mut egui::Ui,
        app: &Application,
        record: &crate::payroll_timesheet_repository::PayrollTimesheet,
    ) {
        let Some(data) = self.cached.get(&record.id) else {
            return;
        };
        if !data.plan.as_ref().is_some_and(|plan| {
            !plan.overlap && (data.manual_saved || !plan.historical_reviews.is_empty())
        }) {
            return;
        }
        ui.group(|ui| {
            ui.heading("Manual preparation — current period");
            let label = if self.manual.contains_key(&record.id) {
                "Refresh manual preparation"
            } else {
                "Open manual preparation"
            };
            if ui.button(label).clicked() {
                let dates = match reconciliation::period(app, record) {
                    Ok((start, _)) => {
                        std::array::from_fn(|index| start + chrono::Duration::weeks(index as i64))
                    }
                    Err(error) => {
                        ui.label(error.to_string());
                        return;
                    }
                };
                match super::manual_preparation::Editor::open(app, record, &dates) {
                    Ok(editor) => {
                        self.manual.insert(record.id, editor);
                        self.error.clear();
                    }
                    Err(error) => {
                        self.manual.remove(&record.id);
                        self.error = error.to_string();
                    }
                }
            }
            if let Some(editor) = self.manual.get_mut(&record.id) {
                editor.show(ui, app, record);
            } else if !self.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.error);
            }
        });
    }

    pub fn show_pa(
        &mut self,
        ui: &mut egui::Ui,
        app: &Application,
        record: &crate::payroll_timesheet_repository::PayrollTimesheet,
        name: &str,
        preparation_dirty: bool,
    ) -> bool {
        let Some(data) = self.cached.get(&record.id) else {
            return false;
        };
        let mut changed = false;
        {
            let stage = data.stage;
            if stage == Stage::Editable {
                if data.replacement {
                    ui.label("Earlier submission retained: amend and save preparation, then generate the replacement PDF. Sending remains a separate explicit action.");
                }
                if !data.receiving_weeks.is_empty() {
                    ui.strong("Historical weekly reconciliation");
                    for week in &data.receiving_weeks {
                        let comparison = &week.comparison;
                        let start = comparison.start.format("%d/%m/%Y");
                        let end = (comparison.start + chrono::Duration::days(6)).format("%d/%m/%Y");
                        ui.push_id((record.id, week.origin.id, &comparison.key), |ui| {
                            ui.group(|ui| {
                                ui.strong(format!("{name} · {start} to {end}"));
                                if let Some(date) = comparison.work_date {
                                    ui.label(format!("Dated shift on {}", date.format("%d/%m/%Y")));
                                }
                                ui.label(format!(
                                    "{}: {:.2}h",
                                    if comparison.opaque { "Unallocated submitted hours" }
                                    else if comparison.work_date.is_some() { "Accepted submitted shift hours" }
                                    else { "Accepted submitted hours" },
                                    comparison.submitted as f64 / 60.0,
                                ));
                                if let Some(actual) = comparison.actual {
                                    ui.label(format!("Actual supported by current evidence: {:.2}h · Difference: {:+.2}h",
                                        actual as f64 / 60.0, comparison.difference as f64 / 60.0));
                                } else if week.confirmed_zero {
                                    ui.label(format!("Confirmed actual: 0.00h · Difference: {:+.2}h", comparison.difference as f64 / 60.0));
                                } else {
                                    ui.label("Actual hours unverified. Missing work evidence does not confirm zero.");
                                }
                                if week.applied != 0 {
                                    ui.label(format!("Previously accepted in another payroll: {:+.2}h", week.applied as f64 / 60.0));
                                }
                                if week.held {
                                    ui.label("Outstanding adjustment held for reassessment.");
                                }
                                if week.eligible != 0 {
                                    let status = if data.manual_saved { "Eligible for Week 1 review" } else { "Included in Week 1 Worked (Info only)" };
                                    ui.label(format!("{status}: {:+.2}h", week.eligible as f64 / 60.0));
                                }
                                if week.pending {
                                    ui.label(format!("{}: {:+.2}h",
                                        if week.requires_complete && comparison.actual.is_none() && !week.confirmed_zero { "Remaining if zero is confirmed" } else { "Remaining for review" },
                                        comparison.residual as f64 / 60.0));
                                    let key = (week.origin.id, format!("{}:{}", week.signature, comparison.key));
                                    let mut complete = self.complete.contains(&key);
                                    if week.requires_complete {
                                        let label = if comparison.actual.is_none() {
                                            "I confirm no actual work took place in this week"
                                        } else {
                                            "I confirm actual evidence for this week is complete"
                                        };
                                        if ui.checkbox(&mut complete, label).changed() {
                                            if complete { self.complete.insert(key.clone()); }
                                            else { self.complete.remove(&key); }
                                        }
                                    }
                                    if ui.add_enabled(!preparation_dirty && (!week.requires_complete || complete),
                                                      egui::Button::new("Carry correction forward")).clicked() {
                                        match week.approve(app, complete) {
                                            Ok(()) => {
                                                self.complete.remove(&key);
                                                self.error.clear();
                                                changed = true;
                                            }
                                            Err(error) => self.error = error.to_string(),
                                        }
                                    }
                                } else if !week.held && week.eligible == 0 {
                                    ui.label("No further adjustment outstanding.");
                                }
                            });
                        });
                    }
                }
                if let Some(plan) = &data.plan {
                    if !plan.holiday_reviews.is_empty() {
                        ui.strong(if plan.holiday_reviews.iter().any(|review| review.confirmed.is_none()) {
                            "Public holiday evidence requires classification"
                        } else {
                            "Historical public holiday reconciliation"
                        });
                        for review in &plan.holiday_reviews {
                            ui.group(|ui| {
                                ui.strong(format!("{name} · Public Holiday · {}", review.date.format("%d/%m/%Y")));
                                ui.label(format!(
                                    "Accepted Public Holiday: {:.2}h · Work available for review: {:.2}h",
                                    review.submitted_hours, review.observed_minutes as f64 / 60.0,
                                ));
                                let key = (review.origin, review.date, review.signature.clone());
                                let selected = self.holiday_selection.entry(key.clone())
                                    .or_insert_with(|| review.selected.iter().cloned().collect());
                                for entry in &review.evidence {
                                    let item = entry.key();
                                    let mut qualifies = selected.contains(&item);
                                    if ui.checkbox(&mut qualifies, format!(
                                        "Public Holiday · {} – {} · {:.2}h",
                                        entry.start, entry.end, entry.minutes as f64 / 60.0,
                                    )).changed() {
                                        if qualifies { selected.insert(item); } else { selected.remove(&item); }
                                    }
                                }
                                let minutes: i64 = review.evidence.iter()
                                    .filter(|entry| selected.contains(&entry.key()))
                                    .map(|entry| entry.minutes).sum();
                                ui.label(format!("Selected actual: {:.2}h · Difference from accepted: {:+.2}h",
                                    minutes as f64 / 60.0, minutes as f64 / 60.0 - review.submitted_hours));
                                if review.confirmed.is_none() {
                                    ui.label("Select qualifying shifts. Confirm with none selected only when actual holiday work was zero.");
                                } else {
                                    ui.label("Actuals confirmed. Any outstanding difference goes to Week 1 Public Holiday.");
                                }
                                let enabled = !preparation_dirty && !data.replacement
                                    && (review.confirmed.is_none() || *selected != review.selected.iter().cloned().collect());
                                let action = if minutes == 0 { "Confirm zero holiday hours" } else { "Confirm holiday actuals" };
                                if ui.add_enabled(enabled, egui::Button::new(action)).clicked() {
                                    match reconciliation::confirm_holiday(app, record, review, selected) {
                                        Ok(()) => {
                                            self.holiday_selection.remove(&key);
                                            self.error.clear();
                                            changed = true;
                                        }
                                        Err(error) => self.error = error.to_string(),
                                    }
                                }
                            });
                        }
                    }
                    for notice in &plan.notices {
                        ui.label(notice);
                    }
                    if let Some(rows) = self.historical_rows.get_mut(&record.id) {
                        if !rows.is_empty() {
                            ui.strong(format!("Historical payment reviews remaining: {}", rows.len()));
                            ui.label("Current preparation and submission can continue with these historical entries held.");
                        }
                        rows.retain(|row| {
                            let review = &row.review;
                            let result = egui::Frame::group(ui.style()).show(ui, |ui| {
                                ui.strong(format!("Historical payment review — {}", review.evidence.pa_name));
                                ui.label(format!("{}: {} – {}, {:.2} hours", review.evidence.label(), review.evidence.start, review.evidence.end, review.evidence.minutes as f64 / 60.0));
                                ui.label("This historical payroll is settled, but retained evidence cannot establish whether this shift was included. Original payroll totals will remain unchanged.");
                                match row.eligible_minutes {
                                    Some(minutes) => { ui.label(format!("Eligible adjustment if approved: {:+.2}h", minutes as f64 / 60.0)); }
                                    _ => { ui.label("No verified individual adjustment amount. Review the weekly balance."); }
                                }
                                let mut decision = None;
                                for (label, choice) in [
                                    (INCLUDED, reconciliation::HistoricalDecision::AlreadyPaid),
                                    (CARRY_FORWARD, reconciliation::HistoricalDecision::Unpaid),
                                    ("Dismiss — no payroll adjustment required", reconciliation::HistoricalDecision::Dismiss),
                                ] {
                                    if ui.button(label).clicked() {
                                        decision = Some(choice);
                                    }
                                }
                                decision.map(|choice| reconciliation::historical_decision(app, review, choice))
                            }).inner;
                            match result {
                                Some(Ok(())) => {
                                    self.error.clear();
                                    changed = true;
                                    ui.ctx().request_repaint();
                                    false
                                }
                                Some(Err(error)) => {
                                    self.error = error.to_string();
                                    true
                                }
                                None => true,
                            }
                        });
                    }
                }
            }
            if matches!(stage,Stage::Submitted|Stage::Settled) {
                ui.label("Amend the hours, save, and generate a replacement PDF. Reconciliation uses the last accepted submission until the replacement is accepted.");
                if let Some(change)=&data.change {
                    if change.blocked {
                        ui.label(&change.description);
                    }
                    if change.changed {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.strong(format!("Carry-forward review — {name}"));
                            ui.label(&change.description);
                            ui.label("Carry this difference into a later payroll cycle. Original submissions and documents are retained.");
                            let key = (record.id, change.signature.clone());
                            let mut complete = self.complete.contains(&key);
                            if change.requires_complete {
                                ui.checkbox(&mut complete, "I confirm actual evidence for the displayed aggregate reconciliation is complete");
                                if complete {
                                    self.complete.insert(key.clone());
                                } else {
                                    self.complete.remove(&key);
                                }
                            }
                            if preparation_dirty {
                                ui.label("Save or discard preparation changes before carrying a correction.");
                            }
                            if ui.add_enabled(
                                !preparation_dirty && (!change.requires_complete || complete),
                                egui::Button::new("Carry correction forward"),
                            ).clicked() {
                                match reconciliation::carry(app, record, &change.signature, complete) {
                                    Ok(()) => {
                                        self.complete.remove(&key);
                                        self.error.clear();
                                        changed = true;
                                    }
                                    Err(error) => self.error = error.to_string(),
                                }
                            }
                        });
                    }
                }
            }
        }

        if changed {
            if let Some(plan) = self.cached.get_mut(&record.id).and_then(|data| data.plan.as_mut()) {
                if let Some(rows) = self.historical_rows.get(&record.id) {
                    plan.historical_reviews.retain(|review| rows.iter().any(|row| row.review.same_evidence(review)));
                }
            }
        }
        // Refresh a completed carry so its issue panel disappears on repaint.
        if changed && self.historical(record.id) {
            match reconciliation::changes(app, record) {
                Ok(change) => {
                    if let Some(data) = self.cached.get_mut(&record.id) {
                        data.change = Some(change);
                    }
                }
                Err(error) => self.error = error.to_string(),
            }
        }
        if changed {
            if let Err(error) = self.refresh_audit(app, record) {
                self.error = error.to_string();
            }
        }
        if !self.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.error);
        }
        self.show_audit(ui, record.id, name);
        changed
    }
    pub fn show_audit(&self, ui: &mut egui::Ui, record_id: i64, name: &str) {
        if let Some(data) = self.cached.get(&record_id).filter(|d| !d.audit.is_empty()) {
            egui::CollapsingHeader::new(format!("Payroll audit/details — {name}"))
                .id_salt(("payroll_history", record_id))
                .show(ui, |ui| {
                    ui.label("Oldest first. Current issues are listed separately.");
                    let mut previous_date = None;
                    for entry in &data.audit {
                        let date = entry.date_label();
                        if previous_date.as_ref() != Some(&date) {
                            ui.separator();
                            ui.strong(&date);
                            previous_date = Some(date);
                        }
                        ui.label(egui::RichText::new(&entry.summary).strong());
                        for detail in &entry.details {
                            ui.label(detail);
                        }
                        if !entry.effect.is_empty() {
                            ui.label(&entry.effect);
                        }
                    }
                });
        }
    }
}
