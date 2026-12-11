#[path = "payroll_mileage_editor.rs"]
mod mileage_editor;

#[path = "payroll_sickness_editor.rs"]
mod sickness_editor;

use eframe::egui;
use std::collections::HashMap;

use crate::app::Application;
use crate::config::ApplicationTheme;
use crate::payroll_schedule_repository::PayrollSchedule;
use crate::payroll_timesheet_repository::{
    derive_annual_leave, PayrollTimesheet, PayrollTimesheetAnnualLeave,
    PayrollTimesheetPublicHoliday, PayrollTimesheetWeek,
};
use crate::payroll_worked_item_repository::{ManualHoursAdjustment, SnapshotState};

#[derive(Clone, Debug, Eq)]
struct BoundPayrollPeriod {
    payroll_year: String,
    cycle_number: i64,
    first_week_commencing: String,
    pay_date: String,
}

impl PartialEq for BoundPayrollPeriod {
    fn eq(&self, other: &Self) -> bool {
        self.payroll_year == other.payroll_year
            && self.cycle_number == other.cycle_number
            && crate::date_utils::same(&self.first_week_commencing, &other.first_week_commencing)
            && crate::date_utils::same(&self.pay_date, &other.pay_date)
    }
}

impl From<&PayrollSchedule> for BoundPayrollPeriod {
    fn from(schedule: &PayrollSchedule) -> Self {
        Self {
            payroll_year: schedule.payroll_year.clone(),
            cycle_number: schedule.cycle_number,
            first_week_commencing: schedule.first_week_commencing.clone(),
            pay_date: schedule.pay_date.clone(),
        }
    }
}

#[derive(Clone)]
struct PreparationBaseline {
    payroll_department_notes: String,
    previous_cycle_hours: Option<f64>,
    weeks: Vec<PayrollTimesheetWeek>,
    public_holidays: Vec<PayrollTimesheetPublicHoliday>,
    manual_adjustments: Vec<ManualHoursAdjustment>,
    annual_leave: Vec<PayrollTimesheetAnnualLeave>,
}

struct SaveResult {
    changed: bool,
    candidate_invalidated: bool,
    public_holiday_totals: [f64; 4],
    annual_leave_totals: [f64; 4],
    normalised_annual_leave: Vec<PayrollTimesheetAnnualLeave>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PaSectionStyle {
    fill: egui::Color32,
    stroke: egui::Stroke,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum NumericEditorKey {
    Worked(i64),
    AnnualLeave(i64),
    SickLeave(i64),
    PublicHoliday(i64, i64),
    TravelMiles(i64),
}

#[derive(Clone, Copy)]
pub(crate) enum UnsavedChoice {
    Save,
    Discard,
    Cancel,
}

fn preparation_employment_label(application: &Application, pa: i64) -> String {
    use crate::personal_assistant_repository::PersonalAssistantRepository;
    match PersonalAssistantRepository::get_by_id_on(&application.personal_assistant_repository.connection, pa) {
        Ok(pa) => match pa.employment_status.as_deref() {
            Some("Inactive") => "Departed PA".into(),
            Some("Active") => "Active PA".into(),
            Some(status) if !status.trim().is_empty() => format!("PA status: {status}"),
            _ => "Employment status unavailable".into(),
        },
        Err(_) => "Employment status unavailable".into(),
    }
}

pub struct PayrollTimesheetScreen {
    returned_hours_text: HashMap<i64, String>,
    returned_hours_status: HashMap<i64, String>,
    mileage_editor: Option<mileage_editor::MileageEditor>,
    sickness_ui: sickness_editor::SicknessUi,
    selected_pa: Option<i64>,
    imported_evidence_pending: bool,
    leaving_note_suggestions: HashMap<i64, String>,
    pending_pa: Option<i64>,
    // Active PA first, followed by previously active PAs. Unvisited PAs
    // remain in the dropdown until activated.
    dropdown_pas: Vec<i64>,
    restore_selection: Option<(BoundPayrollPeriod, i64)>,
    scroll_to_active: bool,
    unsaved_error: Option<String>,
    duplicate_ui: crate::payroll_evidence::duplicate_ui::DuplicateUi,
    review_ui: crate::payroll_evidence::review_ui::ReviewUi,
    preflight_done: bool,
    last_frame: Option<u64>,
    loaded: bool,
    historical_preparations: bool,
    cycle_number: i64,
    schedule: Option<PayrollSchedule>,
    bound_period: Option<BoundPayrollPeriod>,
    period_label: String,
    records: Vec<PayrollTimesheet>,
    weeks: Vec<(PayrollTimesheet, Vec<PayrollTimesheetWeek>, String)>,
    public_holidays: Vec<Vec<PayrollTimesheetPublicHoliday>>,
    holiday_binding: Option<crate::public_holidays::CalendarBinding>,
    annual_leave: HashMap<i64, Vec<PayrollTimesheetAnnualLeave>>,
    worked_hours_baselines: HashMap<(i64, i64), i64>,
    snapshot_states: HashMap<i64, SnapshotState>,
    preparation_baselines: HashMap<i64, PreparationBaseline>,
    numeric_editor_texts: HashMap<NumericEditorKey, String>,
    assistant_mileage_enabled: HashMap<i64, bool>,
    status_message: String,
    save_errors: HashMap<i64, String>,
}

impl PayrollTimesheetScreen {
    pub fn new() -> Self {
        Self {
            returned_hours_text: HashMap::new(),
            returned_hours_status: HashMap::new(),
            mileage_editor: None,
            sickness_ui: Default::default(),
            selected_pa: None,
            imported_evidence_pending: false,
            leaving_note_suggestions: HashMap::new(),
            pending_pa: None,
            dropdown_pas: Vec::new(),
            restore_selection: None,
            scroll_to_active: false,
            unsaved_error: None,
            duplicate_ui: Default::default(),
            review_ui: Default::default(),
            preflight_done: false,
            last_frame: None,
            loaded: false,
            historical_preparations: false,
            cycle_number: 0,
            schedule: None,
            bound_period: None,
            period_label: String::new(),
            records: Vec::new(),
            weeks: Vec::new(),
            public_holidays: Vec::new(),
            holiday_binding: None,
            annual_leave: HashMap::new(),
            worked_hours_baselines: HashMap::new(),
            snapshot_states: HashMap::new(),
            preparation_baselines: HashMap::new(),
            numeric_editor_texts: HashMap::new(),
            assistant_mileage_enabled: HashMap::new(),
            status_message: "Payroll Timesheets not loaded.".to_string(),
            save_errors: HashMap::new(),
        }
    }

    pub fn open_active(&mut self) {
        self.historical_preparations = false;
        self.reload();
    }

    pub(crate) fn historical_csv_imported(&mut self) {
        self.imported_evidence_pending = true;
    }

    pub fn reload(&mut self) {
        self.returned_hours_text.clear();
        self.returned_hours_status.clear();
        self.mileage_editor = None;
        self.sickness_ui = Default::default();
        self.selected_pa = None;
        self.leaving_note_suggestions.clear();
        self.pending_pa = None;
        self.dropdown_pas.clear();
        self.restore_selection = None;
        self.scroll_to_active = false;
        self.unsaved_error = None;
        self.review_ui = Default::default();
        self.duplicate_ui.prepared = None;
        self.preflight_done = false;
        self.loaded = false;
        self.schedule = None;
        self.bound_period = None;
        self.period_label.clear();
        self.records.clear();
        self.weeks.clear();
        self.public_holidays.clear();
        self.annual_leave.clear();
        self.save_errors.clear();
        self.worked_hours_baselines.clear();
        self.snapshot_states.clear();
        self.preparation_baselines.clear();
        self.numeric_editor_texts.clear();
        self.assistant_mileage_enabled.clear();
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        application: &Application,
        operational_schedule: &PayrollSchedule,
        period_label: &str,
    ) {
        if self.imported_evidence_pending {
            if self.has_unsaved_changes() {
                ui.label("Historical hours imported. Save or discard edits to refresh the reconciliation review.");
            } else {
                self.reload_evidence_preserving_selection();
                self.imported_evidence_pending = false;
            }
        }
        let mut historical = self.historical_preparations;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut historical, false, "Active PAs");
            ui.selectable_value(&mut historical, true, "Historical/final preparations");
        });
        if historical != self.historical_preparations {
            if self.has_unsaved_changes() {
                self.status_message = "Save or discard preparation edits before changing the PA view.".into();
            } else {
                self.historical_preparations = historical;
                self.reload();
            }
        }
        let frame = ui.ctx().cumulative_frame_nr();
        if !self.has_unsaved_changes()
            && self.restore_selection.is_none()
            && self.last_frame.is_some_and(|previous| frame > previous + 1)
        {
            self.reload();
        }
        self.last_frame = Some(frame);
        self.rebind_if_operational_period_changed(operational_schedule);
        if !self.preflight_done {
            let through = parse_date(&operational_schedule.first_week_commencing)
                .map(|d| d + chrono::Duration::days(27));
            match self.duplicate_ui.refresh(application, through) {
                Ok(()) => {
                    match crate::payroll_evidence::duplicate_ui::preparation_pa_scope(
                        application,
                        operational_schedule,
                    ) {
                        Ok(mut ids) => {
                            if !self.historical_preparations {
                                match application.personal_assistant_repository.get_all() {
                                    Ok(pas) => ids.retain(|id|pas.iter().any(|pa|pa.id==*id && pa.is_currently_active())),
                                    Err(error) => { ui.label(error.to_string()); return; }
                                }
                            }
                            self.duplicate_ui.pending.retain(|g|g.candidates.iter().any(|e|ids.contains(&e.pa)));
                        },
                        Err(e) => {
                            ui.label(e.to_string());
                            return;
                        }
                    }
                    self.preflight_done = true;
                }
                Err(e) => {
                    ui.label(e.to_string());
                    return;
                }
            }
        }
        if !self.loaded {
            let preserve_scroll = self.restore_selection.is_some();
            match self.load(application, operational_schedule, period_label) {
                Ok(()) => {
                    self.loaded = true;
                    if preserve_scroll {
                        self.scroll_to_active = false;
                    }
                }
                Err(error) => {
                    self.status_message = format!("Failed loading Payroll Timesheets: {}", error);
                    ui.colored_label(ui.visuals().error_fg_color, &self.status_message);
                    return;
                }
            }
        }

        ui.label(format!("Payroll period: {}", crate::date_utils::calendar_text(
            crate::date_utils::preference(ui), &self.period_label,
        )));

        if let Some(start) = parse_date(&operational_schedule.first_week_commencing) {
            ui.label(format!("Four-week period: {} to {}",
                crate::date_utils::screen(ui, &start.format("%d/%m/%Y").to_string()),
                crate::date_utils::screen(ui, &(start + chrono::Duration::days(27)).format("%d/%m/%Y").to_string()),
            ));
        }
        let mut selected = self.selected_pa;
        ui.horizontal(|ui| {
            ui.label("Personal Assistant");
            crate::gui_controls::combo_box("preparation_pa")
                .selected_text(
                    self.weeks
                        .iter()
                        .find(|(r, _, _)| Some(r.personal_assistant_id) == selected)
                        .map(|(_, _, name)| name.as_str())
                        .unwrap_or("No eligible Personal Assistants"),
                )
                .show_ui(ui, |ui| {
                    for pa in &self.dropdown_pas {
                        let (record, _, name) = self
                            .weeks
                            .iter()
                            .find(|(r, _, _)| r.personal_assistant_id == *pa)
                            .expect("eligible PA is loaded");
                        crate::gui_controls::combo_value(
                            ui,
                            &mut selected,
                            Some(record.personal_assistant_id),
                            name,
                        );
                    }
                });
        });
        self.request_pa(selected);
        if self.pending_pa.is_some() {
            if let Some(continue_navigation) = self.unsaved_dialog(ui.ctx(), application) {
                self.finish_pa_switch(continue_navigation);
            }
        }
        if self.weeks.is_empty() {
            ui.label("No Payroll Timesheet records are available.");
        }

        let mut review_changed = false;
        if let Some(pa) = self.selected_pa {
            let record_index = self.weeks.iter()
                .position(|(record, _, _)| record.personal_assistant_id == pa)
                .expect("selected PA is loaded");
            let active_panel = Some((
                ui.painter().add(egui::Shape::Noop),
                egui::Rect::from_min_size(
                    ui.next_widget_position(),
                    egui::vec2(ui.available_width(), 0.0),
                ),
            ));
            ui.horizontal(|ui| {
                ui.heading(&self.weeks[record_index].2);
                ui.label(preparation_employment_label(application, pa));
            });
            if self.scroll_to_active {
                ui.scroll_to_rect(
                    egui::Rect::from_min_size(ui.min_rect().min, egui::Vec2::ZERO),
                    Some(egui::Align::Min),
                );
                self.scroll_to_active = false;
            }
            let pending_editor_dirty = self.has_unsaved_changes();
            let (records, public_holidays, numeric_editor_texts, assistant_mileage_enabled) = (
                &mut self.weeks,
                &mut self.public_holidays,
                &mut self.numeric_editor_texts,
                &self.assistant_mileage_enabled,
            );

            let (record, weeks, assistant_name) = &mut records[record_index];
            let holidays = &mut public_holidays[record_index];
            let annual_leave = self.annual_leave.entry(record.id).or_default();
            let leave_baseline = self.preparation_baselines.get(&record.id).cloned();
            let mileage_enabled = assistant_mileage_enabled
                .get(&record.personal_assistant_id)
                .copied()
                .unwrap_or(false);
            let snapshot_state = self.snapshot_states.get(&record.id).copied();
            let read_only = matches!(
                snapshot_state,
                Some(SnapshotState::Indeterminate)
            );

            let section_style =
                pa_section_style(record_index, application.context.config.theme, ui.visuals());
            let (notes_valid, changed, save_label, record_id) = egui::Frame::new()
                .fill(egui::Color32::TRANSPARENT)
                .stroke(section_style.stroke)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());

                    ui.horizontal(|ui| {
                        ui.label("Previous cycle hours");

                        let previous = record
                            .previous_cycle_hours
                            .map(|value| format_decimal_hours(value))
                            .unwrap_or_default();
                        ui.label(previous);
                        if record.previous_cycle_hours.is_some_and(|hours| hours != 0.0) {
                            ui.label("Included in Week 1 Worked (Info only)");
                        }
                    });

                    ui.add_enabled_ui(!read_only, |ui| {
                        egui::Grid::new(format!("payroll_week_grid_{}", record_index))
                            .striped(true)
                            .show(ui, |ui| {
                                ui.label("W/c");
                                ui.label("Worked");
                                ui.label("Annual Leave");
                                ui.label("Sick / SSP");
                                ui.label("Public Holiday");
                                ui.label("Travel Miles");
                                ui.end_row();

                                for week in weeks.iter_mut() {
                                    ui.label(crate::date_utils::screen(ui, &week.week_commencing));

                                    edit_number(
                                        ui,
                                        numeric_editor_texts,
                                        NumericEditorKey::Worked(week.id),
                                        &mut week.worked_hours,
                                    );
                                    ui.vertical(|ui| {
                                        edit_annual_leave(
                                            ui,
                                            numeric_editor_texts,
                                            week,
                                            annual_leave,
                                            leave_baseline.as_ref(),
                                        );
                                    });
                                    self.sickness_ui.cell(
                                        ui,
                                        application,
                                        record,
                                        week,
                                        assistant_name,
                                    );

                                    ui.vertical(|ui| {
                                        let week_number = week.week_number;
                                        for holiday in holidays
                                            .iter_mut()
                                            .filter(|holiday| holiday.week_number == week_number)
                                        {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new(crate::date_utils::screen(
                                                        ui,
                                                        &holiday.holiday_date,
                                                    ))
                                                    .size(8.0),
                                                );

                                                edit_optional_number(
                                                    ui,
                                                    numeric_editor_texts,
                                                    NumericEditorKey::PublicHoliday(holiday.payroll_timesheet_id, holiday.id),
                                                    &mut holiday.hours,
                                                );
                                            });
                                        }
                                    });

                                    if mileage_editor::cell(
                                        ui,
                                        mileage_enabled,
                                        week.travel_miles != 0.0,
                                    )
                                    .clicked()
                                        && mileage_enabled
                                    {
                                        self.mileage_editor =
                                            Some(mileage_editor::MileageEditor::new(
                                                record.id,
                                                week.id,
                                                assistant_name,
                                                &crate::date_utils::screen(
                                                    ui,
                                                    &week.week_commencing,
                                                ),
                                                week.travel_miles,
                                            ));
                                    }

                                    ui.end_row();
                                }
                            });
                    });

                    let hours_or_details_changed = leave_baseline.as_ref().is_some_and(|b|
                        !weeks_equal(&b.weeks, weeks)
                            || !public_holidays_equal(&b.public_holidays, holidays)
                            || !annual_leave_equal(&b.annual_leave, annual_leave)
                            || !optional_hours_equal(b.previous_cycle_hours, record.previous_cycle_hours));
                    Self::draw_returned_information(ui, application, record, &mut self.returned_hours_text, &mut self.returned_hours_status);
                    ui.label("Notes for Payroll Department");
                    ui.add_enabled(!read_only, egui::TextEdit::multiline(&mut record.payroll_department_notes)
                        .id_salt(("payroll_department_notes", record.id)).desired_rows(3).desired_width(f32::INFINITY));
                    let notes_valid = crate::payroll_timesheet_repository::validate_payroll_department_notes(&record.payroll_department_notes).is_ok();
                    ui.label(format!("{} / 256 characters", record.payroll_department_notes.chars().count()));
                    if !notes_valid {
                        ui.colored_label(ui.visuals().error_fg_color, "Maximum 256 characters; shorten the note before saving. Input has not been truncated.");
                    }
                    let record_id = record.id;
                    let save_label = format!("Save {}", assistant_name);
                    let changed = pending_editor_dirty || hours_or_details_changed
                        || leave_baseline.as_ref().is_some_and(|b|
                            b.payroll_department_notes != record.payroll_department_notes);
                    (notes_valid, changed, save_label, record_id)
                }).inner;
            let (record, weeks, assistant_name) = &self.weeks[record_index];
            match snapshot_state {
                Some(SnapshotState::Submitted) => {
                    ui.label("Previously submitted — amend, Save and regenerate; sending remains separate");
                }
                Some(SnapshotState::Indeterminate) => {
                    ui.label("Delivery status is indeterminate — read-only");
                }
                Some(SnapshotState::Candidate) => {
                    ui.label(
                        "Generated candidate — changes require regeneration before sending",
                    );
                }
                None => {}
            }

            if read_only {
                ui.horizontal(|ui| {
                    ui.label("Review sickness dates / authorised sickness-only correction:");
                    if let Some(week) = weeks.first() {
                        if ui.button("Review all sickness dates").clicked() {
                            if let Err(error)=self.sickness_ui.open_cycle(ui, application, record, &week.week_commencing, assistant_name) { self.status_message=error.to_string(); }
                        }
                    }
                });
            }

            if self.duplicate_ui.show_scoped(ui, application, Some(pa)) {
                review_changed = true;
            }
            let (record, _, name) = &self.weeks[record_index];
            review_changed |= self.review_ui.show_pa(ui, application, record, name, changed);
            if let Some(start) = parse_date(&operational_schedule.first_week_commencing) {
                let calendar = crate::public_holidays::for_application(application, start);
                for warning in &calendar.warnings {
                    ui.label(warning);
                }
                if self.holiday_binding.as_ref().is_some_and(|binding| *binding != calendar.binding) {
                    ui.colored_label(egui::Color32::YELLOW, "Holiday calendar changed: reload preparation before saving or generating.");
                }
                for difference in crate::public_holidays::comparison(
                    &calendar.binding, &self.public_holidays[record_index],
                ) {
                    ui.label(difference);
                }
            }
            if self.save_errors.get(&record_id).is_none()
                && (self.status_message.contains("failed") || self.status_message.starts_with("Save or discard"))
            {
                ui.colored_label(ui.visuals().error_fg_color, &self.status_message);
            }
            if let Some(error) = self.save_errors.get(&record_id) {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
            if !read_only && crate::gui_controls::save_button_enabled(ui, save_label, changed, notes_valid).clicked() {
                if let Err(error) = self.save_current(application) {
                    self.status_message = preparation_save_error(error.as_ref());
                    self.save_errors
                        .insert(self.weeks[record_index].0.id, self.status_message.clone());
                }
            }
            finish_active_panel(ui, active_panel);
        }

        self.sickness_ui.show(ui, application, &self.weeks);
        if self.sickness_ui.take_changed() {
            if let Err(e) = self.refresh_candidate_indicators(application) {
                self.status_message = format!(
                    "Sickness saved; candidate indicator refresh failed: {e}. Reopen preparation."
                );
            }
            ui.ctx().request_repaint();
        }
        let action = self
            .mileage_editor
            .as_mut()
            .and_then(|editor| editor.show(ui.ctx()));
        match action {
            Some(mileage_editor::Action::Close) => self.mileage_editor = None,
            Some(mileage_editor::Action::Save(value)) => {
                if let Err(error) = self.save_mileage(application, value) {
                    self.mileage_editor.as_mut().unwrap().error = error.to_string();
                }
            }
            None => {}
        }
        if self.selected_pa.is_none() && !self.status_message.is_empty() {
            ui.label(&self.status_message);
        }
        if review_changed && !self.has_unsaved_changes() {
            self.reload_evidence_preserving_selection();
            ui.ctx().request_repaint();
        }

    }

    #[cfg(test)]
    fn show_returned_information(&mut self, ui: &mut egui::Ui, app: &Application, index: usize) {
        Self::draw_returned_information(ui, app, &mut self.weeks[index].0,
            &mut self.returned_hours_text, &mut self.returned_hours_status);
    }

    fn draw_returned_information(
        ui: &mut egui::Ui,
        app: &Application,
        record: &mut PayrollTimesheet,
        returned_hours_text: &mut HashMap<i64, String>,
        returned_hours_status: &mut HashMap<i64, String>,
    ) {
        let text = returned_hours_text
            .entry(record.id)
            .or_insert_with(|| {
                record
                    .actual_in_lieu_hours
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_default()
            });
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.strong("Returned payroll information");
            ui.label("Actual in-lieu hours awarded by Payroll");
            ui.label("Leave blank until Payroll confirms the figure. This does not change the outgoing timesheet or worked hours.");
            ui.add(egui::TextEdit::singleline(text).id_salt(("actual_in_lieu", record.id)).desired_width(100.0));
            let mut save = false;
            let mut clear = false;
            ui.horizontal(|ui| {
                save = crate::gui_controls::save_button(ui,"Save returned hours",*text!=record.actual_in_lieu_hours.map(|v|format!("{v:.2}")).unwrap_or_default()).clicked();
                clear = ui.button("Clear returned hours").clicked();
            });
            if save || clear {
                let saved_text = record.actual_in_lieu_hours.map(|v| format!("{v:.2}")).unwrap_or_default();
                let value = if clear { Ok(None) } else if *text == saved_text {
                    // Formatting to two decimals is display-only, not a precision-changing edit.
                    Ok(record.actual_in_lieu_hours)
                } else { parse_actual_in_lieu(text) };
                match value.and_then(|value| {
                    app.payroll_timesheet_repository.save_actual_in_lieu_hours(record.id, value).map_err(|e| e.to_string())?;
                    Ok(value)
                }) {
                    Ok(value) => {
                        record.actual_in_lieu_hours = value;
                        *text = value.map(|v| format!("{v:.2}")).unwrap_or_default();
                        returned_hours_status.insert(record.id, "Returned hours saved. Outgoing payroll unchanged.".into());
                    }
                    Err(error) => { returned_hours_status.insert(record.id, error); }
                }
            }
            if let Some(message) = returned_hours_status.get(&record.id) { ui.label(message); }
        });
    }

    fn save_mileage(
        &mut self,
        app: &Application,
        value: f64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let editor = self
            .mileage_editor
            .as_ref()
            .ok_or("No mileage editor open")?;
        let record_id = editor.record_id;
        let week_id = editor.week_id;
        let record = self
            .weeks
            .iter()
            .find(|(record, _, _)| record.id == record_id)
            .ok_or("Payroll period changed")?;
        if Some(record.0.personal_assistant_id) != self.selected_pa
            || self.blocked(record_id, record.0.personal_assistant_id)
        {
            return Err("This payroll record is not available for editing".into());
        }
        let invalidated = app
            .payroll_timesheet_repository
            .save_week_mileage(record_id, week_id, value)?;
        for (_, weeks, _) in &mut self.weeks {
            if let Some(week) = weeks.iter_mut().find(|week| week.id == week_id) {
                week.travel_miles = value;
            }
        }
        if let Some(baseline) = self.preparation_baselines.get_mut(&record_id) {
            if let Some(week) = baseline.weeks.iter_mut().find(|week| week.id == week_id) {
                week.travel_miles = value;
            }
        }
        self.numeric_editor_texts
            .remove(&NumericEditorKey::TravelMiles(week_id));
        if invalidated {
            self.snapshot_states.remove(&record_id);
        }
        self.mileage_editor.as_mut().unwrap().saved(value);
        Ok(())
    }

    fn reload_evidence_preserving_selection(&mut self) {
        let restore = self
            .bound_period
            .clone()
            .zip(self.selected_pa);
        self.reload();
        self.restore_selection = restore;
    }

    fn activate_pa(&mut self, selected: Option<i64>) {
        self.selected_pa = selected;
        if let Some(pa) = selected {
            // Consume once per load, after the persisted baseline was captured.
            // Rendering, editing or deleting a suggestion must not recreate it.
            if let Some(note) = self.leaving_note_suggestions.remove(&pa) {
                if let Some((record, _, _)) = self
                    .weeks
                    .iter_mut()
                    .find(|(r, _, _)| r.personal_assistant_id == pa)
                {
                    if record.payroll_department_notes.trim().is_empty() {
                        record.payroll_department_notes = note;
                    }
                }
            }
        }
        self.scroll_to_active = true;
    }

    // Inspection uses labels, never disabled editors: even rendering an annual
    // leave editor can normalise draft rows. Lower sections must stay persisted.
    fn refresh_candidate_indicators(
        &mut self,
        application: &Application,
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (record, _, _) in &self.weeks {
            let metadata = application
                .payroll_worked_item_repository
                .snapshot_metadata(record.id)?
                .map(|m| m.state);
            let stage = crate::payroll_evidence::lifecycle::stage(
                &*crate::payroll_evidence::open(application)?,
                record,
            )?;
            let state = match stage {
                crate::payroll_evidence::lifecycle::Stage::Submitted
                | crate::payroll_evidence::lifecycle::Stage::Settled => {
                    Some(SnapshotState::Submitted)
                }
                crate::payroll_evidence::lifecycle::Stage::Indeterminate => {
                    Some(SnapshotState::Indeterminate)
                }
                _ => metadata,
            };
            match state {
                Some(state) => {
                    self.snapshot_states.insert(record.id, state);
                }
                None => {
                    self.snapshot_states.remove(&record.id);
                }
            }
        }
        Ok(())
    }
    fn request_pa(&mut self, selected: Option<i64>) {
        if selected != self.selected_pa {
            if self.has_unsaved_changes() {
                self.unsaved_error = None;
                self.pending_pa = selected;
            } else {
                self.activate_pa(selected);
            }
        }
    }

    fn finish_pa_switch(&mut self, proceed: bool) {
        if proceed {
            self.activate_pa(self.pending_pa);
        }
        self.pending_pa = None;
    }

    fn blocked(&self, record: i64, pa: i64) -> bool {
        if self.review_ui.historical(record) {return false;}
        self.review_ui.blocks_preparation(record)
            || self.bound_period.as_ref()
                .and_then(|p| crate::models::parse_employment_date(&p.first_week_commencing))
                .is_some_and(|start| self.current_duplicates(pa, start))
    }

    fn current_duplicates(&self, pa: i64, start: chrono::NaiveDate) -> bool {
        let dates = start..=start + chrono::Duration::days(27);
        self.duplicate_ui.pending.iter().any(|group| group.candidates.iter().any(|entry| {
            entry.pa == pa && entry.date().is_ok_and(|date| dates.contains(&date))
        }))
    }

    fn returned_hours_draft(&self, record: &PayrollTimesheet) -> Option<&str> {
        self.returned_hours_text.get(&record.id)
            .filter(|text| **text != record.actual_in_lieu_hours.map(|value| format!("{value:.2}")).unwrap_or_default())
            .map(String::as_str)
    }

    pub fn has_unsaved_changes(&self) -> bool {
        let Some((record, weeks, _)) = self
            .weeks
            .iter()
            .find(|(r, _, _)| Some(r.personal_assistant_id) == self.selected_pa)
        else {
            return false;
        };
        self.returned_hours_draft(record).is_some() || self.preparation_is_dirty(record, weeks)
    }

    fn preparation_is_dirty(&self, record: &PayrollTimesheet, weeks: &[PayrollTimesheetWeek]) -> bool {
        let Some(baseline) = self.preparation_baselines.get(&record.id) else {
            return false;
        };
        let index = self
            .weeks
            .iter()
            .position(|(r, _, _)| r.id == record.id)
            .unwrap();
        let holidays = &self.public_holidays[index];
        let pending = |key, value| {
            self.numeric_editor_texts.get(&key).is_some_and(|text| {
                // Display formatting alone is not an edit (e.g. a retained 1/3
                // rendered as 0.33). Invalid in-progress text is still an edit.
                if *text == numeric_editor_text(value) {
                    return false;
                }
                if text.trim().is_empty() {
                    return value != 0.0;
                }
                text.trim()
                    .parse::<f64>()
                    .map_or(true, |parsed| parsed != value)
            })
        };
        let pending_numeric = weeks.iter().any(|week| {
            [
                (NumericEditorKey::Worked(week.id), week.worked_hours),
                (
                    NumericEditorKey::AnnualLeave(week.id),
                    week.annual_leave_hours,
                ),
                (NumericEditorKey::SickLeave(week.id), week.sick_leave_hours),
                (NumericEditorKey::TravelMiles(week.id), week.travel_miles),
            ]
            .into_iter()
            .any(|(key, value)| pending(key, value))
        }) || holidays
            .iter()
            .any(|holiday| pending(NumericEditorKey::PublicHoliday(holiday.payroll_timesheet_id, holiday.id), holiday.hours));
        pending_numeric
            || baseline.payroll_department_notes != record.payroll_department_notes
            || !weeks_equal(&baseline.weeks, weeks)
            || !public_holidays_equal(&baseline.public_holidays, holidays)
            || !annual_leave_equal(
                &baseline.annual_leave,
                self.annual_leave
                    .get(&record.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
            )
            || !optional_hours_equal(baseline.previous_cycle_hours, record.previous_cycle_hours)
    }

    fn discard_current(&mut self) {
        if let Some((record, weeks, _)) = self
            .weeks
            .iter_mut()
            .find(|(r, _, _)| Some(r.personal_assistant_id) == self.selected_pa)
        {
            self.returned_hours_text.remove(&record.id);
            self.returned_hours_status.remove(&record.id);
            if let Some(baseline) = self.preparation_baselines.get(&record.id) {
                record.payroll_department_notes = baseline.payroll_department_notes.clone();
                record.previous_cycle_hours = baseline.previous_cycle_hours;
                *weeks = baseline.weeks.clone();
                let index = self.records.iter().position(|r| r.id == record.id).unwrap();
                self.public_holidays[index] = baseline.public_holidays.clone();
                self.annual_leave
                    .insert(record.id, baseline.annual_leave.clone());
                self.numeric_editor_texts.clear();
                self.save_errors.remove(&record.id);
            }
        }
    }

    fn save_current(
        &mut self,
        application: &Application,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let index = self
            .weeks
            .iter()
            .position(|(r, _, _)| Some(r.personal_assistant_id) == self.selected_pa)
            .ok_or("No PA selected")?;
        let returned_hours = self.returned_hours_draft(&self.weeks[index].0)
            .map(parse_actual_in_lieu).transpose()?;
        if let Some(hours) = returned_hours {
            let (record, weeks, _) = &self.weeks[index];
            if !self.preparation_is_dirty(record, weeks)
                && !self.public_holidays[index].iter().any(|row| row.id < 0)
            {
                let id = record.id;
                application.payroll_timesheet_repository.save_actual_in_lieu_hours(id, hours)?;
                self.weeks[index].0.actual_in_lieu_hours = hours;
                self.returned_hours_text.remove(&id);
                self.returned_hours_status.remove(&id);
                return Ok(());
            }
        }
        let db = crate::payroll_evidence::open(application)?;
        let _guard = crate::timesheet_delivery::production_lock(&db)?;
        let start = parse_date(
            &self
                .schedule
                .as_ref()
                .ok_or("No period selected")?
                .first_week_commencing,
        )
        .ok_or("Invalid period date")?;
        crate::public_holidays::verify(
            application,
            start,
            self.holiday_binding
                .as_ref()
                .ok_or("Reload preparation to review holiday data")?,
        )?;

        let legacy_draft = crate::payroll_evidence::manual_preparation::latest(&db, self.weeks[index].0.id)?;
        if legacy_draft.is_some() {
            let record = &self.weeks[index].0;
            let dates = std::array::from_fn(|week| start + chrono::Duration::weeks(week as i64));
            let hours = crate::payroll_evidence::reconciliation::calculate(application, record, &dates, None)?;
            let adjustments = application.payroll_worked_item_repository.get_manual_adjustments(record.id)?;
            for (index, minutes) in hours.week_totals_minutes.iter().enumerate() {
                let week = (index + 1) as i64;
                let delta = adjustments.iter().find(|row| row.week_number == week)
                    .map_or(0, |row| row.adjustment_minutes);
                self.worked_hours_baselines.insert((record.id, week), minutes - delta);
            }
        }
        let (record, weeks, name) = &mut self.weeks[index];
        let holidays = &mut self.public_holidays[index];
        let leave = self.annual_leave.entry(record.id).or_default();
        let mut editor_texts = self.numeric_editor_texts.clone();
        let mut edited_weeks = weeks.clone();
        let mut edited_holidays = holidays.clone();
        commit_record_numeric_editors(&mut editor_texts, &mut edited_weeks, &mut edited_holidays);
        let result = save_preparation_record(
            application,
            self.bound_period.as_ref(),
            self.schedule.as_ref().ok_or("No period selected")?,
            record,
            &edited_weeks,
            &edited_holidays,
            leave,
            &self.worked_hours_baselines,
            self.preparation_baselines.get(&record.id),
            returned_hours,
        )?;
        if edited_holidays.iter().any(|row| row.id < 0) {
            let saved = application.payroll_timesheet_repository.get_public_holidays(record.id)?;
            for row in edited_holidays.iter_mut().filter(|row| row.id < 0) {
                let stored = saved.iter().find(|stored| {
                    stored.week_number == row.week_number
                        && crate::date_utils::same(&stored.holiday_date, &row.holiday_date)
                }).ok_or("Saved public holiday could not be reloaded")?;
                editor_texts.remove(&NumericEditorKey::PublicHoliday(record.id, row.id));
                row.id = stored.id;
            }
        }
        self.numeric_editor_texts = editor_texts;
        *weeks = edited_weeks;
        *holidays = edited_holidays;
        if let Some(hours) = returned_hours {
            record.actual_in_lieu_hours = hours;
            self.returned_hours_text.remove(&record.id);
            self.returned_hours_status.remove(&record.id);
        }
        *leave = result.normalised_annual_leave;
        for (index, week) in weeks.iter_mut().enumerate() {
            week.public_holiday_hours = result.public_holiday_totals[index];
            week.annual_leave_hours = result.annual_leave_totals[index];
        }
        if result.candidate_invalidated {
            self.snapshot_states.remove(&record.id);
        }
        self.preparation_baselines.insert(
            record.id,
            preparation_baseline(application, record, weeks, holidays)?,
        );
        self.save_errors.remove(&record.id);
        self.status_message = if result.candidate_invalidated {
            format!(
                "Payroll Timesheet saved for {name}. Regenerate the PDF before production sending."
            )
        } else if result.changed {
            format!("Payroll Timesheet saved for {name}.")
        } else {
            format!("No changes to save for {name}.")
        };
        if let Err(error)=self.review_ui.refresh_audit(application,record) {
            self.status_message.push_str(&format!(" Audit view refresh failed: {error}; reopen preparation to view retained history."));
        }
        Ok(())
    }

    pub(crate) fn resolve_unsaved(
        &mut self,
        application: &Application,
        choice: UnsavedChoice,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        match choice {
            UnsavedChoice::Save => {
                self.save_current(application)?;
                Ok(true)
            }
            UnsavedChoice::Discard => {
                self.discard_current();
                Ok(true)
            }
            UnsavedChoice::Cancel => Ok(false),
        }
    }

    // Some(true): saved/discarded; Some(false): cancelled; None: still pending.
    pub fn unsaved_dialog(
        &mut self,
        ctx: &egui::Context,
        application: &Application,
    ) -> Option<bool> {
        let mut result = None;
        egui::Modal::new(egui::Id::new("unsaved_payroll_preparation")).show(ctx, |ui| {
            ui.heading("Unsaved payroll preparation changes");
            ui.horizontal(|ui| {
                for (label, choice) in [
                    ("Save and continue", UnsavedChoice::Save),
                    ("Discard changes and continue", UnsavedChoice::Discard),
                    ("Cancel", UnsavedChoice::Cancel),
                ] {
                    if crate::gui_controls::save_button(ui,label,matches!(choice,UnsavedChoice::Save)).clicked() {
                        match self.resolve_unsaved(application, choice) {
                            Ok(proceed) => {
                                self.unsaved_error = None;
                                result = Some(proceed);
                            }
                            Err(error) => {
                                self.status_message = preparation_save_error(error.as_ref());
                                self.unsaved_error = Some(self.status_message.clone());
                            }
                        }
                    }
                }
            });
            if let Some(error) = &self.unsaved_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
        result
    }

    fn rebind_if_operational_period_changed(
        &mut self,
        operational_schedule: &PayrollSchedule,
    ) -> bool {
        let changed = self
            .bound_period
            .as_ref()
            .is_some_and(|bound| *bound != BoundPayrollPeriod::from(operational_schedule));
        if changed && !self.has_unsaved_changes() {
            self.reload();
        }
        changed
    }

    fn load(
        &mut self,
        application: &Application,
        schedule: &PayrollSchedule,
        period_label: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if self.duplicate_ui.prepared.is_none() {
            self.duplicate_ui.refresh(
                application,
                parse_date(&schedule.first_week_commencing).map(|d| d + chrono::Duration::days(27)),
            )?;
        }
        let evidence_preflight = self
            .duplicate_ui
            .prepared
            .take()
            .ok_or("Duplicate preflight unavailable")?;
        let payroll_year = schedule.payroll_year.clone();

        self.cycle_number = schedule.cycle_number;
        self.schedule = Some(schedule.clone());
        self.bound_period = Some(BoundPayrollPeriod::from(schedule));
        self.period_label = period_label.to_string();
        let previous_schedule = application
            .payroll_schedule_repository
            .resolve_previous(&schedule)?;

        let assistants = application.personal_assistant_repository.get_all()?;
        let existing_records = application
            .payroll_timesheet_repository
            .get_all_for_cycle(&payroll_year, schedule.cycle_number)?;
        let existing_personal_assistant_ids = existing_records
            .iter()
            .map(|record| record.personal_assistant_id)
            .collect::<std::collections::HashSet<_>>();

        let first_week =
            parse_date(&schedule.first_week_commencing).ok_or("Invalid payroll schedule date.")?;

        let week_dates = [
            first_week,
            first_week + chrono::Duration::days(7),
            first_week + chrono::Duration::days(14),
            first_week + chrono::Duration::days(21),
        ];

        let week_date_strings = [
            format_date(week_dates[0]),
            format_date(week_dates[1]),
            format_date(week_dates[2]),
            format_date(week_dates[3]),
        ];

        // ------------------------------------------------------------
        // Determine selected regional public-holiday
        // holidays that fall within this four-week payroll cycle.
        // ------------------------------------------------------------

        let calendar = crate::public_holidays::for_application(application, first_week);
        self.holiday_binding = Some(calendar.binding.clone());
        let bank_holidays = calendar.binding.dates;

        let holiday_definitions: Vec<(i64, String)> = bank_holidays
            .into_iter()
            .filter_map(|holiday_date| {
                for index in 0..4 {
                    let start = week_dates[index];
                    let end = start + chrono::Duration::days(6);

                    if holiday_date >= start && holiday_date <= end {
                        return Some(((index + 1) as i64, format_date(holiday_date)));
                    }
                }

                None
            })
            .collect();

        self.records.clear();
        self.weeks.clear();
        self.public_holidays.clear();
        self.annual_leave.clear();
        self.save_errors.clear();
        self.worked_hours_baselines.clear();
        self.snapshot_states.clear();
        self.preparation_baselines.clear();
        self.numeric_editor_texts.clear();
        self.assistant_mileage_enabled.clear();

        for assistant in &assistants {
            if !self.historical_preparations && !assistant.is_currently_active() { continue; }
            if !assistant.eligible_for_period(
                first_week,
                first_week + chrono::Duration::days(27),
                existing_personal_assistant_ids.contains(&assistant.id),
            )? {
                continue;
            }

            self.assistant_mileage_enabled
                .insert(assistant.id, assistant.mileage_enabled);

            let assistant_name = format!("{} {}", assistant.first_name, assistant.surname);

            let existing = application
                .payroll_timesheet_repository
                .get_for_cycle_and_pa(&payroll_year, schedule.cycle_number, assistant.id)?;

            let record = match existing {
                Some(record) => record,

                None => {
                    // Start empty; the shared evidence reconciliation below is
                    // the sole source of payable hours for a new preparation.
                    let previous_cycle_hours = None;
                    let current_cycle_hours = [0.0; 4];

                    let id = application.payroll_timesheet_repository.insert(
                        &payroll_year,
                        schedule.cycle_number,
                        assistant.id,
                        previous_cycle_hours,
                        &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                    )?;

                    application
                        .payroll_timesheet_repository
                        .create_missing_weeks(id, &week_date_strings, &current_cycle_hours)?;

                    application
                        .payroll_timesheet_repository
                        .get_for_cycle_and_pa(&payroll_year, schedule.cycle_number, assistant.id)?
                        .ok_or("Failed creating payroll timesheet.")?
                }
            };

            let snapshot_state = application
                .payroll_worked_item_repository
                .snapshot_metadata(record.id)?
                .map(|metadata| metadata.state);
            let stage = crate::payroll_evidence::lifecycle::stage(
                &*crate::payroll_evidence::open(application)?,
                &record,
            )?;
            let snapshot_state = match stage {
                crate::payroll_evidence::lifecycle::Stage::Settled
                | crate::payroll_evidence::lifecycle::Stage::Submitted => {
                    Some(SnapshotState::Submitted)
                }
                crate::payroll_evidence::lifecycle::Stage::Indeterminate => {
                    Some(SnapshotState::Indeterminate)
                }
                _ => snapshot_state,
            };
            if let Some(state) = snapshot_state {
                self.snapshot_states.insert(record.id, state);
            }

            let duplicates = self.current_duplicates(assistant.id, first_week);
            self.review_ui
                .refresh_record(application, &record, duplicates, &evidence_preflight)?;
            if duplicates
                || self.review_ui.blocks_preparation(record.id)
                || matches!(
                    snapshot_state,
                    Some(SnapshotState::Submitted | SnapshotState::Indeterminate)
                )
            {
                let mut weeks = application
                    .payroll_timesheet_repository
                    .get_weeks(record.id)?;
                if let Some(draft) = crate::payroll_evidence::manual_preparation::latest(
                    &*crate::payroll_evidence::open(application)?, record.id,
                )? {
                    for week in &mut weeks {
                        week.worked_hours = draft.week_totals()[(week.week_number - 1) as usize] as f64 / 60.0;
                    }
                }
                let mut holidays = application
                    .payroll_timesheet_repository
                    .get_public_holidays(record.id)?;
                if stage == crate::payroll_evidence::lifecycle::Stage::Editable && !duplicates {
                    suggest_missing_public_holidays(record.id, &holiday_definitions, &mut holidays);
                }
                self.preparation_baselines.insert(
                    record.id,
                    preparation_baseline(application, &record, &weeks, &holidays)?,
                );
                self.annual_leave.insert(
                    record.id,
                    application
                        .payroll_timesheet_repository
                        .get_annual_leave(record.id)?,
                );
                let adjustments=application.payroll_worked_item_repository.get_manual_adjustments(record.id)?;
                for week in &weeks {
                    let adjustment=adjustments.iter().find(|a|a.week_number==week.week_number).map_or(0,|a|a.adjustment_minutes);
                    self.worked_hours_baselines.insert((record.id,week.week_number),(week.worked_hours*60.0).round() as i64-adjustment);
                }
                self.records.push(record.clone());
                self.weeks.push((record, weeks, assistant_name));
                self.public_holidays.push(holidays);
                continue;
            }

            let stored_weeks = application
                .payroll_timesheet_repository
                .get_weeks(record.id)?;
            let stored_holidays = application
                .payroll_timesheet_repository
                .get_public_holidays(record.id)?;
            validate_public_holiday_consistency(&stored_weeks, &stored_holidays).map_err(
                |error| {
                    format!(
                        "Public-holiday data for {assistant_name} requires review before editing: {error}"
                    )
                },
            )?;

            // --------------------------------------------------------
            // Recalculate the worked hours from the current
            // Hours Keeper data whenever the payroll screen loads.
            //
            // This is important because the underlying timesheet
            // data may have been corrected since this payroll record
            // was originally created.
            //
            // Only worked hours and the previous-cycle adjustment
            // are recalculated here. Annual leave, sick leave,
            // public holidays and mileage are left untouched.
            // --------------------------------------------------------

            let previous_record = if let Some(previous_schedule) = &previous_schedule {
                application
                    .payroll_timesheet_repository
                    .get_for_cycle_and_pa(
                        &previous_schedule.payroll_year,
                        previous_schedule.cycle_number,
                        assistant.id,
                    )?
            } else {
                None
            };
            let historical_backfill = application
                .payroll_worked_item_repository
                .get_manual_adjustments(record.id)?
                .iter()
                .any(|adjustment| {
                    crate::historical_adjustment_compatibility::is_historical_adjustment_reason(
                        adjustment.reason.as_deref(),
                    )
                });
            let previous_context = if let Some(previous_record) = &previous_record {
                let previous_weeks = application
                    .payroll_timesheet_repository
                    .get_weeks(previous_record.id)?;
                previous_weeks
                    .get(2)
                    .and_then(|week| parse_date(&week.week_commencing))
                    .map(
                        |week_three_start| crate::pay_rate_allocation::PreviousCycleContext {
                            payroll_timesheet_id: previous_record.id,
                            week_three_start,
                            legacy_adjustment_minutes: record
                                .previous_cycle_hours
                                .map(|hours| (hours * 60.0).round() as i64)
                                .unwrap_or(0),
                        },
                    )
            } else if historical_backfill && record.previous_cycle_hours.is_some() {
                Some(crate::pay_rate_allocation::PreviousCycleContext {
                    payroll_timesheet_id: record.id,
                    week_three_start: week_dates[0],
                    legacy_adjustment_minutes: record
                        .previous_cycle_hours
                        .map(|hours| (hours * 60.0).round() as i64)
                        .unwrap_or(0),
                })
            } else {
                None
            };
            let reconciled = crate::payroll_evidence::reconciliation::calculate_prepared(
                application,
                &record,
                &week_dates,
                previous_context.as_ref(),
                self.review_ui
                    .preparation_plan(record.id)
                    .ok_or("Preparation evidence plan unavailable")?,
            )?;
            let previous_cycle_hours = (reconciled.previous_cycle_minutes != 0)
                .then(|| reconciled.previous_cycle_minutes as f64 / 60.0);
            let current_cycle_hours =
                std::array::from_fn(|index| reconciled.week_totals_minutes[index] as f64 / 60.0);

            let reconciled_changes_persisted = record
                .previous_cycle_hours
                .map(|hours| (hours * 60.0).round() as i64)
                .unwrap_or(0)
                != reconciled.previous_cycle_minutes
                || stored_weeks.len() != 4
                || stored_weeks.iter().any(|week| {
                    !(1..=4).contains(&week.week_number)
                        || (week.worked_hours * 60.0).round() as i64
                            != reconciled.week_totals_minutes[(week.week_number - 1) as usize]
                });
            let candidate_items_changed = if snapshot_state == Some(SnapshotState::Candidate) {
                !crate::payroll_evidence::lifecycle::payroll_items_equal(
                    &application
                        .payroll_worked_item_repository
                        .get_snapshot_items(record.id)?,
                    &reconciled.snapshot_items,
                )
            } else {
                false
            };
            let invalidate_candidate = snapshot_state == Some(SnapshotState::Candidate)
                && (reconciled_changes_persisted || candidate_items_changed);

            let manual_adjustments = application
                .payroll_worked_item_repository
                .get_manual_adjustments(record.id)?;
            for index in 0..4 {
                let adjustment = manual_adjustments
                    .iter()
                    .find(|adjustment| adjustment.week_number == (index + 1) as i64)
                    .map(|adjustment| adjustment.adjustment_minutes)
                    .unwrap_or(0);
                self.worked_hours_baselines.insert(
                    (record.id, (index + 1) as i64),
                    reconciled.week_totals_minutes[index] - adjustment,
                );
            }

            if reconciled_changes_persisted || invalidate_candidate {
                let candidate_invalidated = application
                    .payroll_timesheet_repository
                    .reconcile_editable_hours_atomically(
                        record.id,
                        previous_cycle_hours,
                        &week_date_strings,
                        &current_cycle_hours,
                        &chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
                        invalidate_candidate,
                    )?;
                if candidate_invalidated {
                    self.snapshot_states.remove(&record.id);
                }
            }

            let record = application
                .payroll_timesheet_repository
                .get_for_cycle_and_pa(&payroll_year, schedule.cycle_number, assistant.id)?
                .ok_or("Failed reloading payroll timesheet.")?;

            let weeks = application
                .payroll_timesheet_repository
                .get_weeks(record.id)?;

            // --------------------------------------------------------
            // Suggest selected calendar dates for new preparation in this
            // payroll cycle exist for this PA.
            //
            // Existing records are preserved, including their hours.
            // New records are created with zero hours.
            // --------------------------------------------------------

            // New preparations receive the full calendar. Existing preparations
            // retain their rows and offer missing calendar dates as unsaved fields.
            if !existing_personal_assistant_ids.contains(&assistant.id) {
                application
                    .payroll_timesheet_repository
                    .create_missing_public_holidays(record.id, &holiday_definitions)?;
            }

            let mut holidays = application
                .payroll_timesheet_repository
                .get_public_holidays(record.id)?;
            if stage == crate::payroll_evidence::lifecycle::Stage::Editable {
                suggest_missing_public_holidays(record.id, &holiday_definitions, &mut holidays);
            }

            self.preparation_baselines.insert(
                record.id,
                preparation_baseline(application, &record, &weeks, &holidays)?,
            );

            self.annual_leave.insert(
                record.id,
                application
                    .payroll_timesheet_repository
                    .get_annual_leave(record.id)?,
            );
            self.records.push(record.clone());

            self.weeks.push((record, weeks, assistant_name));

            self.public_holidays.push(holidays);
        }

        self.leaving_note_suggestions.clear();
        for assistant in &assistants {
            let Some(leaving) = assistant
                .leaving_date
                .as_deref()
                .and_then(crate::models::parse_employment_date)
            else {
                continue;
            };
            if leaving < first_week || leaving > first_week + chrono::Duration::days(27) {
                continue;
            }
            if self.weeks.iter().any(|(record, _, _)| {
                record.personal_assistant_id == assistant.id
                    && record.payroll_department_notes.trim().is_empty()
                    && !self.blocked(record.id, assistant.id)
                    && !matches!(
                        self.snapshot_states.get(&record.id),
                        Some(SnapshotState::Submitted | SnapshotState::Indeterminate)
                    )
            }) {
                self.leaving_note_suggestions.insert(
                    assistant.id,
                    format!(
                        "Leaving date {}. Please include any hours in lieu in final pay.",
                        leaving.format("%d/%m/%Y")
                    ),
                );
            }
        }

        self.dropdown_pas = ordered_pas(
            &assistants,
            &self
                .weeks
                .iter()
                .map(|(r, _, _)| {
                    (
                        r.personal_assistant_id,
                        self.blocked(r.id, r.personal_assistant_id)
                            || self.review_ui.unresolved(r.id),
                    )
                })
                .collect::<Vec<_>>(),
        );
        let first = self.restore_selection.take()
            .filter(|(period, pa)| *period == BoundPayrollPeriod::from(schedule)
                && self.dropdown_pas.contains(pa))
            .map(|(_, pa)| pa)
            .or_else(|| self.dropdown_pas.first().copied());
        self.activate_pa(first);
        self.sickness_ui.refresh(application, &self.weeks)?;
        self.status_message = format!("Loaded {} Payroll Timesheets.", self.weeks.len());

        Ok(())
    }
}

fn ordered_pas(
    assistants: &[crate::models::PersonalAssistant],
    eligible: &[(i64, bool)],
) -> Vec<i64> {
    let mut ordered = eligible.to_vec();
    // Stable sorting keeps normal PA order among unresolved actions and ties.
    ordered.sort_by_key(|(id, unresolved)| {
        let date = if *unresolved {
            chrono::NaiveDate::MIN
        } else {
            assistants
                .iter()
                .find(|pa| pa.id == *id)
                .and_then(|pa| pa.start_date.as_deref())
                .and_then(crate::models::parse_employment_date)
                .unwrap_or(chrono::NaiveDate::MAX)
        };
        (!*unresolved, date)
    });
    ordered.into_iter().map(|(id, _)| id).collect()
}

#[cfg(test)]
fn default_pa(
    assistants: &[crate::models::PersonalAssistant],
    eligible: &[(i64, bool)],
) -> Option<i64> {
    ordered_pas(assistants, eligible).first().copied()
}

fn preparation_baseline(
    application: &Application,
    record: &PayrollTimesheet,
    weeks: &[PayrollTimesheetWeek],
    public_holidays: &[PayrollTimesheetPublicHoliday],
) -> Result<PreparationBaseline, rusqlite::Error> {
    Ok(PreparationBaseline {
        payroll_department_notes: record.payroll_department_notes.clone(),
        previous_cycle_hours: record.previous_cycle_hours,
        weeks: weeks.to_vec(),
        public_holidays: public_holidays.to_vec(),
        annual_leave: application
            .payroll_timesheet_repository
            .get_annual_leave(record.id)?,
        manual_adjustments: application
            .payroll_worked_item_repository
            .get_manual_adjustments(record.id)?,
    })
}

fn save_preparation_record(
    application: &Application,
    bound_period: Option<&BoundPayrollPeriod>,
    operational_schedule: &PayrollSchedule,
    record: &PayrollTimesheet,
    weeks: &[PayrollTimesheetWeek],
    public_holidays: &[PayrollTimesheetPublicHoliday],
    annual_leave: &[PayrollTimesheetAnnualLeave],
    worked_hours_baselines: &HashMap<(i64, i64), i64>,
    baseline: Option<&PreparationBaseline>,
    returned_hours: Option<Option<f64>>,
) -> Result<SaveResult, Box<dyn std::error::Error>> {
    crate::payroll_timesheet_repository::validate_payroll_department_notes(
        &record.payroll_department_notes,
    )?;
    let bound = bound_period.ok_or(
        "Payroll Timesheet Preparation is not bound to a payroll period. Reload the screen.",
    )?;
    let operational_identity = BoundPayrollPeriod::from(operational_schedule);
    if operational_identity.payroll_year != bound.payroll_year
        || operational_identity.cycle_number != bound.cycle_number
    {
        return Err("The operational payroll period changed while this screen was open. Reload Payroll Timesheet Preparation before saving.".into());
    }
    let stored_schedule = application
        .payroll_schedule_repository
        .get_for_year_and_cycle(&bound.payroll_year, bound.cycle_number)?
        .ok_or("The payroll schedule bound to this screen no longer exists. Reload Payroll Timesheet Preparation before saving.")?;
    if !crate::date_utils::same(
        &stored_schedule.first_week_commencing,
        &bound.first_week_commencing,
    ) || !crate::date_utils::same(&stored_schedule.pay_date, &bound.pay_date)
        || !crate::date_utils::same(
            &operational_schedule.first_week_commencing,
            &bound.first_week_commencing,
        )
        || !crate::date_utils::same(&operational_schedule.pay_date, &bound.pay_date)
    {
        return Err("The payroll schedule changed while this screen was open. Reload Payroll Timesheet Preparation before saving.".into());
    }

    crate::payroll_evidence::lifecycle::ensure_amendable(
        &*crate::payroll_evidence::open(application)?, record.id,
    )?;
    let mut weeks = weeks.to_vec();
    let previous_leave = application
        .payroll_timesheet_repository
        .get_annual_leave(record.id)?;
    let annual_leave = derive_annual_leave(record.id, &mut weeks, annual_leave, &previous_leave)?;
    let annual_leave_totals = std::array::from_fn(|index| weeks[index].annual_leave_hours);
    derive_public_holiday_aggregates(&mut weeks, public_holidays)?;
    validate_public_holiday_values(&weeks, public_holidays)?;
    let public_holiday_totals = std::array::from_fn(|index| weeks[index].public_holiday_hours);

    let existing_adjustments = application
        .payroll_worked_item_repository
        .get_manual_adjustments(record.id)?;
    let desired_adjustments = weeks
        .iter()
        .map(|week| {
            let final_minutes = (week.worked_hours * 60.0).round() as i64;
            let baseline_minutes = worked_hours_baselines
                .get(&(record.id, week.week_number))
                .copied()
                .unwrap_or(final_minutes);
            let existing = existing_adjustments
                .iter()
                .find(|adjustment| adjustment.week_number == week.week_number);
            let delta = final_minutes - baseline_minutes;
            let edited = baseline.and_then(|saved| saved.weeks.iter().find(|row| row.id == week.id))
                .is_some_and(|saved| (saved.worked_hours * 60.0).round() as i64 != final_minutes);
            let previous_carry = if week.week_number == 1 {
                (record.previous_cycle_hours.unwrap_or_default() * 60.0).round() as i64
            } else {
                0
            };
            let reason = if edited && existing.is_none_or(|old|
                !crate::historical_adjustment_compatibility::is_historical_adjustment_reason(old.reason.as_deref()))
            {
                crate::models::parse_employment_date(&week.week_commencing).map(|date| {
                    let label = crate::payroll_evidence::reconciliation::manual_hours_reason(
                        date, crate::payroll_evidence::reconciliation::today(),
                    );
                    format!("{label} | approved current minutes: {}", final_minutes - previous_carry)
                })
            } else if let Some(previous) = existing.filter(|previous|
                previous.adjustment_minutes == delta
                    || crate::payroll_evidence::reconciliation::manual_target(previous.reason.as_deref()).is_some()
                    || crate::historical_adjustment_compatibility::is_historical_adjustment_reason(previous.reason.as_deref())
            ) {
                previous.reason.clone()
            } else if delta != 0 {
                crate::models::parse_employment_date(&week.week_commencing).map(|date|
                    crate::payroll_evidence::reconciliation::manual_hours_reason(
                        date, crate::payroll_evidence::reconciliation::today(),
                    ).to_owned()
                )
            } else {
                None
            };
            ManualHoursAdjustment {
                week_number: week.week_number,
                adjustment_minutes: final_minutes - baseline_minutes,
                reason,
            }
        })
        .collect::<Vec<_>>();
    let desired_persisted_adjustments = desired_adjustments
        .iter()
        .filter(|adjustment| adjustment.adjustment_minutes != 0 || adjustment.reason.is_some())
        .cloned()
        .collect::<Vec<_>>();

    let legacy_draft = crate::payroll_evidence::manual_preparation::latest(
        &*crate::payroll_evidence::open(application)?, record.id,
    )?.is_some();
    // Suggested rows are part of the on-screen baseline so simply opening
    // preparation stays clean. An explicit Save still records them, including zero.
    let changed = legacy_draft || public_holidays.iter().any(|row| row.id < 0)
        || baseline.is_none_or(|baseline| {
        baseline.payroll_department_notes != record.payroll_department_notes
            || !optional_hours_equal(baseline.previous_cycle_hours, record.previous_cycle_hours)
            || !weeks_equal(&baseline.weeks, &weeks)
            || !public_holidays_equal(&baseline.public_holidays, public_holidays)
            || !annual_leave_equal(&baseline.annual_leave, &annual_leave)
            || baseline.manual_adjustments != desired_persisted_adjustments
    });
    if !changed {
        if let Some(hours) = returned_hours {
            application.payroll_timesheet_repository.save_actual_in_lieu_hours(record.id, hours)?;
        }
        return Ok(SaveResult {
            changed: false,
            candidate_invalidated: false,
            public_holiday_totals,
            annual_leave_totals,
            normalised_annual_leave: annual_leave,
        });
    }

    let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    let candidate_invalidated = application
        .payroll_timesheet_repository
        .save_preparation_with_returned_hours(
            record,
            &weeks,
            public_holidays,
            &annual_leave,
            &desired_adjustments,
            &now,
            returned_hours,
        )?;

    Ok(SaveResult {
        changed: true,
        candidate_invalidated,
        public_holiday_totals,
        annual_leave_totals,
        normalised_annual_leave: annual_leave,
    })
}

fn preparation_save_error(error: &(dyn std::error::Error + 'static)) -> String {
    // Repository validation uses this existing error variant; omit its SQL
    // parameter prefix in the user-facing message while preserving other errors.
    if let Some(rusqlite::Error::InvalidParameterName(message)) =
        error.downcast_ref::<rusqlite::Error>()
    {
        format!("Save failed: {message}")
    } else {
        format!("Save failed: {error}")
    }
}

fn annual_leave_equal(
    left: &[PayrollTimesheetAnnualLeave],
    right: &[PayrollTimesheetAnnualLeave],
) -> bool {
    let keys = |rows: &[PayrollTimesheetAnnualLeave], strict_edits: bool| {
        let mut values = rows
            .iter()
            .map(|row| {
                let unchanged = left
                    .iter()
                    .any(|old| old.id == row.id && old.leave_date == row.leave_date);
                let parsed = if strict_edits && !unchanged {
                    crate::date_utils::parse_input(&row.leave_date)
                } else {
                    crate::date_utils::parse_legacy(&row.leave_date)
                };
                (
                    row.payroll_timesheet_id,
                    row.week_number,
                    parsed
                        .map(crate::date_utils::iso)
                        .unwrap_or_else(|_| format!("invalid:{}", row.leave_date)),
                    row.hours.to_bits(),
                )
            })
            .collect::<Vec<_>>();
        values.sort();
        values
    };
    keys(left, false) == keys(right, true)
}

fn new_annual_leave(week: &PayrollTimesheetWeek, hours: f64) -> PayrollTimesheetAnnualLeave {
    PayrollTimesheetAnnualLeave {
        id: 0,
        payroll_timesheet_id: week.payroll_timesheet_id,
        week_number: week.week_number,
        leave_date: String::new(),
        hours,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

fn edit_annual_leave(
    ui: &mut egui::Ui,
    editor_texts: &mut HashMap<NumericEditorKey, String>,
    week: &mut PayrollTimesheetWeek,
    rows: &mut Vec<PayrollTimesheetAnnualLeave>,
    baseline: Option<&PreparationBaseline>,
) {
    let has_rows = rows.iter().any(|row| row.week_number == week.week_number);
    let legacy = baseline.is_some_and(|baseline| {
        baseline
            .weeks
            .iter()
            .any(|old| old.week_number == week.week_number && old.annual_leave_hours > 0.0)
            && !baseline
                .annual_leave
                .iter()
                .any(|row| row.week_number == week.week_number)
    });
    if !has_rows {
        let response = edit_preparation_number(
            ui,
            editor_texts,
            NumericEditorKey::AnnualLeave(week.id),
            &mut week.annual_leave_hours,
        );
        if legacy {
            ui.add(egui::Label::new("Legacy undated leave").wrap_mode(egui::TextWrapMode::Extend));
        } else if week.annual_leave_hours != 0.0 && !response.has_focus() {
            // Let the user finish typing decimals before replacing the editor.
            rows.push(new_annual_leave(week, week.annual_leave_hours));
            editor_texts.remove(&NumericEditorKey::AnnualLeave(week.id));
        }
    }
    if rows.iter().any(|row| row.week_number == week.week_number) {
        editor_texts.remove(&NumericEditorKey::AnnualLeave(week.id));
        let mut remove = None;
        for (index, row) in rows
            .iter_mut()
            .enumerate()
            .filter(|(_, row)| row.week_number == week.week_number)
        {
            ui.push_id((week.id, index), |ui| {
                ui.horizontal(|ui| {
                    crate::date_utils::edit(
                        ui,
                        &mut row.leave_date,
                        crate::date_utils::preference(ui),
                    );
                    ui.add(egui::DragValue::new(&mut row.hours).speed(0.25));
                    if ui.button("Remove").clicked() {
                        remove = Some(index);
                    }
                });
            });
        }
        if let Some(index) = remove {
            rows.remove(index);
        }
        if ui.button("Add another date").clicked() {
            rows.push(new_annual_leave(week, 0.0));
        }
        week.annual_leave_hours = rows
            .iter()
            .filter(|row| row.week_number == week.week_number)
            .map(|row| row.hours)
            .sum();
        ui.label(format!(
            "Total: {}",
            format_decimal_hours(week.annual_leave_hours)
        ));
    }
}

fn optional_hours_equal(left: Option<f64>, right: Option<f64>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => (left - right).abs() <= f64::EPSILON,
        (None, None) => true,
        _ => false,
    }
}

fn weeks_equal(left: &[PayrollTimesheetWeek], right: &[PayrollTimesheetWeek]) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            left.id == right.id
                && left.week_number == right.week_number
                && crate::date_utils::same(&left.week_commencing, &right.week_commencing)
                && (left.worked_hours - right.worked_hours).abs() <= f64::EPSILON
                && (left.annual_leave_hours - right.annual_leave_hours).abs() <= f64::EPSILON
                && (left.sick_leave_hours - right.sick_leave_hours).abs() <= f64::EPSILON
                && (left.public_holiday_hours - right.public_holiday_hours).abs() <= f64::EPSILON
                && (left.travel_miles - right.travel_miles).abs() <= f64::EPSILON
        })
}

fn suggest_missing_public_holidays(
    record_id: i64,
    definitions: &[(i64, String)],
    holidays: &mut Vec<PayrollTimesheetPublicHoliday>,
) {
    use chrono::Datelike;

    for (week_number, label) in definitions {
        let Some(date) = parse_date(label) else { continue };
        if holidays.iter().any(|row| crate::date_utils::same(&row.holiday_date, label)) {
            continue;
        }
        holidays.push(PayrollTimesheetPublicHoliday {
            id: -i64::from(date.num_days_from_ce()),
            payroll_timesheet_id: record_id,
            week_number: *week_number,
            holiday_date: label.clone(),
            hours: 0.0,
        });
    }
    holidays.sort_by_key(|row| (row.week_number, parse_date(&row.holiday_date), row.id));
}

fn public_holidays_equal(
    left: &[PayrollTimesheetPublicHoliday],
    right: &[PayrollTimesheetPublicHoliday],
) -> bool {
    left.len() == right.len()
        && left.iter().zip(right).all(|(left, right)| {
            left.id == right.id
                && left.week_number == right.week_number
                && crate::date_utils::same(&left.holiday_date, &right.holiday_date)
                && (left.hours - right.hours).abs() <= f64::EPSILON
        })
}

fn public_holiday_sum_for_week(
    holidays: &[PayrollTimesheetPublicHoliday],
    week_number: i64,
) -> f64 {
    holidays
        .iter()
        .filter(|holiday| holiday.week_number == week_number)
        .map(|holiday| holiday.hours)
        .sum()
}

fn validate_public_holiday_values(
    weeks: &[PayrollTimesheetWeek],
    holidays: &[PayrollTimesheetPublicHoliday],
) -> Result<(), Box<dyn std::error::Error>> {
    for holiday in holidays {
        if !holiday.hours.is_finite() || holiday.hours < 0.0 {
            return Err(format!(
                "Public-holiday hours for {} must be a finite value of zero or more.",
                holiday.holiday_date
            )
            .into());
        }
        if !weeks
            .iter()
            .any(|week| week.week_number == holiday.week_number)
        {
            return Err(format!(
                "Public-holiday date {} refers to invalid payroll week {}.",
                holiday.holiday_date, holiday.week_number
            )
            .into());
        }
    }
    Ok(())
}

fn derive_public_holiday_aggregates(
    weeks: &mut [PayrollTimesheetWeek],
    holidays: &[PayrollTimesheetPublicHoliday],
) -> Result<(), Box<dyn std::error::Error>> {
    validate_public_holiday_values(weeks, holidays)?;
    for week in weeks {
        week.public_holiday_hours = public_holiday_sum_for_week(holidays, week.week_number);
    }
    Ok(())
}

fn validate_public_holiday_consistency(
    weeks: &[PayrollTimesheetWeek],
    holidays: &[PayrollTimesheetPublicHoliday],
) -> Result<(), String> {
    for week in weeks {
        let detail_total = public_holiday_sum_for_week(holidays, week.week_number);
        if (week.public_holiday_hours - detail_total).abs() > 0.000_001 {
            return Err(format!(
                "week {} stores {} aggregate hour(s), but its dated entries total {}. No values were changed.",
                week.week_number,
                format_decimal_hours(week.public_holiday_hours),
                format_decimal_hours(detail_total)
            ));
        }
    }
    Ok(())
}

fn active_panel_style(visuals: &egui::Visuals) -> PaSectionStyle {
    PaSectionStyle {
        fill: visuals
            .panel_fill
            .lerp_to_gamma(visuals.selection.bg_fill, 0.10),
        stroke: egui::Stroke::new(
            1.0_f32,
            visuals
                .panel_fill
                .lerp_to_gamma(visuals.selection.bg_fill, 0.65),
        ),
    }
}

fn active_panel_shadow(visuals: &egui::Visuals) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 2],
        blur: 4,
        spread: 0,
        color: visuals.window_shadow.color,
    }
}

fn finish_active_panel(ui: &egui::Ui, panel: Option<(egui::layers::ShapeIdx, egui::Rect)>) {
    if let Some((shape, mut rect)) = panel {
        rect.max.y = (ui.next_widget_position().y - ui.spacing().item_spacing.y).max(rect.min.y);
        let style = active_panel_style(ui.visuals());
        let corners = ui.visuals().widgets.noninteractive.corner_radius;
        ui.painter().set(
            shape,
            egui::Shape::Vec(vec![
                active_panel_shadow(ui.visuals())
                    .as_shape(rect, corners)
                    .into(),
                egui::Shape::rect_filled(rect, corners, style.fill),
                egui::Shape::rect_stroke(rect, corners, style.stroke, egui::StrokeKind::Inside),
            ]),
        );
    }
}

fn pa_section_style(
    displayed_index: usize,
    theme: ApplicationTheme,
    visuals: &egui::Visuals,
) -> PaSectionStyle {
    if displayed_index % 2 == 0 {
        return PaSectionStyle {
            fill: visuals.panel_fill,
            stroke: egui::Stroke::NONE,
        };
    }

    if theme == ApplicationTheme::AccessibleHighContrast {
        PaSectionStyle {
            fill: visuals.panel_fill,
            stroke: visuals.widgets.noninteractive.bg_stroke,
        }
    } else {
        PaSectionStyle {
            fill: visuals.faint_bg_color,
            stroke: egui::Stroke::NONE,
        }
    }
}

fn edit_number(
    ui: &mut egui::Ui,
    editor_texts: &mut HashMap<NumericEditorKey, String>,
    key: NumericEditorKey,
    value: &mut f64,
) {
    edit_preparation_number(ui, editor_texts, key, value);
}

fn edit_optional_number(
    ui: &mut egui::Ui,
    editor_texts: &mut HashMap<NumericEditorKey, String>,
    key: NumericEditorKey,
    value: &mut f64,
) {
    edit_preparation_number(ui, editor_texts, key, value);
}

fn numeric_editor_text(value: f64) -> String {
    format_decimal_hours(value)
}

fn edit_preparation_number(
    ui: &mut egui::Ui,
    editor_texts: &mut HashMap<NumericEditorKey, String>,
    key: NumericEditorKey,
    value: &mut f64,
) -> egui::Response {
    let text = editor_texts
        .entry(key)
        .or_insert_with(|| numeric_editor_text(*value));
    let response = edit_numeric_text(ui, text);

    if response.changed() {
        update_numeric_value(text, value);
    }
    if response.lost_focus() {
        commit_numeric_text(text, value);
    }
    response
}

fn update_numeric_value(text: &str, value: &mut f64) {
    if let Ok(parsed) = text.trim().parse::<f64>() {
        *value = parsed;
    }
}

fn commit_numeric_text(text: &mut String, value: &mut f64) {
    if text.trim().is_empty() {
        *value = 0.0;
    } else {
        update_numeric_value(text, value);
    }
    *text = format_decimal_hours(*value);
}

fn commit_record_numeric_editors(
    editor_texts: &mut HashMap<NumericEditorKey, String>,
    weeks: &mut [PayrollTimesheetWeek],
    holidays: &mut [PayrollTimesheetPublicHoliday],
) {
    for week in weeks {
        for (key, value) in [
            (NumericEditorKey::Worked(week.id), &mut week.worked_hours),
            (
                NumericEditorKey::AnnualLeave(week.id),
                &mut week.annual_leave_hours,
            ),
            (
                NumericEditorKey::SickLeave(week.id),
                &mut week.sick_leave_hours,
            ),
            (
                NumericEditorKey::TravelMiles(week.id),
                &mut week.travel_miles,
            ),
        ] {
            if let Some(text) = editor_texts.get_mut(&key) {
                commit_numeric_text(text, value);
            }
        }
    }

    for holiday in holidays {
        if let Some(text) = editor_texts.get_mut(&NumericEditorKey::PublicHoliday(holiday.payroll_timesheet_id, holiday.id)) {
            commit_numeric_text(text, &mut holiday.hours);
        }
    }
}

fn edit_numeric_text(ui: &mut egui::Ui, text: &mut String) -> egui::Response {
    let mut output = egui::TextEdit::singleline(text).show(ui);

    if output.response.gained_focus() {
        output
            .state
            .cursor
            .set_char_range(Some(full_text_selection(text)));
        output.state.store(ui.ctx(), output.response.id);
    }

    output.response
}

fn full_text_selection(text: &str) -> egui::text::CCursorRange {
    egui::text::CCursorRange::two(
        egui::text::CCursor::new(0),
        egui::text::CCursor::new(text.chars().count()),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::app::Application;
    use crate::config::AppConfig;
    use crate::context::AppContext;
    use crate::environment::AppEnvironment;
    use crate::private_storage::PrivateTempDir as TempDir;
    use rusqlite::{params, Connection};

    pub(crate) fn test_application() -> (TempDir, Application) {
        let directory = crate::private_storage::tempdir().unwrap();
        // macOS temporary paths may start with /var -> /private/var. Resolve
        // this newly created fixture root before constructing managed paths;
        // production validation must still reject symlink ancestors.
        let root = directory.path().canonicalize().unwrap();
        let database_path = root.join("test.sqlite");
        let connection = crate::database::open(&database_path).unwrap();
        crate::database::create_schema(&connection).unwrap();
        drop(connection);
        let application = reopen_test_application(&root);
        (directory, application)
    }

    pub(crate) fn reopen_test_application(root: &std::path::Path) -> Application {
        let root = root.canonicalize().unwrap();
        let database_path = root.join("test.sqlite");
        let open = || crate::database::open(&database_path).unwrap();
        let environment = AppEnvironment {
            data_dir: root.clone(),
            database_path: database_path.clone(),
            import_dir: root.join("import"),
            archive_dir: root.join("archive"),
            backups_dir: root.join("backups"),
            logs_dir: root.join("logs"),
            templates_dir: root.join("templates"),
            cache_dir: root.join("cache"),
        };
        Application {
            annual_leave_settings_repository:
                crate::annual_leave_settings_repository::AnnualLeaveSettingsRepository::new(
                    crate::database::open(&database_path).unwrap(),
                ),
            context: AppContext {
                environment,
                config: {
                    let mut config = AppConfig::default();
                    config.folders.pdf_output = root.join("pdfs");
                    config.folders.payslip_folder = root.join("payslips");
                    config.folders.payroll_information_folder = root.join("information");
                    config.folders.email_archive = root.join("emails");
                    config.folders.csv_import = root.join("import");
                    config
                },
                version: "test".to_string(),
            },
            repository: crate::repository::TimesheetRepository::new(open()),
            employer_repository: crate::employer_repository::EmployerRepository::new(open()),
            personal_assistant_repository:
                crate::personal_assistant_repository::PersonalAssistantRepository::new(open()),
            pay_rate_repository: crate::pay_rate_repository::PayRateRepository::new(open()),
            contracted_hours_repository:
                crate::contracted_hours_repository::ContractedHoursRepository::new(open()),
            direct_shift_repository: crate::direct_shift_repository::DirectShiftRepository::new(
                open(),
            ),
            payroll_provider_repository:
                crate::payroll_provider_repository::PayrollProviderRepository::new(open()),
            payroll_schedule_repository:
                crate::payroll_schedule_repository::PayrollScheduleRepository::new(open()),
            payroll_timesheet_repository:
                crate::payroll_timesheet_repository::PayrollTimesheetRepository::new(open()),
            payroll_worked_item_repository:
                crate::payroll_worked_item_repository::PayrollWorkedItemRepository::new(open()),
            payroll_timesheet_email_repository:
                crate::payroll_timesheet_email_repository::PayrollTimesheetEmailRepository::new(
                    open(),
                ),
        }
    }

    include!("payroll_preparation_tests.rs");
    include!("payroll_notes_return_tests.rs");
    include!("payroll_leaving_note_tests.rs");

    fn setup_connection(application: &Application) -> crate::database::DatabaseConnection {
        crate::database::open(&application.context.environment.database_path).unwrap()
    }

    pub(crate) fn save_festive_holiday(
        app: &Application,
        schedule: &PayrollSchedule,
        pa: i64,
        date: &str,
        hours: f64,
    ) {
        let mut screen = PayrollTimesheetScreen::new();
        let mut stale = PayrollTimesheetScreen::new();
        for view in [&mut screen, &mut stale] {
            view.load(app, schedule, "Synthetic payroll period").unwrap();
            assert!(!view.has_unsaved_changes());
            let index = view.weeks.iter()
                .position(|(record, _, _)| record.personal_assistant_id == pa)
                .unwrap();
            view.activate_pa(Some(pa));
            let holiday = view.public_holidays[index].iter_mut()
                .find(|row| crate::date_utils::same(&row.holiday_date, date))
                .unwrap();
            assert_eq!(holiday.hours, 0.0);
            assert!(holiday.id < 0, "legacy draft gets an unsaved holiday field");
            holiday.hours = hours;
        }
        screen.save_current(app).unwrap();
        assert!(!screen.has_unsaved_changes());
        assert!(stale.save_current(app).unwrap_err().to_string().contains("already exists"));
    }

    fn insert_schedule(
        application: &Application,
        year: &str,
        cycle: i64,
        first_week: &str,
        pay_date: &str,
    ) -> PayrollSchedule {
        let connection = setup_connection(application);
        connection
            .execute(
                "INSERT INTO payroll_schedules (
                    payroll_year, cycle_number, first_week_commencing,
                    latest_posting_date, pay_date, created_at, payslips_sent
                 ) VALUES (?1, ?2, ?3, ?3, ?4, 'created', 0)",
                params![year, cycle, first_week, pay_date],
            )
            .unwrap();
        application
            .payroll_schedule_repository
            .get_for_year_and_cycle(year, cycle)
            .unwrap()
            .unwrap()
    }

    fn insert_pa(application: &Application, id: i64, name: &str, status: Option<&str>) {
        let connection = setup_connection(application);
        connection
            .execute(
                "INSERT INTO personal_assistants (id, first_name, surname, employment_status)
                 VALUES (?1, ?2, 'Test', ?3)",
                params![id, name, status],
            )
            .unwrap();
    }

    #[test]
    fn dashboard_calendar_existing_january_draft_saves_zero_suggestions_only_on_save() {
        use crate::gui_controls::acceptance::{click, frame};
        let (_dir, app) = test_application();
        crate::public_holidays::tests::seed(&app.context.environment.cache_dir, 100);
        let schedule = insert_schedule(&app, "2026/27", 11, "28/12/2026", "22/01/2027");
        insert_pa(&app, 1, "Synthetic", Some("Active"));
        let repo = &app.payroll_timesheet_repository;
        let record = repo.insert("2026/27", 11, 1, None, "fixture").unwrap();
        let dates = ["28/12/2026", "04/01/2027", "11/01/2027", "18/01/2027"].map(str::to_owned);
        repo.create_missing_weeks(record, &dates, &[0.; 4]).unwrap();
        let existing = repo.insert_public_holiday(record, 1, "28/12/2026").unwrap();
        setup_connection(&app).execute(
            "UPDATE payroll_timesheet_public_holidays SET hours=2 WHERE id=?1", [existing],
        ).unwrap();
        setup_connection(&app).execute(
            "UPDATE payroll_timesheet_weeks SET public_holiday_hours=2 WHERE payroll_timesheet_id=?1 AND week_number=1", [record],
        ).unwrap();
        let mut screen = PayrollTimesheetScreen::new();
        let ctx = egui::Context::default();
        let label = "Save Synthetic Test";
        let (pos, dirty) = frame(&ctx, vec![], |ui| screen.show(ui, &app, &schedule, "January"), label);
        assert!(!dirty);
        assert!(!screen.has_unsaved_changes());
        let suggestion = screen.public_holidays[0].iter().find(|h| h.holiday_date=="01/01/2027").unwrap();
        assert_eq!((suggestion.week_number, suggestion.hours), (1, 0.0));
        assert!(suggestion.id < 0);
        assert_eq!(repo.get_public_holidays(record).unwrap().len(), 1);
        click(&ctx, pos, |ui| screen.show(ui, &app, &schedule, "January"), label);
        for _ in 0..2 {
            let holidays = repo.get_public_holidays(record).unwrap();
            assert_eq!(holidays.len(), 2);
            assert!(holidays.iter().any(|h| h.id==existing && h.hours==2.0));
            assert!(holidays.iter().any(|h| h.id>0 && h.holiday_date=="01/01/2027" && h.hours==0.0));
            assert_eq!(repo.get_weeks(record).unwrap()[0].public_holiday_hours, 2.0);
            assert!(!screen.has_unsaved_changes());
            screen.load(&app, &schedule, "January").unwrap();
        }
    }

    #[test]
    fn regional_holiday_existing_draft_preserves_dates_hours_and_manual_adjustments() {
        let (_dir, mut app, schedule, mut screen) = load_active_record();
        setup_connection(&app).execute("INSERT INTO personal_assistant_pay_rates(personal_assistant_id,effective_date,base_hourly_rate,employer_top_up_rate,created_at) VALUES (1,'01/01/2026',12,0,'synthetic')", []).unwrap();
        screen.public_holidays[0][0].hours = 7.0;
        screen.weeks[0].1[0].worked_hours = 3.0;
        screen.save_current(&app).unwrap();
        let record = screen.records[0].id;
        let holidays = app
            .payroll_timesheet_repository
            .get_public_holidays(record)
            .unwrap();
        let adjustments = app
            .payroll_worked_item_repository
            .get_manual_adjustments(record)
            .unwrap();
        app.context.config.payroll.public_holiday_region =
            crate::public_holidays::PublicHolidayRegion::Scotland;
        crate::public_holidays::tests::seed(&app.context.environment.cache_dir, 100);
        screen.load(&app, &schedule, "test").unwrap();
        assert!(public_holidays_equal(&holidays, &screen.public_holidays[0]));
        assert_eq!(
            app.payroll_worked_item_repository
                .get_manual_adjustments(record)
                .unwrap(),
            adjustments
        );
        assert!(!crate::public_holidays::comparison(
            screen.holiday_binding.as_ref().unwrap(),
            &holidays
        )
        .is_empty());
    }

    #[test]
    fn regional_holiday_stale_preparation_cannot_save_after_region_change() {
        let (_dir, mut app, _schedule, mut screen) = load_active_record();
        let before = crate::database_recovery::fingerprint(&setup_connection(&app)).unwrap();
        screen.public_holidays[0][0].hours = 7.0;
        app.context.config.payroll.public_holiday_region =
            crate::public_holidays::PublicHolidayRegion::NorthernIreland;
        assert!(screen.save_current(&app).is_err());
        assert_eq!(
            crate::database_recovery::fingerprint(&setup_connection(&app)).unwrap(),
            before
        );
    }

    #[test]
    fn regional_holiday_new_preparation_uses_selected_region_without_worked_subtraction() {
        let (_dir, mut app) = test_application();
        app.context.config.payroll.public_holiday_region =
            crate::public_holidays::PublicHolidayRegion::Scotland;
        crate::public_holidays::tests::seed(&app.context.environment.cache_dir, 100);
        let schedule = insert_schedule(&app, "2026/27", 1, "01/08/2026", "28/08/2026");
        insert_pa(&app, 1, "Synthetic", Some("Active"));
        let mut screen = PayrollTimesheetScreen::new();
        screen.load(&app, &schedule, "test").unwrap();
        assert_eq!(screen.public_holidays[0].len(), 1);
        assert_eq!(screen.public_holidays[0][0].holiday_date, "03/08/2026");
        assert_eq!(screen.public_holidays[0][0].hours, 0.0);
        assert!(screen.weeks[0]
            .1
            .iter()
            .all(|week| week.worked_hours == 0.0));
    }

    #[test]
    fn preparation_and_returned_hours_save_colour_lifecycles() {
        use crate::gui_controls::acceptance::{frame,click};
        let (_dir,app,schedule,mut screen)=load_active_record();let ctx=egui::Context::default();
        let label=format!("Save {}",screen.weeks[0].2);
        assert!(!frame(&ctx,vec![],|ui|screen.show(ui,&app,&schedule,"Synthetic period"),&label).1);
        screen.weeks[0].0.payroll_department_notes="Synthetic note".into();
        let(pos,blue)=frame(&ctx,vec![],|ui|screen.show(ui,&app,&schedule,"Synthetic period"),&label);assert!(blue);
        click(&ctx,pos,|ui|screen.show(ui,&app,&schedule,"Synthetic period"),&label);
        assert!(!frame(&ctx,vec![],|ui|screen.show(ui,&app,&schedule,"Synthetic period"),&label).1);
        let id=screen.weeks[0].0.id;
        assert!(!frame(&ctx,vec![],|ui|screen.show_returned_information(ui,&app,0),"Save returned hours").1);
        screen.returned_hours_text.insert(id,"2.5".into());
        let(pos,blue)=frame(&ctx,vec![],|ui|screen.show_returned_information(ui,&app,0),"Save returned hours");assert!(blue);
        click(&ctx,pos,|ui|screen.show_returned_information(ui,&app,0),"Save returned hours");
        assert!(!frame(&ctx,vec![],|ui|screen.show_returned_information(ui,&app,0),"Save returned hours").1);
    }

    fn load_active_record() -> (
        TempDir,
        Application,
        PayrollSchedule,
        PayrollTimesheetScreen,
    ) {
        let (directory, application) = test_application();
        let schedule = insert_schedule(&application, "2026/27", 6, "10/08/2026", "04/09/2026");
        insert_pa(&application, 1, "Active", Some("Active"));
        let mut screen = PayrollTimesheetScreen::new();
        screen
            .load(
                &application,
                &schedule,
                "2026/27 · Week 22 · 10/08/2026 to 06/09/2026 · Pay 04/09/2026",
            )
            .unwrap();
        (directory, application, schedule, screen)
    }

    #[test]
    fn mileage_save_reload_edit_clear_preserves_other_preparation_drafts() {
        let (_dir, app, schedule, mut screen) = load_active_record();
        let record = screen.weeks[0].0.clone();
        let week = screen.weeks[0].1[0].clone();
        let db = setup_connection(&app);
        db.execute(
            "UPDATE personal_assistants SET mileage_enabled=1 WHERE id=?1",
            [record.personal_assistant_id],
        )
        .unwrap();
        screen.mileage_editor = Some(mileage_editor::MileageEditor::new(
            record.id,
            week.id,
            "PA",
            &week.week_commencing,
            week.travel_miles,
        ));
        screen.weeks[0].1[0].worked_hours = 99.0;
        create_candidate(&app, &screen);
        screen.save_mileage(&app, 12.5).unwrap();
        assert_eq!(screen.weeks[0].1[0].worked_hours, 99.0);
        assert!(screen.has_unsaved_changes());
        assert!(app
            .payroll_worked_item_repository
            .snapshot_metadata(record.id)
            .unwrap()
            .is_none());
        let reopened = crate::payroll_timesheet_repository::PayrollTimesheetRepository::new(
            setup_connection(&app),
        );
        let stored = reopened.get_weeks(record.id).unwrap();
        assert_eq!(stored[0].travel_miles, 12.5);
        assert_eq!(stored[0].worked_hours, week.worked_hours);
        let mut loaded = PayrollTimesheetScreen::new();
        loaded.load(&app, &schedule, "test").unwrap();
        assert_eq!(loaded.weeks[0].1[0].travel_miles, 12.5);
        screen.save_mileage(&app, 8.25).unwrap();
        assert_eq!(reopened.get_weeks(record.id).unwrap()[0].travel_miles, 8.25);
        screen.save_mileage(&app, 0.0).unwrap();
        assert_eq!(reopened.get_weeks(record.id).unwrap()[0].travel_miles, 0.0);
    }

    #[test]
    fn sickness_save_refreshes_parent_candidate_indicators_without_reloading_drafts() {
        let (_dir, app, _schedule, mut screen) = load_active_record();
        let record = screen.weeks[0].0.clone();
        let db = setup_connection(&app);
        db.execute("INSERT INTO payroll_timesheet_snapshot_states(payroll_timesheet_id,state,pdf_path,pdf_sha256,generated_at) VALUES(?1,'candidate','isolated.pdf','digest','original')",[record.id]).unwrap();
        screen.refresh_candidate_indicators(&app).unwrap();
        assert_eq!(
            screen.snapshot_states.get(&record.id),
            Some(&SnapshotState::Candidate)
        );
        screen.weeks[0].1[0].annual_leave_hours = 3.25;
        let p = crate::sickness_period_repository::SicknessPeriod {
            id: 0,
            personal_assistant_id: record.personal_assistant_id,
            start_date: crate::date_utils::iso(
                crate::date_utils::parse_legacy(&screen.weeks[0].1[0].week_commencing).unwrap(),
            ),
            end_date: crate::date_utils::iso(
                crate::date_utils::parse_legacy(&screen.weeks[0].1[0].week_commencing).unwrap(),
            ),
        };
        let plan = crate::sickness_service::review(&db, record.id, None, Some(&p)).unwrap();
        crate::sickness_service::mutate(
            &db,
            record.id,
            None,
            Some(&p),
            crate::sickness_service::Scope::Editable,
            "Sickness dates saved",
            &plan.signature,
        )
        .unwrap();
        screen.refresh_candidate_indicators(&app).unwrap();
        assert!(!screen.snapshot_states.contains_key(&record.id));
        assert_eq!(screen.weeks[0].1[0].annual_leave_hours, 3.25);
        db.execute("INSERT INTO payroll_timesheet_email_status(personal_assistant_id,payroll_year,cycle_number,email_type,sent_at) VALUES(?1,?2,?3,'payslip','settled')",params![record.personal_assistant_id,record.payroll_year,record.cycle_number]).unwrap();
        screen.refresh_candidate_indicators(&app).unwrap();
        assert_eq!(
            screen.snapshot_states.get(&record.id),
            Some(&SnapshotState::Submitted)
        );
    }

    #[test]
    fn mileage_disabled_invalid_and_protected_saves_are_rejected() {
        let (_dir, app, _, screen) = load_active_record();
        let record = &screen.weeks[0].0;
        let week = &screen.weeks[0].1[0];
        let repo = &app.payroll_timesheet_repository;
        assert!(repo.save_week_mileage(record.id, week.id, 5.0).is_err());
        let db = setup_connection(&app);
        db.execute(
            "UPDATE personal_assistants SET mileage_enabled=1 WHERE id=?1",
            [record.personal_assistant_id],
        )
        .unwrap();
        for value in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(repo.save_week_mileage(record.id, week.id, value).is_err());
        }
        assert!(repo.save_week_mileage(record.id, -1, 5.0).is_err());
        repo.save_week_mileage(record.id, week.id, 5.0).unwrap();
        for status in ["sent", "indeterminate:delivery"] {
            db.execute("INSERT OR REPLACE INTO payroll_timesheet_email_status (personal_assistant_id, payroll_year, cycle_number, email_type, sent_at) VALUES (?1, ?2, ?3, 'timesheet', ?4)", params![record.personal_assistant_id, record.payroll_year, record.cycle_number, status]).unwrap();
            assert!(repo.save_week_mileage(record.id, week.id, 6.0).is_err());
            assert!(repo.save_week_mileage(record.id, week.id, 0.0).is_err());
        }
        assert_eq!(repo.get_weeks(record.id).unwrap()[0].travel_miles, 5.0);
    }

    fn create_candidate(application: &Application, screen: &PayrollTimesheetScreen) {
        let record = &screen.weeks[0].0;
        let weeks = &screen.weeks[0].1;
        let week_ids = [weeks[0].id, weeks[1].id, weeks[2].id, weeks[3].id];
        application
            .payroll_worked_item_repository
            .replace_candidate(
                record.id,
                &[],
                "/tmp/stale-candidate.pdf",
                "digest",
                "generated",
                0,
                &week_ids,
                &[0, 0, 0, 0],
            )
            .unwrap();
    }

    fn save_current_row(
        application: &Application,
        schedule: &PayrollSchedule,
        screen: &PayrollTimesheetScreen,
    ) -> Result<SaveResult, Box<dyn std::error::Error>> {
        let (record, weeks, _) = &screen.weeks[0];
        save_preparation_record(
            application,
            screen.bound_period.as_ref(),
            schedule,
            record,
            weeks,
            &screen.public_holidays[0],
            screen
                .annual_leave
                .get(&record.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]),
            &screen.worked_hours_baselines,
            screen.preparation_baselines.get(&record.id),
            None,
        )
    }

    fn set_dated_leave(
        screen: &mut PayrollTimesheetScreen,
        week_index: usize,
        offset: i64,
        hours: f64,
    ) {
        let week = &screen.weeks[0].1[week_index];
        let mut row = new_annual_leave(week, hours);
        row.leave_date = format_date(
            parse_date(&week.week_commencing).unwrap() + chrono::Duration::days(offset),
        );
        screen
            .annual_leave
            .entry(week.payroll_timesheet_id)
            .or_default()
            .push(row);
    }

    #[test]
    fn out_of_week_error_identifies_entered_date_and_week() {
        let (_directory, _application, _schedule, screen) = load_active_record();
        let mut weeks = screen.weeks[0].1.clone();
        weeks[0].week_commencing = "14/09/2026".into();
        let mut row = new_annual_leave(&weeks[0], 2.0);
        row.leave_date = "22/09/2026".into();
        let error = derive_annual_leave(weeks[0].payroll_timesheet_id, &mut weeks, &[row], &[])
            .unwrap_err();
        assert_eq!(
            preparation_save_error(&error),
            "Save failed: Annual-leave date 22/09/2026 is outside the week commencing 14/09/2026."
        );
    }

    #[test]
    fn flexible_leave_dates_normalise_for_storage_and_successful_save_display() {
        use crate::payroll_timesheet_repository::parse_leave_date;
        for input in [
            "18/9/26",
            "18/09/2026",
            "18-9-26",
            "18-09-2026",
            "2026-09-18",
        ] {
            assert_eq!(
                parse_leave_date(input)
                    .unwrap()
                    .format("%d/%m/%Y")
                    .to_string(),
                "18/09/2026"
            );
        }
        let (_directory, application, schedule, mut screen) = load_active_record();
        let id = screen.weeks[0].0.id;
        set_dated_leave(&mut screen, 0, 0, 2.0);
        let expected = screen.annual_leave[&id][0].leave_date.clone();
        screen.annual_leave.get_mut(&id).unwrap()[0].leave_date = parse_leave_date(&expected)
            .unwrap()
            .format("%-d/%-m/%Y")
            .to_string();
        let result = save_current_row(&application, &schedule, &screen).unwrap();
        assert_eq!(result.normalised_annual_leave[0].leave_date, expected);
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_annual_leave(id)
                .unwrap()[0]
                .leave_date,
            expected
        );
        screen.reload();
        screen.load(&application, &schedule, "period").unwrap();
        screen.annual_leave.get_mut(&id).unwrap()[0].leave_date = parse_leave_date(&expected)
            .unwrap()
            .format("%-d/%-m/%Y")
            .to_string();
        let result = save_current_row(&application, &schedule, &screen).unwrap();
        assert!(!result.changed);
        assert_eq!(result.normalised_annual_leave[0].leave_date, expected);
    }

    #[test]
    fn new_dated_detail_carries_hours_but_never_invents_a_date() {
        let (_directory, _application, _schedule, screen) = load_active_record();
        let week = &screen.weeks[0].1[0];
        let row = new_annual_leave(week, 7.25);
        assert_eq!(row.hours, 7.25);
        assert_eq!(row.payroll_timesheet_id, week.payroll_timesheet_id);
        assert_eq!(row.week_number, week.week_number);
        assert!(row.leave_date.is_empty());
    }

    #[test]
    fn dated_leave_sums_loads_in_order_and_last_removal_returns_zero() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        let id = screen.weeks[0].0.id;
        set_dated_leave(&mut screen, 0, 5, 2.5);
        screen.weeks[0].1[0].annual_leave_hours = 999.0; // Dated rows override a conflicting total.
        let result = save_current_row(&application, &schedule, &screen).unwrap();
        assert_eq!(result.annual_leave_totals[0], 2.5);
        set_dated_leave(&mut screen, 1, 0, 1.0);
        set_dated_leave(&mut screen, 0, 1, 3.0);
        save_current_row(&application, &schedule, &screen).unwrap();
        let rows = application
            .payroll_timesheet_repository
            .get_annual_leave(id)
            .unwrap();
        assert_eq!(
            rows.iter().map(|row| row.week_number).collect::<Vec<_>>(),
            vec![1, 1, 2]
        );
        assert!(parse_date(&rows[0].leave_date) < parse_date(&rows[1].leave_date));
        assert!(!rows[0].created_at.is_empty());
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(id)
                .unwrap()[0]
                .annual_leave_hours,
            5.5
        );
        screen.reload();
        screen.load(&application, &schedule, "period").unwrap();
        assert!(
            !save_current_row(&application, &schedule, &screen)
                .unwrap()
                .changed
        );
        screen
            .annual_leave
            .get_mut(&id)
            .unwrap()
            .retain(|row| row.week_number != 1);
        assert!(
            save_current_row(&application, &schedule, &screen)
                .unwrap()
                .changed
        );
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(id)
                .unwrap()[0]
                .annual_leave_hours,
            0.0
        );
    }

    #[test]
    fn dated_leave_validation_rejects_bad_dates_hours_ownership_and_duplicates() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        let id = screen.weeks[0].0.id;
        for offset in [-1, 7] {
            set_dated_leave(&mut screen, 0, offset, 1.0);
            assert!(save_current_row(&application, &schedule, &screen).is_err());
            screen.annual_leave.get_mut(&id).unwrap().clear();
        }
        for hours in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            set_dated_leave(&mut screen, 0, 0, hours);
            assert!(save_current_row(&application, &schedule, &screen).is_err());
            screen.annual_leave.get_mut(&id).unwrap().clear();
        }
        set_dated_leave(&mut screen, 0, 0, 1.0);
        let valid = screen.annual_leave[&id][0].clone();
        for bad_date in ["", "31/02/2026", "not a date"] {
            screen.annual_leave.get_mut(&id).unwrap()[0].leave_date = bad_date.into();
            assert!(save_current_row(&application, &schedule, &screen).is_err());
        }
        screen.annual_leave.insert(id, vec![valid.clone()]);
        screen.annual_leave.get_mut(&id).unwrap()[0].payroll_timesheet_id = -1;
        assert!(save_current_row(&application, &schedule, &screen).is_err());
        screen.annual_leave.insert(id, vec![valid.clone()]);
        screen.annual_leave.get_mut(&id).unwrap()[0].week_number = 5;
        assert!(save_current_row(&application, &schedule, &screen).is_err());
        let mut duplicate = valid.clone();
        duplicate.leave_date = parse_date(&valid.leave_date)
            .unwrap()
            .format("%Y-%m-%d")
            .to_string();
        screen.annual_leave.insert(id, vec![valid, duplicate]);
        assert!(save_current_row(&application, &schedule, &screen).is_err());
        assert!(application
            .payroll_timesheet_repository
            .get_annual_leave(id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn legacy_undated_leave_survives_load_and_unrelated_save() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        let id = screen.weeks[0].0.id;
        setup_connection(&application).execute("UPDATE payroll_timesheet_weeks SET annual_leave_hours = 7.25 WHERE payroll_timesheet_id = ?1 AND week_number = 1", [id]).unwrap();
        screen.reload();
        screen.load(&application, &schedule, "period").unwrap();
        assert!(
            !save_current_row(&application, &schedule, &screen)
                .unwrap()
                .changed
        );
        screen.weeks[0].1[0].worked_hours = 1.0;
        save_current_row(&application, &schedule, &screen).unwrap();
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(id)
                .unwrap()[0]
                .annual_leave_hours,
            7.25
        );
        assert!(application
            .payroll_timesheet_repository
            .get_annual_leave(id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn dated_date_only_change_invalidates_candidate_and_protected_states_refuse_saves() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        let id = screen.weeks[0].0.id;
        set_dated_leave(&mut screen, 0, 0, 2.0);
        save_current_row(&application, &schedule, &screen).unwrap();
        screen.reload();
        screen.load(&application, &schedule, "period").unwrap();
        create_candidate(&application, &screen);
        let new_date = format_date(
            parse_date(&screen.weeks[0].1[0].week_commencing).unwrap() + chrono::Duration::days(1),
        );
        screen.annual_leave.get_mut(&id).unwrap()[0].leave_date = new_date;
        let result = save_current_row(&application, &schedule, &screen).unwrap();
        assert!(result.changed && result.candidate_invalidated);
        create_candidate(&application, &screen);
        for state in ["indeterminate"] {
            setup_connection(&application).execute("UPDATE payroll_timesheet_snapshot_states SET state = ?1 WHERE payroll_timesheet_id = ?2", rusqlite::params![state, id]).unwrap();
            screen.annual_leave.get_mut(&id).unwrap()[0].hours = 9.0;
            assert!(save_current_row(&application, &schedule, &screen).is_err());
            let adjustments = screen.weeks[0]
                .1
                .iter()
                .map(|week| ManualHoursAdjustment {
                    week_number: week.week_number,
                    adjustment_minutes: 0,
                    reason: None,
                })
                .collect::<Vec<_>>();
            assert!(application
                .payroll_timesheet_repository
                .save_preparation_atomically(
                    &screen.weeks[0].0,
                    &screen.weeks[0].1,
                    &screen.public_holidays[0],
                    &screen.annual_leave[&id],
                    &adjustments,
                    "now"
                )
                .is_err());
            assert_eq!(
                application
                    .payroll_timesheet_repository
                    .get_annual_leave(id)
                    .unwrap()[0]
                    .hours,
                2.0
            );
        }
    }

    #[test]
    fn failed_dated_leave_write_rolls_back_weekly_fields_adjustments_and_candidate() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        let id = screen.weeks[0].0.id;
        create_candidate(&application, &screen);
        setup_connection(&application)
            .execute_batch(
                "CREATE TRIGGER refuse_annual_leave BEFORE INSERT ON payroll_timesheet_annual_leave
             BEGIN SELECT RAISE(ABORT, 'dated leave failed'); END;",
            )
            .unwrap();
        set_dated_leave(&mut screen, 0, 0, 2.0);
        screen.weeks[0].1[0].worked_hours = 1.0;
        assert!(save_current_row(&application, &schedule, &screen).is_err());
        let week = &application
            .payroll_timesheet_repository
            .get_weeks(id)
            .unwrap()[0];
        assert_eq!(week.worked_hours, 0.0);
        assert_eq!(week.annual_leave_hours, 0.0);
        assert!(application
            .payroll_timesheet_repository
            .get_annual_leave(id)
            .unwrap()
            .is_empty());
        assert!(application
            .payroll_worked_item_repository
            .get_manual_adjustments(id)
            .unwrap()
            .is_empty());
        assert_eq!(
            application
                .payroll_worked_item_repository
                .snapshot_metadata(id)
                .unwrap()
                .unwrap()
                .state,
            SnapshotState::Candidate
        );
    }

    #[test]
    fn supplied_historical_current_and_future_schedules_are_bound_exactly() {
        let (_directory, application) = test_application();
        insert_pa(&application, 1, "Active", Some("Active"));
        let schedules = [
            insert_schedule(&application, "2025/26", 1, "24/03/2025", "18/04/2025"),
            insert_schedule(&application, "2026/27", 6, "10/08/2026", "04/09/2026"),
            insert_schedule(&application, "2027/28", 1, "22/03/2027", "16/04/2027"),
        ];

        for schedule in schedules {
            let mut screen = PayrollTimesheetScreen::new();
            screen
                .load(&application, &schedule, "Week-labelled period")
                .unwrap();
            assert_eq!(
                screen.bound_period,
                Some(BoundPayrollPeriod::from(&schedule))
            );
            assert_eq!(
                screen.schedule.as_ref().unwrap().payroll_year,
                schedule.payroll_year
            );
        }
    }

    #[test]
    fn operational_period_change_requires_discard_before_clearing_draft_text() {
        let (_directory, application) = test_application();
        insert_pa(&application, 1, "Active", Some("Active"));
        let first = insert_schedule(&application, "2026/27", 6, "10/08/2026", "04/09/2026");
        let second = insert_schedule(&application, "2026/27", 7, "07/09/2026", "02/10/2026");
        let mut screen = PayrollTimesheetScreen::new();
        screen.load(&application, &first, "first period").unwrap();
        screen.loaded = true;
        screen.numeric_editor_texts.insert(
            NumericEditorKey::Worked(screen.weeks[0].1[0].id),
            "stale edit".to_string(),
        );

        assert!(screen.rebind_if_operational_period_changed(&second));
        assert!(screen.loaded);
        assert!(screen.has_unsaved_changes());
        assert_eq!(screen.bound_period, Some(BoundPayrollPeriod::from(&first)));
        assert!(screen
            .resolve_unsaved(&application, UnsavedChoice::Discard)
            .unwrap());
        assert!(screen.rebind_if_operational_period_changed(&second));
        assert!(!screen.loaded);
        assert!(screen.bound_period.is_none());
        assert!(screen.weeks.is_empty());
        assert!(screen.numeric_editor_texts.is_empty());

        screen.load(&application, &second, "second period").unwrap();
        assert_eq!(screen.bound_period, Some(BoundPayrollPeriod::from(&second)));
        assert_eq!(screen.period_label, "second period");
    }

    #[test]
    fn unchanged_operational_period_preserves_preparation_state() {
        let (_directory, _application, schedule, mut screen) = load_active_record();
        let record_id = screen.weeks[0].0.id;

        assert!(!screen.rebind_if_operational_period_changed(&schedule));
        assert_eq!(screen.weeks[0].0.id, record_id);
        assert_eq!(
            screen.bound_period,
            Some(BoundPayrollPeriod::from(&schedule))
        );
    }

    #[test]
    fn pa_section_alternation_is_deterministic_by_display_order_for_every_theme() {
        let visuals = egui::Visuals::dark();
        let themes = [
            ApplicationTheme::System,
            ApplicationTheme::Light,
            ApplicationTheme::SoftLight,
            ApplicationTheme::Dark,
            ApplicationTheme::SoftDark,
            ApplicationTheme::Blue,
            ApplicationTheme::AccessibleHighContrast,
        ];

        for theme in themes {
            let first = pa_section_style(0, theme, &visuals);
            let second = pa_section_style(1, theme, &visuals);
            let third = pa_section_style(2, theme, &visuals);

            assert_eq!(first, third);
            if theme == ApplicationTheme::AccessibleHighContrast {
                assert_eq!(second.fill, visuals.panel_fill);
                assert_ne!(second.stroke, egui::Stroke::NONE);
            } else {
                assert_eq!(second.fill, visuals.faint_bg_color);
                assert_ne!(first.fill, second.fill);
            }
        }
    }

    #[test]
    fn visible_period_label_uses_week_wording_without_internal_cycle() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        let label = "2026/27 · Week 22 · 10/08/2026 to 06/09/2026 · Pay 04/09/2026";
        screen.reload();
        screen.load(&application, &schedule, label).unwrap();
        assert_eq!(screen.period_label, label);
        assert!(!screen.period_label.contains("Cycle"));
        assert!(!screen.period_label.contains("C6"));
    }

    #[test]
    fn preparation_respects_dates_but_keeps_existing_leaver_record() {
        let (_directory, application) = test_application();
        let schedule = insert_schedule(&application, "2026/27", 6, "10/08/2026", "04/09/2026");
        for id in 1..=4 {
            insert_pa(&application, id, &format!("PA{id}"), Some("Active"));
        }
        let connection = setup_connection(&application);
        connection
            .execute_batch(
                "UPDATE personal_assistants SET leaving_date='09/08/2026' WHERE id IN (1,2);
            UPDATE personal_assistants SET leaving_date='10/08/2026' WHERE id=3;
            UPDATE personal_assistants SET start_date='07/09/2026' WHERE id=4;",
            )
            .unwrap();
        // Seed retained historical evidence, bypassing normal creation deliberately.
        setup_connection(&application).execute(
            "INSERT INTO payroll_timesheets (personal_assistant_id, payroll_year, cycle_number, created_at, updated_at)
             VALUES (2, '2026/27', 6, 'created', 'created')", [],
        ).unwrap();
        let mut screen = PayrollTimesheetScreen::new();
        screen.historical_preparations = true;
        screen.load(&application, &schedule, "period").unwrap();
        let ids = screen
            .weeks
            .iter()
            .map(|(record, _, _)| record.personal_assistant_id)
            .collect::<Vec<_>>();
        assert!(!ids.contains(&1));
        assert!(ids.contains(&2));
        assert!(ids.contains(&3));
        assert!(!ids.contains(&4));
        assert_eq!(
            application.personal_assistant_repository.get_all().unwrap()[0]
                .employment_status
                .as_deref(),
            Some("Active")
        );
    }

    #[test]
    fn pa_union_includes_overlap_and_stored_records_but_not_unemployed_leavers() {
        let (_directory, application) = test_application();
        let schedule = insert_schedule(&application, "2026/27", 6, "10/08/2026", "04/09/2026");
        insert_pa(&application, 1, "Active", Some("Active"));
        insert_pa(&application, 2, "Historical", Some("Inactive"));
        insert_pa(&application, 3, "Excluded", Some("Inactive"));
        insert_pa(&application, 4, "LegacyActive", None);
        setup_connection(&application)
            .execute(
                "UPDATE personal_assistants SET leaving_date='09/08/2026' WHERE id IN (2,3)",
                [],
            )
            .unwrap();
        // Seed retained historical evidence, bypassing normal creation deliberately.
        setup_connection(&application).execute(
            "INSERT INTO payroll_timesheets (personal_assistant_id, payroll_year, cycle_number, created_at, updated_at)
             VALUES (2, '2026/27', 6, 'created', 'created')", [],
        ).unwrap();
        let mut screen = PayrollTimesheetScreen::new();
        screen.historical_preparations = true;
        screen.load(&application, &schedule, "period").unwrap();
        let names = screen
            .weeks
            .iter()
            .map(|(_, _, name)| name.as_str())
            .collect::<Vec<_>>();
        assert!(names.contains(&"Active Test"));
        assert!(names.contains(&"Historical Test"));
        assert!(names.contains(&"LegacyActive Test"));
        assert!(!names.contains(&"Excluded Test"));
    }

    fn assert_protected_load_is_read_only(state: SnapshotState) {
        let (_directory, application, schedule, screen) = load_active_record();
        create_candidate(&application, &screen);
        let record_id = screen.weeks[0].0.id;
        let connection = setup_connection(&application);
        connection
            .execute(
                "UPDATE payroll_timesheet_snapshot_states SET state = ?1 WHERE payroll_timesheet_id = ?2",
                params![match state { SnapshotState::Submitted => "submitted", SnapshotState::Indeterminate => "indeterminate", SnapshotState::Candidate => "candidate" }, record_id],
            )
            .unwrap();
        let before_record = application
            .payroll_timesheet_repository
            .get_for_cycle_and_pa("2026/27", 6, 1)
            .unwrap()
            .unwrap();
        let before_weeks = application
            .payroll_timesheet_repository
            .get_weeks(record_id)
            .unwrap();
        let before_holidays = application
            .payroll_timesheet_repository
            .get_public_holidays(record_id)
            .unwrap();

        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();

        let after_record = application
            .payroll_timesheet_repository
            .get_for_cycle_and_pa("2026/27", 6, 1)
            .unwrap()
            .unwrap();
        let after_weeks = application
            .payroll_timesheet_repository
            .get_weeks(record_id)
            .unwrap();
        let after_holidays = application
            .payroll_timesheet_repository
            .get_public_holidays(record_id)
            .unwrap();
        assert_eq!(before_record.updated_at, after_record.updated_at);
        assert!(weeks_equal(&before_weeks, &after_weeks));
        assert!(public_holidays_equal(&before_holidays, &after_holidays));
        assert_eq!(reloaded.snapshot_states.get(&record_id), Some(&state));
        assert!(save_current_row(&application, &schedule, &reloaded).is_err());
    }

    #[test]
    fn feature2_submitted_edit_save_resets_blue_and_preserves_submission() {
        use crate::gui_controls::acceptance::{frame,click};
        let (_dir,app,schedule,screen)=load_active_record();create_candidate(&app,&screen);
        let record=screen.weeks[0].0.id;
        setup_connection(&app).execute("UPDATE payroll_timesheet_snapshot_states SET state='submitted' WHERE payroll_timesheet_id=?1",[record]).unwrap();
        let mut screen=PayrollTimesheetScreen::new();screen.load(&app,&schedule,"period").unwrap();screen.loaded=true;
        let ctx=egui::Context::default();let label=format!("Save {}",screen.weeks[0].2);
        assert!(!frame(&ctx,vec![],|ui|screen.show(ui,&app,&schedule,"period"),&label).1);
        screen.weeks[0].1[0].worked_hours=3.;
        screen.numeric_editor_texts.insert(NumericEditorKey::Worked(screen.weeks[0].1[0].id),"3".into());
        let (pos,blue)=frame(&ctx,vec![],|ui|screen.show(ui,&app,&schedule,"period"),&label);assert!(blue);
        click(&ctx,pos,|ui|screen.show(ui,&app,&schedule,"period"),&label);
        assert!(!frame(&ctx,vec![],|ui|screen.show(ui,&app,&schedule,"period"),&label).1);
        assert!(screen.status_message.contains("saved"),"{}",screen.status_message);
        assert_eq!(app.payroll_timesheet_repository.get_weeks(record).unwrap()[0].worked_hours,3.);
        assert_eq!(setup_connection(&app).query_row("SELECT COUNT(*) FROM payroll_submissions WHERE payroll_timesheet_id=?1",[record],|r|r.get::<_,i64>(0)).unwrap(),1);
        let mut reopened=PayrollTimesheetScreen::new();reopened.load(&app,&schedule,"period").unwrap();assert_eq!(reopened.weeks[0].1[0].worked_hours,3.);
    }

    #[test]
    fn indeterminate_load_is_non_mutating_and_save_is_refused() {
        assert_protected_load_is_read_only(SnapshotState::Indeterminate);
    }

    #[test]
    fn unchanged_candidate_survives_opening_and_remains_editable() {
        let (_directory, application, schedule, screen) = load_active_record();
        create_candidate(&application, &screen);
        let record_id = screen.weeks[0].0.id;
        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();
        assert_eq!(
            application
                .payroll_worked_item_repository
                .snapshot_metadata(record_id)
                .unwrap()
                .unwrap()
                .state,
            SnapshotState::Candidate
        );
        assert_eq!(
            reloaded.snapshot_states.get(&record_id),
            Some(&SnapshotState::Candidate)
        );
        assert!(
            !save_current_row(&application, &schedule, &reloaded)
                .unwrap()
                .changed
        );
    }

    #[test]
    fn unsent_record_remains_editable() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        screen.weeks[0].1[0].annual_leave_hours = 2.0;
        assert!(
            save_current_row(&application, &schedule, &screen)
                .unwrap()
                .changed
        );
    }

    #[test]
    fn materially_changed_reconciliation_invalidates_candidate_before_persistence() {
        let (_directory, application, schedule, screen) = load_active_record();
        create_candidate(&application, &screen);
        let record_id = screen.weeks[0].0.id;
        let connection = setup_connection(&application);
        connection.execute(
            "INSERT INTO personal_assistant_pay_rates (personal_assistant_id, effective_date, base_hourly_rate, employer_top_up_rate, created_at) VALUES (1, '01/01/2026', 12, 0, 'created')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO timesheets (pa_name, personal_assistant_id, start_time, end_time, break_minutes, worked_minutes, hourly_rate, amount, notes) VALUES ('Active Test', 1, '10/08/2026', '10/08/2026', 0, 60, 0, 0, NULL)",
            [],
        ).unwrap();

        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();
        assert!(application
            .payroll_worked_item_repository
            .snapshot_metadata(record_id)
            .unwrap()
            .is_none());
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(record_id)
                .unwrap()[0]
                .worked_hours,
            1.0
        );
    }

    #[test]
    fn failed_candidate_invalidation_prevents_load_and_save_mutations() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        create_candidate(&application, &screen);
        let record_id = screen.weeks[0].0.id;
        let connection = setup_connection(&application);
        connection.execute(
            "INSERT INTO personal_assistant_pay_rates (personal_assistant_id, effective_date, base_hourly_rate, employer_top_up_rate, created_at) VALUES (1, '01/01/2026', 12, 0, 'created')",
            [],
        ).unwrap();
        connection.execute(
            "INSERT INTO timesheets (pa_name, personal_assistant_id, start_time, end_time, break_minutes, worked_minutes, hourly_rate, amount, notes) VALUES ('Active Test', 1, '10/08/2026', '10/08/2026', 0, 60, 0, 0, NULL)",
            [],
        ).unwrap();
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_candidate_delete
             BEFORE DELETE ON payroll_timesheet_snapshot_states
             BEGIN SELECT RAISE(ABORT, 'candidate invalidation failed'); END;",
            )
            .unwrap();

        let mut reloaded = PayrollTimesheetScreen::new();
        assert!(reloaded.load(&application, &schedule, "period").is_err());
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(record_id)
                .unwrap()[0]
                .worked_hours,
            0.0
        );
        assert_eq!(
            application
                .payroll_worked_item_repository
                .snapshot_metadata(record_id)
                .unwrap()
                .unwrap()
                .state,
            SnapshotState::Candidate
        );

        screen.weeks[0].1[0].annual_leave_hours = 2.0;
        assert!(save_current_row(&application, &schedule, &screen).is_err());
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(record_id)
                .unwrap()[0]
                .annual_leave_hours,
            0.0
        );
    }

    #[test]
    fn stale_operational_selection_or_changed_schedule_refuses_save_without_mutation() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        screen.weeks[0].1[0].annual_leave_hours = 3.0;
        let other = PayrollSchedule {
            payroll_year: "2027/28".to_string(),
            cycle_number: 1,
            ..schedule.clone()
        };
        assert!(save_current_row(&application, &other, &screen).is_err());
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(screen.weeks[0].0.id)
                .unwrap()[0]
                .annual_leave_hours,
            0.0
        );

        setup_connection(&application)
            .execute(
                "UPDATE payroll_schedules SET pay_date = '05/09/2026' WHERE id = ?1",
                [schedule.id],
            )
            .unwrap();
        assert!(save_current_row(&application, &schedule, &screen).is_err());
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(screen.weeks[0].0.id)
                .unwrap()[0]
                .annual_leave_hours,
            0.0
        );

        setup_connection(&application)
            .execute("DELETE FROM payroll_schedules WHERE id = ?1", [schedule.id])
            .unwrap();
        assert!(save_current_row(&application, &schedule, &screen).is_err());
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(screen.weeks[0].0.id)
                .unwrap()[0]
                .annual_leave_hours,
            0.0
        );
    }

    macro_rules! candidate_save_invalidation_test {
        ($name:ident, $change:expr) => {
            #[test]
            fn $name() {
                let (_directory, application, schedule, mut screen) = load_active_record();
                create_candidate(&application, &screen);
                let record_id = screen.weeks[0].0.id;
                $change(&mut screen);
                let result = save_current_row(&application, &schedule, &screen).unwrap();
                assert!(result.changed);
                assert!(result.candidate_invalidated);
                assert!(application
                    .payroll_worked_item_repository
                    .snapshot_metadata(record_id)
                    .unwrap()
                    .is_none());
                let error = crate::payroll_snapshot_service::verify_candidate(
                    &application.payroll_worked_item_repository,
                    record_id,
                    std::path::Path::new("/tmp/stale-candidate.pdf"),
                )
                .unwrap_err();
                assert!(error.to_string().contains("No generated candidate"));
            }
        };
    }

    #[test]
    fn revised_stage2c_standard_preparation_saves_actual_and_estimate_reasons() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        let record = screen.weeks[0].0.id;
        let date = crate::models::parse_employment_date(&screen.weeks[0].1[1].week_commencing).unwrap();
        crate::payroll_evidence::reconciliation::TEST_TODAY.with(|clock| clock.set(Some(date)));
        for index in 0..=2 {
            screen.weeks[0].1[index].worked_hours = 1.0;
        }
        save_current_row(&application, &schedule, &screen).unwrap();
        crate::payroll_evidence::reconciliation::TEST_TODAY.with(|clock| clock.set(None));
        let adjustments = application.payroll_worked_item_repository.get_manual_adjustments(record).unwrap();
        assert_eq!(adjustments.iter().map(|a| crate::payroll_evidence::reconciliation::manual_target(a.reason.as_deref())).collect::<Vec<_>>(), [
            Some(("Manual confirmed worked hours", 60)),
            Some(("Manual hours for a partly elapsed week", 60)),
            Some(("Manual current-period estimate", 60)),
        ]);
    }

    #[test]
    fn worked_hours_save_invalidates_candidate_and_persists_manual_adjustment() {
        let (_directory, application, schedule, mut screen) = load_active_record();
        create_candidate(&application, &screen);
        let record_id = screen.weeks[0].0.id;
        screen.weeks[0].1[0].worked_hours = 1.0;
        let result = save_current_row(&application, &schedule, &screen).unwrap();
        assert!(result.candidate_invalidated);
        assert_eq!(
            application
                .payroll_worked_item_repository
                .get_manual_adjustments(record_id)
                .unwrap()[0]
                .adjustment_minutes,
            60
        );
    }
    candidate_save_invalidation_test!(
        annual_leave_save_invalidates_candidate,
        |screen: &mut PayrollTimesheetScreen| {
            screen.weeks[0].1[0].annual_leave_hours = 1.0;
        }
    );
    candidate_save_invalidation_test!(
        sick_leave_save_invalidates_candidate,
        |screen: &mut PayrollTimesheetScreen| {
            screen.weeks[0].1[0].sick_leave_hours = 1.0;
        }
    );
    candidate_save_invalidation_test!(
        mileage_save_invalidates_candidate,
        |screen: &mut PayrollTimesheetScreen| {
            screen.weeks[0].1[0].travel_miles = 1.0;
        }
    );
    candidate_save_invalidation_test!(
        public_holiday_save_invalidates_candidate,
        |screen: &mut PayrollTimesheetScreen| {
            screen.public_holidays[0][0].hours = 1.0;
        }
    );

    fn load_week_with_eighteen_imported_hours() -> (
        TempDir,
        Application,
        PayrollSchedule,
        PayrollTimesheetScreen,
    ) {
        let (directory, application, schedule, _screen) = load_active_record();
        let connection = setup_connection(&application);
        connection
            .execute(
                "INSERT INTO personal_assistant_pay_rates (
                personal_assistant_id, effective_date, base_hourly_rate,
                employer_top_up_rate, created_at
             ) VALUES (1, '01/01/2026', 12, 0, 'created')",
                [],
            )
            .unwrap();
        connection
            .execute(
                "INSERT INTO timesheets (
                pa_name, personal_assistant_id, start_time, end_time,
                break_minutes, worked_minutes, hourly_rate, amount, notes
             ) VALUES ('Active Test', 1, '31/08/2026', '31/08/2026', 0, 1080, 0, 0, NULL)",
                [],
            )
            .unwrap();
        let mut screen = PayrollTimesheetScreen::new();
        screen.load(&application, &schedule, "period").unwrap();
        (directory, application, schedule, screen)
    }

    #[test]
    fn public_holiday_edits_leave_worked_hours_unchanged() {
        let (_directory, application, schedule, mut screen) =
            load_week_with_eighteen_imported_hours();
        let week_index = 3;
        screen.weeks[0].1[week_index].worked_hours = 8.0;
        screen.public_holidays[0][0].hours = 7.0;
        save_current_row(&application, &schedule, &screen).unwrap();

        let record_id = screen.weeks[0].0.id;
        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();
        reloaded.public_holidays[0][0].hours = 6.0;
        save_current_row(&application, &schedule, &reloaded).unwrap();
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(record_id)
                .unwrap()[week_index]
                .worked_hours,
            8.0
        );

        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();
        reloaded.public_holidays[0][0].hours = 8.0;
        save_current_row(&application, &schedule, &reloaded).unwrap();
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(record_id)
                .unwrap()[week_index]
                .worked_hours,
            8.0
        );
    }

    #[test]
    fn deliberate_worked_and_public_holiday_values_save_and_reload_independently() {
        let (_directory, application, schedule, mut screen) =
            load_week_with_eighteen_imported_hours();
        let week_index = 3;
        screen.weeks[0].1[week_index].worked_hours = 11.0;
        screen.public_holidays[0][0].hours = 7.0;
        save_current_row(&application, &schedule, &screen).unwrap();

        let record_id = screen.weeks[0].0.id;
        let stored_weeks = application
            .payroll_timesheet_repository
            .get_weeks(record_id)
            .unwrap();
        assert_eq!(stored_weeks[week_index].worked_hours, 11.0);
        assert_eq!(stored_weeks[week_index].public_holiday_hours, 7.0);
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_public_holidays(record_id)
                .unwrap()[0]
                .hours,
            7.0
        );
        assert_eq!(
            application
                .payroll_worked_item_repository
                .get_manual_adjustments(record_id)
                .unwrap()[0]
                .adjustment_minutes,
            -420
        );

        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();
        assert_eq!(reloaded.weeks[0].1[week_index].worked_hours, 11.0);
        assert_eq!(reloaded.public_holidays[0][0].hours, 7.0);
        assert!(
            !save_current_row(&application, &schedule, &reloaded)
                .unwrap()
                .changed
        );
    }

    #[test]
    fn failed_holiday_save_rolls_back_candidate_and_all_preparation_changes() {
        let (directory, application, schedule, mut screen) = load_active_record();
        let record_id = screen.weeks[0].0.id;
        let candidate_path = directory.path().join("candidate.pdf");
        std::fs::write(&candidate_path, b"candidate").unwrap();
        let digest = crate::payroll_snapshot_service::sha256_file(&candidate_path).unwrap();
        let week_ids = std::array::from_fn(|index| screen.weeks[0].1[index].id);
        application
            .payroll_worked_item_repository
            .replace_candidate(
                record_id,
                &[],
                candidate_path.to_string_lossy().as_ref(),
                &digest,
                "generated",
                0,
                &week_ids,
                &[0; 4],
            )
            .unwrap();

        screen.weeks[0].1[3].worked_hours = 1.0;
        screen.public_holidays[0][0].hours = 1.0;
        screen.public_holidays[0][0].id = -1;
        assert!(save_current_row(&application, &schedule, &screen).is_err());

        assert_eq!(
            application
                .payroll_worked_item_repository
                .snapshot_metadata(record_id)
                .unwrap()
                .unwrap()
                .state,
            SnapshotState::Candidate
        );
        crate::payroll_snapshot_service::verify_candidate(
            &application.payroll_worked_item_repository,
            record_id,
            &candidate_path,
        )
        .unwrap();
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(record_id)
                .unwrap()[3]
                .public_holiday_hours,
            0.0
        );
        assert!(application
            .payroll_worked_item_repository
            .get_manual_adjustments(record_id)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn invalidated_candidate_file_cannot_be_reused_even_if_it_still_exists() {
        let (directory, application, schedule, mut screen) =
            load_week_with_eighteen_imported_hours();
        let record_id = screen.weeks[0].0.id;
        let candidate_path = directory.path().join("stale-candidate.pdf");
        std::fs::write(&candidate_path, b"candidate").unwrap();
        let digest = crate::payroll_snapshot_service::sha256_file(&candidate_path).unwrap();
        let week_ids = std::array::from_fn(|index| screen.weeks[0].1[index].id);
        application
            .payroll_worked_item_repository
            .replace_candidate(
                record_id,
                &[],
                candidate_path.to_string_lossy().as_ref(),
                &digest,
                "generated",
                0,
                &week_ids,
                &[0, 0, 0, 1080],
            )
            .unwrap();

        screen.public_holidays[0][0].hours = 7.0;
        assert!(
            save_current_row(&application, &schedule, &screen)
                .unwrap()
                .candidate_invalidated
        );
        assert!(candidate_path.is_file());
        let error = crate::payroll_snapshot_service::verify_candidate(
            &application.payroll_worked_item_repository,
            record_id,
            &candidate_path,
        )
        .unwrap_err();
        assert!(error.to_string().contains("No generated candidate"));
    }

    #[test]
    fn two_holiday_entries_remain_independent_of_worked_hours() {
        let (_directory, application, schedule, mut screen) =
            load_week_with_eighteen_imported_hours();
        let record_id = screen.weeks[0].0.id;
        application
            .payroll_timesheet_repository
            .insert_public_holiday(record_id, 4, "01/09/2026")
            .unwrap();
        screen = PayrollTimesheetScreen::new();
        screen.load(&application, &schedule, "period").unwrap();

        screen.weeks[0].1[3].worked_hours = 8.0;
        screen.public_holidays[0][0].hours = 6.0;
        screen.public_holidays[0][1].hours = 4.0;
        save_current_row(&application, &schedule, &screen).unwrap();

        let weeks = application
            .payroll_timesheet_repository
            .get_weeks(record_id)
            .unwrap();
        let holidays = application
            .payroll_timesheet_repository
            .get_public_holidays(record_id)
            .unwrap();
        assert_eq!(weeks[3].worked_hours, 8.0);
        assert_eq!(weeks[3].public_holiday_hours, 10.0);
        assert_eq!(
            holidays
                .iter()
                .map(|holiday| holiday.hours)
                .collect::<Vec<_>>(),
            vec![6.0, 4.0]
        );
    }

    #[test]
    fn negative_and_non_finite_holiday_hours_are_rejected() {
        for invalid in [-1.0, f64::NAN, f64::INFINITY] {
            let (_directory, application, schedule, mut screen) = load_active_record();
            screen.public_holidays[0][0].hours = invalid;
            assert!(save_current_row(&application, &schedule, &screen).is_err());
        }
    }

    #[test]
    fn explicit_zero_holiday_round_trips_visibly_without_changing_worked_hours() {
        let (_directory, application, schedule, mut screen) =
            load_week_with_eighteen_imported_hours();
        let record_id = screen.weeks[0].0.id;
        let week_index = 3;
        screen.weeks[0].1[week_index].worked_hours = 8.0;
        screen.public_holidays[0][0].hours = 1.0;
        save_current_row(&application, &schedule, &screen).unwrap();

        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();
        reloaded.public_holidays[0][0].hours = 0.0;
        save_current_row(&application, &schedule, &reloaded).unwrap();

        let mut reloaded = PayrollTimesheetScreen::new();
        reloaded.load(&application, &schedule, "period").unwrap();
        assert_eq!(reloaded.weeks[0].1[week_index].worked_hours, 8.0);
        assert_eq!(reloaded.public_holidays[0][0].hours, 0.0);
        assert_eq!(numeric_editor_text(0.0), "0");
        assert_eq!(
            application
                .payroll_timesheet_repository
                .get_weeks(record_id)
                .unwrap()[week_index]
                .public_holiday_hours,
            0.0
        );
    }

    #[test]
    fn numeric_editor_full_selection_covers_the_existing_value() {
        for text in ["0", "7", "8", "26.5"] {
            assert_eq!(
                full_text_selection(text).as_sorted_char_range(),
                0..text.len()
            );
        }
    }

    #[test]
    fn numeric_editor_keeps_temporary_blank_text_until_replacement_or_commit() {
        for (existing, replacement) in [(6.0, "6"), (0.0, "5"), (26.5, "8.25")] {
            let mut value = existing;
            let mut text = format_decimal_hours(value);

            text.clear();
            update_numeric_value(&text, &mut value);
            assert!(text.is_empty());
            assert_eq!(value, existing);

            text.push_str(replacement);
            update_numeric_value(&text, &mut value);
            assert_eq!(value, replacement.parse::<f64>().unwrap());
            assert_eq!(text, replacement);
        }

        let mut value = 26.5;
        let mut text = String::new();
        commit_numeric_text(&mut text, &mut value);
        assert_eq!(value, 0.0);
        assert_eq!(text, "0");
    }
}

fn parse_date(value: &str) -> Option<chrono::NaiveDate> {
    crate::date_utils::parse_legacy(value).ok()
}

fn format_date(date: chrono::NaiveDate) -> String {
    crate::date_utils::uk(date)
}

fn format_decimal_hours(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{:.0}", value)
    } else {
        format!("{:.2}", value)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string()
    }
}

fn parse_actual_in_lieu(text: &str) -> Result<Option<f64>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let value = text
        .trim()
        .parse::<f64>()
        .map_err(|_| "Enter a number or leave blank".to_string())?;
    if !value.is_finite() || value < 0.0 {
        return Err("Enter finite, non-negative in-lieu hours".into());
    }
    Ok(Some(value))
}

#[cfg(test)]
mod acceptance_gui_status_tests {
    use super::*;
    #[test]
    fn acceptance_gui_employment_label_uses_current_maintained_status_not_selected_or_period_dates() {
        let (_dir,app)=tests::test_application();
        let db=&app.personal_assistant_repository.connection;
        db.execute("INSERT INTO personal_assistants(first_name,surname,employment_status) VALUES('Synthetic','Departed','Inactive')",[]).unwrap();
        let id=db.last_insert_rowid();
        db.execute("UPDATE personal_assistants SET employment_status='Inactive',leaving_date='16/09/2026' WHERE id=?1",[id]).unwrap();
        assert_eq!(preparation_employment_label(&app,id),"Departed PA");
        db.execute("UPDATE personal_assistants SET leaving_date='16/09/2099' WHERE id=?1",[id]).unwrap();
        assert_eq!(preparation_employment_label(&app,id),"Departed PA");
        db.execute("UPDATE personal_assistants SET employment_status='Active' WHERE id=?1",[id]).unwrap();
        assert_eq!(preparation_employment_label(&app,id),"Active PA");
        db.execute("UPDATE personal_assistants SET employment_status=NULL WHERE id=?1",[id]).unwrap();
        assert_eq!(preparation_employment_label(&app,id),"Employment status unavailable");
        assert_eq!(preparation_employment_label(&app,-1),"Employment status unavailable");
    }
}
