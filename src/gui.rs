use eframe::egui;
use std::collections::{HashMap, HashSet};

use crate::app::Application;
use crate::application_settings_screen::ApplicationSettingsScreen;
use crate::config::ApplicationTheme;
use crate::email_service::PayrollEmailPreview;
use crate::enter_hours_screen::EnterHoursScreen;
use crate::import_service::ImportSummary;
use crate::models::TimesheetEntry;
use crate::payroll_schedule_repository::PayrollSchedule;
use crate::payroll_settings_screen::PayrollSettingsScreen;
use crate::payroll_timesheet_repository::{PayrollTimesheetPublicHoliday, PayrollTimesheetWeek};
use crate::payroll_timesheet_screen::PayrollTimesheetScreen;
use crate::payroll_worked_item_repository::{PayrollWorkedItemRepository, SnapshotState};
use crate::pdf_generator::{PdfGenerator, PublicHolidayPdfEntry, TimesheetPdfData};
use crate::personal_assistant_screen::PersonalAssistantScreen;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActiveScreen {
    Dashboard,
    EnterHours,
    Employer,
    PersonalAssistant,
    PayrollSettings,
    PayrollTimesheet,
    ApplicationSettings,
    EmailSettings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimesheetSortColumn {
    PaName,
    Start,
    End,
    Worked,
    Rate,
    Amount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortDirection {
    Ascending,
    Descending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TimesheetSortState {
    column: TimesheetSortColumn,
    direction: SortDirection,
    pa_date_direction: SortDirection,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DashboardStatusPanelStyle {
    fill: egui::Color32,
    stroke: egui::Stroke,
}

#[derive(Default)]
pub(crate) struct DashboardWorkflowActions {
    enter_hours: bool,
    import_hours_csv: bool,
    view_imported_hours: bool,
    prepare_timesheets: bool,
    generate_timesheets: bool,
    email_timesheets: bool,
    import_payroll_documents: bool,
    email_payslips: bool,
    view_payroll_schedule: bool,
}

impl Default for TimesheetSortState {
    fn default() -> Self {
        Self {
            column: TimesheetSortColumn::Start,
            direction: SortDirection::Descending,
            pa_date_direction: SortDirection::Descending,
        }
    }
}

impl TimesheetSortState {
    fn select(&mut self, column: TimesheetSortColumn) {
        if self.column == column {
            self.direction = match self.direction {
                SortDirection::Ascending => SortDirection::Descending,
                SortDirection::Descending => SortDirection::Ascending,
            };
        } else {
            self.column = column;
            self.direction = SortDirection::Ascending;
        }
    }
}

#[derive(Clone, Copy)]
enum PayrollEmailKind {
    Timesheet,
    Payslip,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EmailBatchNoteStage {
    ReconcileSupplements,
    SelectRecipients,
    ChooseAdditionalNote,
    EditAdditionalNotes,
    ConfirmDispatch,
}

#[derive(Clone)]
struct PendingEmailBatch {
    kind: PayrollEmailKind,
    stage: EmailBatchNoteStage,
    selected_personal_assistant_ids: Vec<i64>,
    choices: Vec<ProductionChoice>,
    retained_timesheets: bool,
    employment: HashMap<i64, String>,
    payroll_period: Option<CapturedOperationalPayrollPeriod>,
    operational_selection_revision: u64,
    approved: std::collections::HashMap<i64, crate::email_service::PayrollEmailPreview>,
    approved_selection: Vec<i64>,
    approved_bundles: HashMap<i64, crate::payroll_delivery::Approval>,
    approved_settings: String,
    approved_holidays: Option<crate::public_holidays::CalendarBinding>,
    resend_acknowledged: bool,
    volume_acknowledged: bool,
}

impl PendingEmailBatch {
    fn finish_notes(&mut self) {
        self.stage = match self.kind {
            PayrollEmailKind::Timesheet => EmailBatchNoteStage::ConfirmDispatch,
            PayrollEmailKind::Payslip => EmailBatchNoteStage::SelectRecipients,
        };
    }

    fn confirm_selection(&mut self) {
        self.resend_acknowledged = false;
        self.volume_acknowledged = false;
        self.approved.clear();
        self.approved_bundles.clear();
        self.approved_settings.clear();
        self.approved_holidays = None;
        self.approved_selection.clear();
        if self.stage == EmailBatchNoteStage::SelectRecipients
            && !self.selected_personal_assistant_ids.is_empty()
        {
            self.stage = match self.kind {
                PayrollEmailKind::Timesheet => EmailBatchNoteStage::ChooseAdditionalNote,
                PayrollEmailKind::Payslip => EmailBatchNoteStage::ConfirmDispatch,
            };
        }
    }
}

struct PendingPayrollReturnImport {
    source_path: std::path::PathBuf,
    schedules: Vec<PayrollSchedule>,
    selected_schedule_id: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct OperationalPayrollPeriodKey {
    payroll_year: String,
    cycle_number: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CapturedOperationalPayrollPeriod {
    key: OperationalPayrollPeriodKey,
    first_week_commencing: String,
    pay_date: String,
    display_label: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct OperationalPayrollPeriodState {
    selected: Option<OperationalPayrollPeriodKey>,
    explicitly_selected: bool,
    revision: u64,
}

impl OperationalPayrollPeriodState {
    fn select(&mut self, schedule: &PayrollSchedule, current: Option<&PayrollSchedule>) {
        let selected = operational_period_key(schedule);
        if self.selected.as_ref() != Some(&selected) {
            self.revision = self.revision.saturating_add(1);
        }
        self.selected = Some(selected);
        self.explicitly_selected = current.is_none_or(|current| {
            operational_period_key(current) != operational_period_key(schedule)
        });
    }

    fn use_current(&mut self, current: &PayrollSchedule) {
        let selected = operational_period_key(current);
        if self.selected.as_ref() != Some(&selected) {
            self.revision = self.revision.saturating_add(1);
        }
        self.selected = Some(selected);
        self.explicitly_selected = false;
    }
}

pub struct DirectPaymentApp {
    duplicate_ui: crate::payroll_evidence::duplicate_ui::DuplicateUi,
    application: Application,
    version: String,
    about_open: bool,
    about_schema_version: String,
    update_check: crate::update_check::UpdateCheck,
    initial_size_pending: bool,
    startup_folders: crate::paths::FolderCheck,
    status_message: String,
    file_status: Option<(String, Vec<std::path::PathBuf>)>,
    last_import: Option<ImportSummary>,
    clipboard_import: Option<crate::clipboard_csv_import::Session>,
    payroll_document_import: Option<crate::archive::PayrollReturnImportResult>,
    timesheets: Vec<TimesheetEntry>,
    imported_hours_ui: crate::imported_hours_ui::ImportedHoursUi,
    timesheet_sort: TimesheetSortState,
    timesheet_pa_filter: Option<String>,
    timesheet_all_cycles: bool,
    payroll_schedules: Vec<PayrollSchedule>,
    payroll_schedule_years: Vec<String>,
    selected_payroll_schedule_year: Option<String>,
    operational_payroll_schedules: Vec<PayrollSchedule>,
    operational_payroll_period: OperationalPayrollPeriodState,
    operational_payroll_period_error: Option<String>,
    preview_personal_assistant_id: Option<i64>,
    email_preview: Option<PayrollEmailPreview>,
    test_personal_assistant_id: Option<i64>,
    smtp_test: crate::email_settings::TestEmailTask,
    email_settings_tab: crate::email_settings::EmailSettingsTab,
    smtp_test_recipient: crate::email_settings::TestRecipient,
    confirm_forget_microsoft: bool,
    real_document_tests: bool,
    pending_document_test: Option<bool>,
    document_test_review: Option<String>,
    document_test_message: Option<lettre::Message>,
    example_preview_kind: crate::email_settings::ExamplePreviewKind,
    microsoft_sign_in: crate::microsoft_oauth::SignInTask,
    email_saved_fingerprint: u64,
    email_signature_saved: Option<String>,
    email_provider_saved: Option<String>,
    example_preview: Option<String>,
    example_preview_open: std::sync::Arc<std::sync::atomic::AtomicBool>,
    additional_notes_by_personal_assistant: HashMap<i64, String>,
    note_enabled_personal_assistant_ids: HashSet<i64>,
    pending_email_batch: Option<PendingEmailBatch>,
    signature_drawing: crate::signature::DrawingUi,
    pending_generation: Option<PendingGeneration>,
    production_report: Option<ProductionReport>,
    delivery_review_reason: String,
    pending_delivery_review: Option<(i64, String, String, bool)>,
    pending_bundle_review: Option<(String, String, String, String)>,
    pending_payroll_return_import: Option<PendingPayrollReturnImport>,
    email_settings_employer: Option<crate::models::Employer>,
    email_settings_payroll_provider: Option<crate::payroll_provider_repository::PayrollProvider>,
    employer_screen: crate::employer_screen::EmployerScreen,
    personal_assistant_screen: PersonalAssistantScreen,
    payroll_settings_screen: PayrollSettingsScreen,
    payroll_timesheet_screen: PayrollTimesheetScreen,
    pending_preparation_navigation: Option<(ActiveScreen, OperationalPayrollPeriodState, bool)>,
    enter_hours_screen: EnterHoursScreen,
    application_settings_screen: ApplicationSettingsScreen,
    active_screen: ActiveScreen,
    restart_required_message: Option<String>,
    restart_required_paths: Vec<std::path::PathBuf>,
    restart_close_confirmation: bool,
    restart_close_authorized: bool,
    database_failure_reported: bool,
}

impl DirectPaymentApp {
    pub fn new(application: Application) -> Self {
        let (operational_payroll_schedules, operational_payroll_period, operational_error) =
            initial_operational_payroll_period(&application);
        let filing_summary = crate::payroll_archive_service::pending_summary(
            &application.payroll_timesheet_email_repository.connection,
            None,
        )
        .unwrap_or_else(|_| {
            "Filing recovery status unavailable; check Personal Assistant Maintenance.".into()
        });
        let email_saved_fingerprint = email_config_fingerprint(&application.context.config);
        Self {
            duplicate_ui: Default::default(),
            version: application.context.version.clone(),
            about_open: false,
            about_schema_version: String::new(),
            update_check: Default::default(),
            initial_size_pending: true,
            startup_folders: crate::paths::FolderCheck::new(&application.context.config),
            application,
            status_message: if filing_summary.is_empty() {
                "Application ready.".into()
            } else {
                format!("Application ready. {filing_summary}")
            },
            file_status: None,
            last_import: None,
            clipboard_import: None,
            payroll_document_import: None,
            timesheets: Vec::new(),
            imported_hours_ui: Default::default(),
            timesheet_sort: TimesheetSortState::default(),
            timesheet_pa_filter: None,
            timesheet_all_cycles: false,
            payroll_schedules: Vec::new(),
            payroll_schedule_years: Vec::new(),
            selected_payroll_schedule_year: None,
            operational_payroll_schedules,
            operational_payroll_period,
            operational_payroll_period_error: operational_error,
            preview_personal_assistant_id: None,
            email_preview: None,
            test_personal_assistant_id: None,
            smtp_test: Default::default(),
            email_settings_tab: Default::default(),
            smtp_test_recipient: Default::default(),
            confirm_forget_microsoft: false,
            real_document_tests: false,
            pending_document_test: None,
            document_test_review: None,
            document_test_message: None,
            example_preview_kind: Default::default(),
            microsoft_sign_in: Default::default(),
            email_saved_fingerprint,
            email_signature_saved: None,
            email_provider_saved: None,
            example_preview: None,
            example_preview_open: Default::default(),
            additional_notes_by_personal_assistant: HashMap::new(),
            note_enabled_personal_assistant_ids: HashSet::new(),
            pending_email_batch: None,
            signature_drawing: Default::default(),
            pending_generation: None,
            production_report: None,
            delivery_review_reason: String::new(),
            pending_delivery_review: None,
            pending_bundle_review: None,
            pending_payroll_return_import: None,
            email_settings_employer: None,
            email_settings_payroll_provider: None,
            employer_screen: crate::employer_screen::EmployerScreen::new(),
            personal_assistant_screen: PersonalAssistantScreen::new(),
            payroll_settings_screen: PayrollSettingsScreen::new(),
            payroll_timesheet_screen: PayrollTimesheetScreen::new(),
            pending_preparation_navigation: None,
            enter_hours_screen: EnterHoursScreen::new(),
            application_settings_screen: ApplicationSettingsScreen::new(),
            active_screen: ActiveScreen::Dashboard,
            restart_required_message: None,
            restart_required_paths: Vec::new(),
            restart_close_confirmation: false,
            restart_close_authorized: false,
            database_failure_reported: false,
        }
    }
}

impl eframe::App for DirectPaymentApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        #[cfg(all(windows, debug_assertions, feature = "windows-dev-isolation"))]
        if let Some(warning) = crate::development::warning() {
            egui::TopBottomPanel::top("isolated_development_warning").show(ctx, |ui| {
                ui.colored_label(egui::Color32::YELLOW, warning);
            });
        }
        self.poll_smtp_test();
        self.microsoft_sign_in.poll(&mut self.application.context.config.email);
        if self.smtp_test.pending() || self.microsoft_sign_in.pending() {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
        }
        self.apply_database_failure(crate::database_failure::current());
        if self.show_restart_required(ctx, ctx.input(|input| input.viewport().close_requested())) {
            return;
        }
        self.draw_clipboard_import(ctx);
        self.draw_example_preview(ctx);
        self.payroll_settings_screen
            .refresh_holidays(&self.application, ctx);
        crate::date_utils::set_display(ctx, self.application.context.config.date_display_format);
        if self.initial_size_pending {
            self.initial_size_pending = false;
            let initial_size = ctx.input(|input| {
                if input.viewport().maximized == Some(true) {
                    None
                } else {
                    Some(crate::application::initial_window_size(
                        input.viewport().monitor_size,
                    ))
                }
            });
            if let Some(size) = initial_size {
                ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(size));
            }
        }
        let was_preparation = self.active_screen == ActiveScreen::PayrollTimesheet;
        let mut requested_close = ctx.input(|i| i.viewport().close_requested());
        if self.payroll_timesheet_screen.has_unsaved_changes()
            && requested_close
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        self.draw_about(ctx);
        self.startup_folders.poll(&self.application.context.config);
        if self.startup_folders.checking() {ctx.request_repaint_after(std::time::Duration::from_millis(250));}
        if !self.startup_folders.warnings.is_empty() {
            egui::TopBottomPanel::top("startup_folder_warnings").show(ctx,|ui| {
                ui.collapsing("Business folder availability — Settings remains available",|ui| {
                    for warning in &self.startup_folders.warnings { ui.label(warning); }
                    if ui.button("Open Settings").clicked() {self.active_screen=ActiveScreen::ApplicationSettings;}
                    if ui.add_enabled(!self.startup_folders.checking(),egui::Button::new("Recheck folders")).clicked() {self.startup_folders.restart(&self.application.context.config);}
                });
            });
        }
        match crate::payroll_archive_service::pending_summary(
            &self
                .application
                .payroll_timesheet_email_repository
                .connection,
            None,
        ) {
            Ok(summary) if !summary.is_empty() => {
                egui::TopBottomPanel::top("pending_payroll_filing").show(ctx, |ui| {
                    ui.label(summary);
                });
            }
            _ => {}
        }
        egui::TopBottomPanel::top("header").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.heading(format!("DirectPaymentTimesheets v{}", self.version));
                ui.label(
                    egui::RichText::new(format!(
                        "(DBschema {})",
                        crate::database::CURRENT_SCHEMA_VERSION
                    ))
                    .size(13.0),
                );

                if ui.button("Settings").clicked() {
                    self.active_screen = ActiveScreen::ApplicationSettings;
                }

                if ui.button("Email Settings").clicked() {
                    self.active_screen = ActiveScreen::EmailSettings;
                }

                if ui.button("About").clicked() {
                    // Only read metadata when opening About; never migrate or write.
                    self.about_schema_version = read_about_schema_version(
                        &self.application.context.environment.database_path,
                    );
                    self.about_open = true;
                }

                ui.add_space(10.0);
                if ui.button("Exit").clicked() {
                    requested_close = true;
                }
            });
        });

        if self.active_screen != ActiveScreen::EmailSettings {
            egui::TopBottomPanel::bottom("navigation").show(ctx, |ui| {
                requested_close |= self.draw_navigation(ui);
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| match self.active_screen {
            ActiveScreen::Dashboard => {
                self.draw_dashboard(ui);
            }

            ActiveScreen::EnterHours => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.enter_hours_screen.show(ui, &self.application);
                });
            }

            ActiveScreen::Employer => {
                if egui::ScrollArea::vertical()
                    .show(ui, |ui| self.employer_screen.show(ui, &self.application))
                    .inner
                {
                    self.active_screen = ActiveScreen::EmailSettings;
                }
            }

            ActiveScreen::PersonalAssistant => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    self.personal_assistant_screen.show(ui, &self.application);
                });
            }

            ActiveScreen::PayrollSettings => {
                if self.payroll_settings_screen.show(ui, &mut self.application)
                {
                    self.active_screen = ActiveScreen::EmailSettings;
                }
            }

            ActiveScreen::PayrollTimesheet => {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.heading("Payroll Timesheet Preparation");
                    let previous_period = self.operational_payroll_period.clone();
                    self.draw_operational_payroll_period_selector(ui);
                    self.guard_preparation_period_change(previous_period);
                    ui.separator();

                    match self.selected_operational_payroll_schedule() {
                        Ok(schedule) => {
                            let period_label = payroll_schedule_label(&schedule);
                            self.payroll_timesheet_screen.show(
                                ui,
                                &self.application,
                                &schedule,
                                &period_label,
                            );
                        }
                        Err(error) => {
                            ui.label(format!(
                                "Unable to load the selected payroll period: {error}"
                            ));
                        }
                    }
                });
            }

            ActiveScreen::ApplicationSettings => {
                let open_email_settings = self
                    .application_settings_screen
                    .show(ui, &mut self.application);
                if open_email_settings {
                    self.active_screen = ActiveScreen::EmailSettings;
                }
                if let Some(message) = self.application_settings_screen.restart_message() {
                    self.restart_required_message = Some(message.to_string());
                    self.restart_required_paths =
                        self.application_settings_screen.restart_paths().to_vec();
                }
            }

            ActiveScreen::EmailSettings => {
                requested_close |= self.draw_email_settings_page(ui);
            }
        });
        self.apply_database_failure(crate::database_failure::current());
        if self.restart_required_message.is_some() {
            self.request_restart_close(ctx, requested_close, false);
            ctx.request_repaint();
            return;
        }
        self.guard_smtp_test_close(ctx, &mut requested_close);
        if !self.defer_preparation_navigation(was_preparation, requested_close) && requested_close {
            self.complete_close_request(ctx, true);
        }
        if self.pending_preparation_navigation.is_some() {
            if let Some(proceed) = self
                .payroll_timesheet_screen
                .unsaved_dialog(ctx, &self.application)
            {
                if self.finish_preparation_navigation(proceed) {
                    self.complete_close_request(ctx, true);
                }
            }
        }
    }
}

impl DirectPaymentApp {
    fn apply_database_failure(&mut self, failure: Option<crate::database_failure::Failure>) {
        if let Some(failure) = failure.filter(|_| !self.database_failure_reported) {
            self.database_failure_reported = true;
            self.restart_required_message = Some(match self.restart_required_message.take() {
                Some(message) => format!("{message}\n\n{}", failure.message()),
                None => failure.message().into(),
            });
            self.pending_preparation_navigation = None;
        }
    }

    /// Every normal close path, including a completed save/discard dialog,
    /// must still respect an active worker. This never terminates a process.
    fn complete_close_request(&mut self, ctx: &egui::Context, requested: bool) -> bool {
        self.complete_close(ctx, requested, false)
    }

    fn complete_close(&mut self, ctx: &egui::Context, mut requested: bool, discard_confirmed: bool) -> bool {
        let was_requested = requested;
        self.guard_smtp_test_close(ctx, &mut requested);
        if was_requested && !requested {
            self.restart_close_authorized = false;
        }
        if requested && self.payroll_timesheet_screen.has_unsaved_changes() && !discard_confirmed {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if self.restart_required_message.is_some() {
                self.restart_close_confirmation = true;
            } else {
                self.defer_preparation_navigation(false, true);
            }
            return false;
        }
        if requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        requested
    }

    fn request_restart_close(
        &mut self,
        ctx: &egui::Context,
        requested: bool,
        discard_confirmed: bool,
    ) -> bool {
        let accepted = self.complete_close(ctx, requested, discard_confirmed);
        if accepted {
            self.restart_close_confirmation = false;
        }
        accepted
    }

    fn confirm_restart_close(&mut self, ctx: &egui::Context) -> bool {
        let accepted = self.request_restart_close(ctx, true, true);
        // egui-winit queues Close as an input event for the following frame.
        // Consent covers that one event for the frozen draft, never a worker-
        // blocked attempt or a later editable preparation screen.
        self.restart_close_authorized = accepted;
        accepted
    }

    fn show_restart_required(&mut self, ctx: &egui::Context, os_close: bool) -> bool {
        let Some(message) = self.restart_required_message.as_ref() else { return false; };
        // Pending preparation actions refer to the old database. Never offer a
        // Save action after restore or an ownership failure; retain draft memory
        // until the user explicitly confirms closing/discarding it.
        self.pending_preparation_navigation = None;
        let discard_for_event = os_close && std::mem::take(&mut self.restart_close_authorized);
        let mut close = os_close;
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("Restart Required");
            ui.label(message);
            for path in &self.restart_required_paths {
                let _ = crate::folder_opener::button(ui, path);
            }
            if self.payroll_timesheet_screen.has_unsaved_changes() {
                ui.label("Unsaved preparation remains in memory. It cannot be saved after a restore or database safety failure. Closing will discard it.");
            }
            if self.smtp_test.pending() {
                ui.spinner();
                ui.label("Wait for the active email test to finish before closing.");
            }
            ui.label(&self.status_message);
            close |= ui.add_enabled(!self.smtp_test.pending(), egui::Button::new("Close DirectPaymentTimesheets")).clicked();
        });
        self.request_restart_close(ctx, close, discard_for_event);
        if self.restart_close_confirmation {
            let mut discard = false;
            let mut cancel = false;
            egui::Modal::new(egui::Id::new("restart_discard_preparation")).show(ctx, |ui| {
                ui.heading("Unsaved preparation");
                ui.label("Further database work is disabled. Discard the unsaved preparation and close?");
                discard = ui.add_enabled(!self.smtp_test.pending(), egui::Button::new("Discard unsaved changes and close")).clicked();
                cancel = ui.button("Keep open").clicked();
            });
            if cancel { self.restart_close_confirmation = false; }
            if discard { self.confirm_restart_close(ctx); }
        }
        true
    }

    fn defer_preparation_navigation(&mut self, was_preparation: bool, close: bool) -> bool {
        if (was_preparation || close)
            && self.payroll_timesheet_screen.has_unsaved_changes()
            && (self.active_screen != ActiveScreen::PayrollTimesheet || close)
        {
            self.pending_preparation_navigation = Some((
                self.active_screen,
                self.operational_payroll_period.clone(),
                close,
            ));
            self.active_screen = ActiveScreen::PayrollTimesheet;
            true
        } else {
            false
        }
    }

    fn guard_preparation_period_change(&mut self, previous: OperationalPayrollPeriodState) {
        if previous != self.operational_payroll_period
            && self.payroll_timesheet_screen.has_unsaved_changes()
        {
            self.pending_preparation_navigation = Some((
                ActiveScreen::PayrollTimesheet,
                self.operational_payroll_period.clone(),
                false,
            ));
            self.operational_payroll_period = previous;
        }
    }

    fn finish_preparation_navigation(&mut self, proceed: bool) -> bool {
        let Some((screen, period, close)) = self.pending_preparation_navigation.take() else {
            return false;
        };
        if proceed {
            self.active_screen = screen;
            self.operational_payroll_period = period;
            close
        } else {
            false
        }
    }

    fn draw_about(&mut self, ctx: &egui::Context) {
        self.update_check.poll();
        egui::Window::new("About DirectPaymentTimesheets")
            .open(&mut self.about_open)
            .collapsible(false)
            .default_width(460.0)
            .vscroll(true)
            .show(ctx, |ui| {
                ui.heading("DirectPaymentTimesheets");
                ui.label(format!("Application version: {}", self.version));
                ui.label(format!(
                    "Database schema version: {}",
                    self.about_schema_version
                ));
                ui.label("Developed by Mark Worsdall");
                ui.label("Development: ArnieSkyNet / DirectPaymentTimesheets project on GitHub.");
                ui.label(format!("License: {}", env!("CARGO_PKG_LICENSE")));
                ui.label("Free software: you may redistribute and modify it under GPL version 3 or later.");
                ui.label("Provided without warranty; see the supplied LICENSE and third-party notices.");
                ui.separator();
                ui.label(crate::update_check::InstallationKind::current().guidance());
                if ui
                    .add_enabled(
                        !self.update_check.running(),
                        egui::Button::new("Check for updates"),
                    )
                    .clicked()
                {
                    self.update_check.start(ctx.clone());
                }
                if let Some(status) = &self.update_check.status {
                    ui.label(status);
                }
                ui.hyperlink_to("GitHub releases", crate::update_check::RELEASES_URL);
                ui.hyperlink_to("Project source and tags", crate::update_check::SOURCE_URL);
            });
    }

    fn clear_pending_email_batch(&mut self) {
        self.pending_email_batch = None;
        self.additional_notes_by_personal_assistant.clear();
        self.note_enabled_personal_assistant_ids.clear();
    }

    fn begin_email_batch(&mut self, kind: PayrollEmailKind) {
        self.clear_pending_email_batch();
        let schedule = match self.selected_operational_payroll_schedule() {
            Ok(schedule) => Some(schedule),
            Err(_)
                if matches!(kind, PayrollEmailKind::Payslip)
                    && self.operational_payroll_period.selected.is_none() =>
            {
                None
            }
            Err(error) => {
                self.status_message = format!("Could not begin production email batch: {error}");
                return;
            }
        };
        let has_unknown_supplements = if matches!(kind, PayrollEmailKind::Payslip) {
            match self.unknown_supplements() {
                Ok(documents) => !documents.is_empty(),
                Err(error) => {
                    self.status_message = format!("Could not load supplement history: {error}");
                    return;
                }
            }
        } else {
            false
        };
        let choices = match kind {
            PayrollEmailKind::Timesheet => {
                self.production_choices(schedule.as_ref().unwrap(), true)
            }
            PayrollEmailKind::Payslip => self.payslip_recipient_choices(schedule.as_ref()),
        };
        let choices = match choices {
            Ok(choices) => choices,
            Err(error) => {
                self.status_message = format!("Could not load email recipients: {error}");
                return;
            }
        };
        let assistants = match self.application.personal_assistant_repository.get_all() {
            Ok(assistants) => assistants,
            Err(error) => {
                self.status_message = format!("Could not load email recipients: {error}");
                return;
            }
        };
        let current_ids: HashSet<_> = assistants.iter()
            .filter(|pa| Self::current_email_pa(pa)).map(|pa| pa.id).collect();
        let selected_personal_assistant_ids = choices
            .iter()
            .filter(|choice| {
                choice.available && current_ids.contains(&choice.id)
                    && (!matches!(kind, PayrollEmailKind::Timesheet)
                        || !choice.intent.as_ref().is_some_and(|i| i.resend))
            })
            .map(|choice| choice.id)
            .collect();
        self.pending_email_batch = Some(PendingEmailBatch {
            kind,
            stage: if matches!(kind, PayrollEmailKind::Timesheet) {
                EmailBatchNoteStage::SelectRecipients
            } else if has_unknown_supplements {
                EmailBatchNoteStage::ReconcileSupplements
            } else {
                EmailBatchNoteStage::ChooseAdditionalNote
            },
            retained_timesheets: false,
            employment: assistants.iter().map(|pa| (pa.id, pa.employment_identity())).collect(),
            choices,
            selected_personal_assistant_ids,
            payroll_period: schedule.as_ref().map(capture_operational_payroll_period),
            operational_selection_revision: self.operational_payroll_period.revision,
            approved: Default::default(),
            approved_selection: Vec::new(),
            approved_bundles: Default::default(),
            approved_settings: String::new(),
            approved_holidays: None,
            resend_acknowledged: false,
            volume_acknowledged: false,
        });
    }

    fn finish_email_notes(&mut self, keep_notes: bool) {
        if !keep_notes {
            self.additional_notes_by_personal_assistant.clear();
            self.note_enabled_personal_assistant_ids.clear();
        }
        if let Some(batch) = &mut self.pending_email_batch {
            batch.finish_notes();
        }
    }

    fn draw_additional_note_prompt(&mut self, ui: &mut egui::Ui) {
        if self
            .pending_email_batch
            .as_ref()
            .is_some_and(|b| b.stage == EmailBatchNoteStage::ReconcileSupplements)
        {
            self.draw_supplement_reconciliation(ui);
            return;
        }
        let stage = self.pending_email_batch.as_ref().map(|batch| batch.stage);
        self.draw_recipient_selection(ui);
        // Do not construct final Send controls during the click that completes
        // recipient selection. Confirmation requires a separate frame/action.
        if stage == Some(EmailBatchNoteStage::SelectRecipients) {
            return;
        }
        if matches!(stage, Some(EmailBatchNoteStage::ChooseAdditionalNote)) {
            ui.label("Additional note for this email batch?");
            ui.scope(|ui| {
                // The dashboard can be wider than its viewport. Wrap these choices
                // within the visible area even when that parent has expanded.
                let visible_width = (ui.ctx().content_rect().right() - ui.cursor().left() - 24.0).max(120.0);
                ui.set_max_width(ui.available_width().min(visible_width));
                ui.horizontal_wrapped(|ui| {
                    if additional_note_choice(ui, 190.0, "Add Additional Note") {
                        if let Some(batch) = &mut self.pending_email_batch {
                            batch.stage = EmailBatchNoteStage::EditAdditionalNotes;
                        }
                    }
                    if additional_note_choice(ui, 180.0, "No Additional Note") {
                        self.finish_email_notes(false);
                    }
                    if additional_note_choice(ui, 100.0, "Cancel") {
                        self.clear_pending_email_batch();
                    }
                });
            });
        }

        let ids = self.pending_email_batch.as_ref().and_then(|batch| {
            matches!(batch.stage, EmailBatchNoteStage::EditAdditionalNotes)
                .then(|| batch.selected_personal_assistant_ids.clone())
        });
        if let Some(ids) = ids {
            ui.separator();
            ui.label("Additional notes by Personal Assistant");
            let assistants = (|| -> Result<Vec<crate::models::PersonalAssistant>, Box<dyn std::error::Error>> {
                if self.pending_email_batch.as_ref()
                    .is_some_and(|b| matches!(b.kind, PayrollEmailKind::Timesheet))
                {
                    let db = crate::payroll_evidence::open(&self.application)?;
                    ids.iter().map(|id| {
                        crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(&db, *id)
                            .map_err(Into::into)
                    }).collect()
                } else {
                    self.email_assistants(PayrollEmailKind::Payslip)
                }
            })();
            let assistants = match assistants {
                Ok(assistants) => assistants,
                Err(_) => {
                    self.status_message = "Could not load Personal Assistants for additional notes. Cancel and try again. If this continues, check the database or restore a known-good backup.".into();
                    ui.label(&self.status_message);
                    if ui.button("Cancel").clicked() {
                        self.clear_pending_email_batch();
                    }
                    return;
                }
            };
            for assistant in assistants
                .into_iter()
                .filter(|assistant| ids.contains(&assistant.id))
            {
                let id = assistant.id;
                let mut enabled = self.note_enabled_personal_assistant_ids.contains(&id);
                ui.horizontal(|ui| {
                    if ui.checkbox(&mut enabled, "Add note").changed() {
                        if enabled {
                            self.note_enabled_personal_assistant_ids.insert(id);
                        } else {
                            self.note_enabled_personal_assistant_ids.remove(&id);
                            self.additional_notes_by_personal_assistant.remove(&id);
                        }
                    }
                    ui.label(format!("{} {}", assistant.first_name, assistant.surname));
                });
                if enabled {
                    let note = self
                        .additional_notes_by_personal_assistant
                        .entry(id)
                        .or_default();
                    ui.add_sized([600.0, 80.0], egui::TextEdit::multiline(note));
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Continue").clicked() {
                    self.finish_email_notes(true);
                }
                if ui.button("Cancel").clicked() {
                    self.clear_pending_email_batch();
                }
            });
        }

        if self.pending_email_batch.as_ref().is_some_and(|b| {
            b.stage == EmailBatchNoteStage::ConfirmDispatch
                && b.approved_selection != b.selected_personal_assistant_ids
        }) {
            let mut batch = self.pending_email_batch.take().unwrap();
            if let Err(e) = self.capture_email_confirmation(&mut batch) {
                self.status_message = format!("Confirmation refused: {e}");
                batch.resend_acknowledged = false;
                batch.stage = EmailBatchNoteStage::SelectRecipients;
            }
            self.pending_email_batch = Some(batch);
            return;
        }
        if let Some(batch) = self.pending_email_batch.as_ref().filter(|b| {
            b.stage == EmailBatchNoteStage::ConfirmDispatch
        }) {
            if let Err(e) = self.validate_email_confirmation(batch) {
                self.status_message =
                    format!("Confirmation invalidated: {e}. Cancel and start a fresh selection.");
                if let Some(b) = self.pending_email_batch.as_mut() {
                    b.resend_acknowledged = false;
                    b.approved.clear();
                    b.approved_bundles.clear();
                    b.approved_settings.clear();
                    b.approved_selection.clear();
                    b.stage = EmailBatchNoteStage::SelectRecipients;
                }
                return;
            }
        }
        let confirmation_batch = self.pending_email_batch.as_ref().and_then(|batch| {
            matches!(batch.stage, EmailBatchNoteStage::ConfirmDispatch).then_some(batch.clone())
        });
        if let Some(batch) = confirmation_batch {
            let email_type = match batch.kind {
                PayrollEmailKind::Timesheet => "Timesheets",
                PayrollEmailKind::Payslip => "Payslips",
            };
            let mut send = false;
            let mut cancel = false;
            let resends = batch
                .choices
                .iter()
                .filter(|c| {
                    batch.selected_personal_assistant_ids.contains(&c.id)
                        && c.intent.as_ref().is_some_and(|i| i.resend)
                })
                .count();
            let mut acknowledged = batch.resend_acknowledged;
            let mut volume_acknowledged = batch.volume_acknowledged;
            egui::Window::new("Confirm email batch")
                .collapsible(false)
                .resizable(false)
                .show(ui.ctx(), |ui| {
                    if matches!(batch.kind,PayrollEmailKind::Timesheet) {ui.label(format!("Ready to email {} selected timesheet PDF(s) to Payroll.",batch.selected_personal_assistant_ids.len()));}
                    else {ui.label(format!("Ready to send {} to {} selected PA(s).",email_type,batch.selected_personal_assistant_ids.len()));}
                    if matches!(batch.kind,PayrollEmailKind::Timesheet) {ui.label(format!("{} first sends; {} resends",batch.selected_personal_assistant_ids.len()-resends,resends));}
                    for choice in batch.choices.iter().filter(|c| batch.selected_personal_assistant_ids.contains(&c.id)) {
                        if matches!(batch.kind,PayrollEmailKind::Timesheet) {ui.label(format!("{} — {} — {}", if choice.intent.as_ref().is_some_and(|i|i.resend) {"RESEND"} else {"First send"},choice.name,choice.detail));}
                        else {ui.label(format!("{} — {}",choice.name,choice.detail));}
                        if let Some(a)=batch.approved_bundles.get(&choice.id) {
                            for (filename, hash) in a.preview.attachment_filenames.iter().zip(&a.digests) { ui.label(format!("{filename}; SHA-256 {hash}")); }
                        }
                        if let Some(calendar) = &batch.approved_holidays { ui.label(format!("Reviewed calendar: {} — {:?}; suggested dates {:?}. Stored PDF bytes are unchanged.", calendar.region.label(), calendar.sources, calendar.dates)); }
                        if let Some(p)=batch.approved.get(&choice.id) {ui.label(format!("To: {}; CC: {}; BCC: {}",p.to,p.cc.as_deref().unwrap_or("none"),p.bcc.as_deref().unwrap_or("none")));}
                    }
                    if resends>0 {
                        ui.colored_label(ui.visuals().warn_fg_color,"Warning: these PDFs were previously emailed. Sending again may cause duplicate payroll processing.");
                        ui.checkbox(&mut acknowledged,"I intentionally authorise the listed resends of the retained PDFs.");
                    }
                    if batch.selected_personal_assistant_ids.len() > crate::email_send_policy::LARGE_BATCH {
                        ui.checkbox(&mut volume_acknowledged, "I authorise this large batch (more than 10 messages; maximum 50).");
                    }
                    ui.label("Only documents for the selected PAs will be emailed. Documents and delivery eligibility are checked again before each send.");
                    ui.label("SMTP acceptance does not establish recipient inbox receipt. Receiving an employer copy confirms only receipt of that copy.");
                    if matches!(batch.kind, PayrollEmailKind::Payslip) { ui.label("To each selected PA; BCC employer; no CC or payroll department copy."); }
                    if let Some(period) = &batch.payroll_period {
                        ui.label(format!(
                            "Payroll period: {}",
                            crate::date_utils::calendar_text(
                                crate::date_utils::preference(ui),
                                &period.display_label
                            )
                        ));
                        match captured_operational_period_timing(
                            period,
                            chrono::Local::now().date_naive(),
                        ) {
                            Some(OperationalPeriodTiming::Historical) => {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Historical payroll period",
                                );
                            }
                            Some(OperationalPeriodTiming::Future) => {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Future payroll period",
                                );
                            }
                            Some(OperationalPeriodTiming::Current) | None => {}
                        }
                    } else {
                        ui.label("PA payroll documents (no four-week period)");
                    }
                    ui.horizontal(|ui| {
                        send = ui.add_enabled(!batch.selected_personal_assistant_ids.is_empty() && (resends==0 || acknowledged) && crate::email_send_policy::validate_batch(batch.selected_personal_assistant_ids.len(),volume_acknowledged).is_ok(), egui::Button::new("Send")).clicked();
                        cancel = ui.button("Cancel").clicked();
                    });
                });

            if let Some(pending) = self.pending_email_batch.as_mut() {
                pending.resend_acknowledged = acknowledged;
                pending.volume_acknowledged = volume_acknowledged;
            }
            let mut batch = batch;
            batch.resend_acknowledged = acknowledged;
            batch.volume_acknowledged = volume_acknowledged;
            if cancel {
                self.clear_pending_email_batch();
            } else if send {
                if let Err(error) = crate::email_send_policy::validate_batch(batch.selected_personal_assistant_ids.len(), batch.volume_acknowledged) {
                    self.status_message = error.into(); return;
                }
                if matches!(batch.kind, PayrollEmailKind::Timesheet) {
                    match self.dispatch_timesheet_selection(&batch) {
                        Ok(report) => {
                            self.status_message = format!("{}. SMTP acceptance does not establish recipient inbox receipt.", report.summary());
                            self.production_report = Some(report);
                            self.clear_pending_email_batch();
                        }
                        Err(error) => {
                            self.status_message = format!("Timesheet email refused: {error}");
                            if let Some(b) = self.pending_email_batch.as_mut() {
                                b.resend_acknowledged = false;
                            }
                        }
                    }
                    return;
                }
                let result = self.dispatch_payslip_selection(&batch);
                match result {
                    Ok(count) => {
                        self.status_message =
                            format!("SMTP accepted {} {} email(s). Recipient inbox receipt is not established.", count, email_type);
                        self.clear_pending_email_batch();
                    }
                    Err(error) => {
                        self.status_message = format!("{} email failed: {}", email_type, error);
                    }
                }
            }
        }
    }

    fn draw_navigation(&mut self, ui: &mut egui::Ui) -> bool {
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Dashboard").clicked() {
                self.active_screen = ActiveScreen::Dashboard;
            }

            if ui.button("Employer Maintenance").clicked() {
                self.active_screen = ActiveScreen::Employer;
            }

            if ui.button("Personal Assistant Maintenance").clicked() {
                self.active_screen = ActiveScreen::PersonalAssistant;
            }

            if ui.button("Payroll Settings").clicked() {
                self.active_screen = ActiveScreen::PayrollSettings;
            }

            if ui.button("Exit").clicked() {
                close = true;
            }
        });
        close
    }

    fn draw_save_email_settings_button(&mut self, ui: &mut egui::Ui) {
        if crate::gui_controls::save_button(ui,"Save Email Settings",email_config_fingerprint(&self.application.context.config)!=self.email_saved_fingerprint).clicked() {
            match self.application.save_config() {
                Ok(()) => {
                    self.email_saved_fingerprint = email_config_fingerprint(&self.application.context.config);
                    self.status_message = "Email settings and templates saved. Signature and payroll address have separate Save controls.".into();
                }
                Err(error) => self.status_message = format!("Failed saving email settings: {error}"),
            }
        }
    }

    fn draw_email_controls(&mut self, ui: &mut egui::Ui) -> bool {
        ui.separator();
        self.draw_email_footer(ui);
        ui.separator();
        self.draw_navigation(ui)
    }

    fn draw_email_settings_page(&mut self, ui: &mut egui::Ui) -> bool {
        self.confirm_document_test(ui.ctx());
        ui.heading("Email Settings");
        ui.small("Send confirmation assumes a trusted local session. Software or an AI agent controlling this account can operate the GUI or bypass client safeguards. Keep untrusted automation outside the credential-owning OS session.");
        ui.horizontal_wrapped(|ui| {
            for tab in crate::email_settings::EmailSettingsTab::ALL {
                let response = ui.selectable_value(&mut self.email_settings_tab, tab, tab.label());
                if response.clicked() { response.request_focus(); }
            }
        });
        ui.separator();
        // Measure non-interactively at the current width, including wrapped
        // feedback/navigation. Reserve that height and let the selected tab
        // scroll independently; the footer stays fixed even for short forms.
        let mut controls_rect = ui.available_rect_before_wrap();
        let mut measure = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("email_controls_measure")
                .max_rect(ui.available_rect_before_wrap())
                .layout(egui::Layout::top_down(egui::Align::Min))
                .invisible(),
        );
        self.draw_email_controls(&mut measure);
        let reserved = measure.min_rect().height() + ui.spacing().item_spacing.y;
        egui::ScrollArea::vertical()
            .id_salt(("email_settings_form", self.email_settings_tab))
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .max_height((ui.available_height() - reserved).max(0.0))
            .show(ui, |ui| self.draw_email_settings(ui));
        self.refresh_example_preview(ui.ctx());
        // Wide form rows must not expand the feedback/navigation beyond the
        // viewport width when the user narrows the window.
        controls_rect.set_top(ui.cursor().top());
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(controls_rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
            |ui| self.draw_email_controls(ui),
        ).inner
    }

    fn load_email_setting_editors(&mut self) {
        // Load optional editors, never prerequisites for the standalone actions.
        if self.email_settings_employer.is_none() {
            self.email_settings_employer = self
                .application
                .employer_repository
                .get_all()
                .ok()
                .and_then(|rows| rows.into_iter().next());
            self.email_signature_saved = self
                .email_settings_employer
                .as_ref()
                .and_then(|e| e.email_signature.clone());
        }
        if self.email_settings_payroll_provider.is_none() {
            self.email_settings_payroll_provider = self
                .application
                .payroll_provider_repository
                .get()
                .ok()
                .flatten();
            self.email_provider_saved = self
                .email_settings_payroll_provider
                .as_ref()
                .and_then(|p| p.payroll_department_email.clone());
        }
    }

    fn draw_email_settings(&mut self, ui: &mut egui::Ui) {
        use crate::email_settings::EmailSettingsTab;
        self.load_email_setting_editors();
        match self.email_settings_tab {
            EmailSettingsTab::Smtp => self.draw_smtp_config_tab(ui),
            EmailSettingsTab::Test => self.draw_test_email_tab(ui),
            EmailSettingsTab::Templates => self.draw_email_templates_tab(ui),
            EmailSettingsTab::Signature => self.draw_email_options_tab(ui),
        }
    }

    fn draw_smtp_config_tab(&mut self, ui: &mut egui::Ui) {
        let email = &mut self.application.context.config.email;
        let relay_context = (email.smtp_transport.clone(), email.smtp_host.clone(), email.smtp_port,
            email.smtp_username.clone(), email.smtp_security, email.smtp_authentication);
        let mut transport = email.smtp_transport.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label("Transport");
            crate::gui_controls::combo_box("email_transport")
                .selected_text(&transport)
                .show_ui(ui, |ui| {
                    ui.selectable_value(
                        &mut transport,
                        "Local SMTP Server".into(),
                        "Local SMTP Server",
                    );
                    ui.selectable_value(&mut transport, "SMTP Server".into(), "SMTP Server");
                });
            email.select_transport(transport);
            ui.add_enabled_ui(email.smtp_transport == "SMTP Server", |ui| {
                ui.label("SMTP security");
                crate::gui_controls::combo_box("smtp_security")
                    .selected_text(
                        email
                            .smtp_security
                            .map(|s| match s {
                                crate::config::SmtpSecurity::RequiredStarttls => "Required STARTTLS",
                                crate::config::SmtpSecurity::ImplicitTls => "Implicit TLS",
                                crate::config::SmtpSecurity::Plaintext => "Plaintext SMTP",
                            })
                            .unwrap_or("Legacy plaintext SMTP"),
                    )
                    .show_ui(ui, |ui| {
                        for security in [
                            crate::config::SmtpSecurity::RequiredStarttls,
                            crate::config::SmtpSecurity::ImplicitTls,
                            crate::config::SmtpSecurity::Plaintext,
                        ] {
                            ui.selectable_value(
                                &mut email.smtp_security,
                                Some(security),
                                security.label(),
                            );
                        }
                    });
            });
        });
        if email.smtp_transport == "SMTP Server" {
            if matches!(email.smtp_security, None | Some(crate::config::SmtpSecurity::Plaintext)) {
                ui.checkbox(&mut email.allow_remote_plaintext,
                    "Allow unencrypted payroll delivery to this unauthenticated relay");
                ui.label("This exception never permits plaintext authentication. Use STARTTLS or TLS whenever available.");
            }
            ui.horizontal(|ui| {
                ui.label("Authentication");
                let old = email.smtp_authentication;
                crate::gui_controls::combo_box("smtp_authentication")
                    .selected_text(match old { crate::config::SmtpAuthentication::Password => "Password / relay", crate::config::SmtpAuthentication::MicrosoftOAuth2 => "Microsoft OAuth2" })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut email.smtp_authentication, crate::config::SmtpAuthentication::Password, "Password / relay (GMX, Gmail, other providers)");
                        ui.selectable_value(&mut email.smtp_authentication, crate::config::SmtpAuthentication::MicrosoftOAuth2, "Microsoft OAuth2 (Outlook.com, Hotmail.com, Live.com)");
                    });
                if old != email.smtp_authentication {
                    self.microsoft_sign_in.cancel();
                    if email.smtp_authentication == crate::config::SmtpAuthentication::MicrosoftOAuth2 {
                        email.smtp_host = "smtp-mail.outlook.com".into();
                        email.smtp_port = 587;
                        email.smtp_security = Some(crate::config::SmtpSecurity::RequiredStarttls);
                    }
                }
            });
            email_settings_row(ui, "smtp_fields", |ui, row_width| {
                let width = ((row_width - 230.0) / 2.0).max(60.0);
                ui.label("Host");
                ui.add(egui::TextEdit::singleline(&mut email.smtp_host).desired_width(width));
                ui.label("Port");
                ui.add(egui::DragValue::new(&mut email.smtp_port).range(1..=65535));
                ui.label("Username");
                ui.add(egui::TextEdit::singleline(&mut email.smtp_username).desired_width(width));
            });
            if email.smtp_authentication == crate::config::SmtpAuthentication::Password {
                ui.horizontal(|ui| {
                    ui.label("Password");
                    ui.add(egui::TextEdit::singleline(&mut email.smtp_password).password(true).desired_width((ui.available_width() - 8.0).min(360.0)));
                });
            }
            if email.smtp_authentication == crate::config::SmtpAuthentication::MicrosoftOAuth2 {
                ui.label("Microsoft public-client application ID");
                ui.add(egui::TextEdit::singleline(&mut email.microsoft_client_id).desired_width(ui.available_width()));
                ui.small("Personal Microsoft accounts: smtp-mail.outlook.com:587, required STARTTLS. A registered public-client app with delegated SMTP.Send and offline_access is required. No client secret. Tokens stay in your OS credential store.");
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!self.microsoft_sign_in.pending() && !self.smtp_test.pending(), egui::Button::new("Sign in / reconnect with Microsoft")).clicked() {
                        if let Err(error) = self.microsoft_sign_in.start(email) { self.microsoft_sign_in.status = error; }
                    }
                    if self.microsoft_sign_in.pending() && ui.button("Cancel sign-in").clicked() { self.microsoft_sign_in.cancel(); }
                    if ui.add_enabled(!self.smtp_test.pending(), egui::Button::new("Disconnect Microsoft account")).clicked() {
                        self.microsoft_sign_in.cancel();
                        email.microsoft_credential_ref = None;
                        self.microsoft_sign_in.status = "Account disconnected from these settings. Retained vault entries and Microsoft consent were not deleted; Save Email Settings to persist.".into();
                    }
                });
                if ui.add_enabled(email.microsoft_credential_ref.is_some() && !self.microsoft_sign_in.pending() && !self.smtp_test.pending(), egui::Button::new("Remove local Microsoft authorization…")).clicked() { self.confirm_forget_microsoft=true; }
                if self.confirm_forget_microsoft {
                    ui.colored_label(ui.visuals().warn_fg_color,"Removes this credential's current and indexed historical token generations. Other profiles/backups sharing it will require sign-in. Old unindexed orphan entries may remain. This does not revoke Microsoft's consent or tokens already held by other processes.");
                    ui.hyperlink_to("Review/revoke Microsoft application consent", "https://account.live.com/consent/Manage");
                    if ui.add_enabled(!self.microsoft_sign_in.pending() && !self.smtp_test.pending(),egui::Button::new("Confirm removal of this local authorization")).clicked() {
                        match crate::microsoft_oauth::forget_local(email) {
                            Ok(())=>{email.microsoft_credential_ref=None;self.confirm_forget_microsoft=false;self.microsoft_sign_in.status="Known local token generations removed; save settings. Revoke consent separately in Microsoft account permissions. Older unindexed or interrupted-write entries cannot be safely enumerated by this app.".into();},
                            Err(_)=>self.microsoft_sign_in.status="Local cleanup could not complete. Authorization may already be blocked locally; retry cleanup after unlocking the credential store. Revoke Microsoft consent separately.".into(),
                        }
                    }
                    if ui.button("Cancel local credential removal").clicked(){self.confirm_forget_microsoft=false;}
                }
                if let Some(challenge) = &self.microsoft_sign_in.challenge {
                    ui.hyperlink_to("Open Microsoft sign-in", &challenge.verification_uri);
                    ui.label(format!("Your one-time sign-in code: {}", challenge.user_code));
                    ui.small("Only enter a code you requested here. Sign in as the configured SMTP mailbox; a different account will fail SMTP authentication.");
                }
                ui.label(&self.microsoft_sign_in.status);
                if email.microsoft_credential_ref.is_some() { ui.small("Stored authorization is configured. Sending verifies vault access, refreshes expired tokens and checks SMTP AUTH."); }
            }
            if let Err(error) = crate::microsoft_oauth::validate(email) { ui.colored_label(egui::Color32::YELLOW, error); }
            ui.small("Suggested ports: STARTTLS 587; implicit TLS 465; plaintext 25. Security never changes your custom port.");
            if email.smtp_security.is_none()
                || email.smtp_security == Some(crate::config::SmtpSecurity::Plaintext)
            {
                ui.colored_label(egui::Color32::YELLOW,"Unencrypted SMTP exposes payroll messages; authentication remains blocked. Use only an intentionally trusted relay.");
            }
            ui.small("Passwords use your OS credential store. Backups contain references only; another account or computer may require password re-entry. Save changed SMTP settings before testing.");
        } else {
            ui.label("Uses unencrypted localhost:25 with no credentials. The relay must secure onward delivery.");
        }
        if email.smtp_authentication == crate::config::SmtpAuthentication::Password {
            if let Some(error) = &email.smtp_credential_error { ui.colored_label(egui::Color32::RED, error); }
        }
        if relay_context != (email.smtp_transport.clone(), email.smtp_host.clone(), email.smtp_port,
            email.smtp_username.clone(), email.smtp_security, email.smtp_authentication) {
            email.allow_remote_plaintext = false; // Re-acknowledge a changed relay/security context.
        }
    }

    fn draw_test_email_tab(&mut self, ui: &mut egui::Ui) {
        let email = &mut self.application.context.config.email;
        if ui.available_width() >= 600.0 {
            ui.columns(2, |columns| {
                columns[0].label("Payroll Test Address");
                columns[0].add(egui::TextEdit::singleline(&mut email.payroll_test_email_address).desired_width(f32::INFINITY));
                columns[1].label("PA Test Address");
                columns[1].add(egui::TextEdit::singleline(&mut email.pa_test_email_address).desired_width(f32::INFINITY));
            });
        } else {
            ui.label("Payroll Test Address");
            ui.add(egui::TextEdit::singleline(&mut email.payroll_test_email_address).desired_width(ui.available_width()));
            ui.label("PA Test Address");
            ui.add(egui::TextEdit::singleline(&mut email.pa_test_email_address).desired_width(ui.available_width()));
        }
        egui::CollapsingHeader::new("Advanced SMTP Options")
            .id_salt("advanced_smtp_options")
            .default_open(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Explicit Test Sender");
                    ui.add(egui::TextEdit::singleline(&mut email.test_sender_address).desired_width((ui.available_width()-8.0).max(60.0)));
                });
                ui.small("Leave empty to use a valid SMTP username as the From address. An explicit test sender is required when the username is not an email address. Test actions use current drafts.");
            });
        ui.horizontal_wrapped(|ui| {
            ui.label("Send to");
            ui.radio_value(&mut self.smtp_test_recipient, crate::email_settings::TestRecipient::Payroll, "Payroll");
            ui.radio_value(&mut self.smtp_test_recipient, crate::email_settings::TestRecipient::Pa, "PA");
        });
        self.draw_standalone_test_email(ui);
        ui.separator();
        egui::CollapsingHeader::new("Document email tests and previews")
            .id_salt("document_email_actions")
            .default_open(false)
            .show(ui, |ui| {
                ui.small("These additional actions require existing PAs, payroll periods and eligible documents. They do not affect the standalone test above.");
                self.draw_test_timesheet_email_action(ui);
                ui.separator();
                self.draw_email_preview_controls(ui);
            });
    }

    fn draw_email_templates_tab(&mut self, ui: &mut egui::Ui) {
        self.draw_example_preview_button(ui, crate::email_settings::ExamplePreviewKind::Templates);
        ui.small("Preview uses the current drafts and fictional details; SMTP and payroll documents are not required. An open preview updates as you edit.");
        ui.label("Timesheet Email Subject Format");
        ui.label("Payslips use Payslip for Week <week> from the selected payroll period.");
        ui.horizontal(|ui| {
            use egui::TextBuffer as _;

            let subject = &mut self.application.context.config.payroll.email_subject_format;
            let mut text_edit_output = egui::TextEdit::singleline(subject).desired_width((ui.available_width() - 125.0).max(80.0)).show(ui);
            let cursor_index = text_edit_output
                .state
                .cursor
                .char_range()
                .map(|cursor_range| cursor_range.primary.index)
                .unwrap_or_else(|| subject.chars().count());
            let mut placeholder_to_insert = None;

            crate::gui_controls::combo_box("email_subject_insert_field")
                .selected_text("Insert Field")
                .show_ui(ui, |ui| {
                    if ui.button("Personal Assistant Name").clicked() {
                        placeholder_to_insert = Some("{Personal Assistant Name}");
                        ui.close();
                    }

                    if ui.button("Personal Assistant DOB").clicked() {
                        placeholder_to_insert = Some("{Personal Assistant DOB}");
                        ui.close();
                    }

                    if ui.button("Personal Assistant NI").clicked() {
                        placeholder_to_insert = Some("{Personal Assistant NI}");
                        ui.close();
                    }

                    if ui.button("Payroll Period (YYYYMMwWW)").clicked() {
                        placeholder_to_insert = Some("{YYYYMMwWW}");
                        ui.close();
                    }
                });

            if let Some(placeholder) = placeholder_to_insert {
                let inserted_characters = subject.insert_text(placeholder, cursor_index);
                let new_cursor_index = cursor_index + inserted_characters;
                text_edit_output
                    .state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(new_cursor_index),
                    )));
                text_edit_output
                    .state
                    .store(ui.ctx(), text_edit_output.response.id);
                text_edit_output.response.request_focus();
            }
        });
        ui.label(
            "Available fields: {Personal Assistant Name}, {Personal Assistant DOB}, {Personal Assistant NI}, {YYYYMMwWW}",
        );
        if ui.available_width() >= 720.0 {
            ui.columns(2, |columns| {
                email_body_editor(&mut columns[0], "Timesheet Email Body", "timesheet_body_editor", &mut self.application.context.config.payroll.timesheet_email_body);
                email_body_editor(&mut columns[1], "Payslip Email Body", "payslip_body_editor", &mut self.application.context.config.payroll.payslip_email_body);
            });
        } else {
            email_body_editor(ui, "Timesheet Email Body", "timesheet_body_editor", &mut self.application.context.config.payroll.timesheet_email_body);
            email_body_editor(ui, "Payslip Email Body", "payslip_body_editor", &mut self.application.context.config.payroll.payslip_email_body);
        }
    }

    fn draw_email_options_tab(&mut self, ui: &mut egui::Ui) {
        self.draw_email_signature_editor(ui);
        ui.separator();
        let email = &mut self.application.context.config.email;
        ui.checkbox(
            &mut email.timesheet_employer_cc,
            "Send a CC copy of timesheet emails to the employer",
        );
        ui.small("Employer copies apply to production timesheets. SMTP acceptance does not prove inbox receipt.");
        ui.separator();
        ui.heading("Payroll Department");
        if let Some(provider) = &mut self.email_settings_payroll_provider {
            let save = ui
                .horizontal_wrapped(|ui| {
                    ui.label("Email address");
                    let mut address = provider.payroll_department_email.clone().unwrap_or_default();
                    if ui.add(egui::TextEdit::singleline(&mut address).desired_width(300.0)).changed() {
                        provider.payroll_department_email = Some(address);
                    }
                    crate::gui_controls::save_button(ui,"Save Payroll Department Email",provider.payroll_department_email!=self.email_provider_saved).clicked()
                })
                .inner;
            if save {
                match self
                    .application
                    .payroll_provider_repository
                    .update_payroll_department_email(
                        provider.id,
                        provider.payroll_department_email.as_deref(),
                    ) {
                    Ok(()) => {
                        self.email_provider_saved = provider.payroll_department_email.clone();
                        self.status_message = "Payroll Department email address saved.".to_string()
                    }
                    Err(error) => {
                        self.status_message =
                            format!("Failed saving Payroll Department email address: {}", error)
                    }
                }
            }
        } else {
            ui.label("No Payroll Provider has been configured.");
        }
    }

    fn draw_email_signature_editor(&mut self, ui: &mut egui::Ui) {
        ui.heading("Employer Email Signature");
        let mut saved_employer = None;
        if let Some(employer) = &mut self.email_settings_employer {
            let mut signature = employer.email_signature.clone().unwrap_or_default();
            if email_body_editor(ui, "", "employer_email_signature_editor", &mut signature).changed() {
                employer.email_signature = Some(signature);
            }
            if crate::gui_controls::save_button(ui,"Save Employer Email Signature",employer.email_signature!=self.email_signature_saved).clicked() {
                match self
                    .application
                    .employer_repository
                    .update_email_signature(employer.id, employer.email_signature.as_deref())
                {
                    Ok(()) => {
                        self.email_signature_saved = employer.email_signature.clone();
                        saved_employer = Some(employer.clone());
                        self.status_message = "Employer email signature saved.".to_string();
                    }
                    Err(error) => {
                        self.status_message =
                            format!("Failed saving employer email signature: {}", error)
                    }
                }
            }
        } else {
            ui.label("No employer has been configured.");
        }

        if let Some(saved_employer) = saved_employer {
            self.employer_screen
                .synchronize_email_signature(&saved_employer);
        }
    }

    fn draw_email_footer(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            self.draw_save_email_settings_button(ui);
            if email_config_fingerprint(&self.application.context.config) != self.email_saved_fingerprint { ui.label("Unsaved email settings/templates"); }
            if self.email_settings_employer.as_ref().and_then(|e| e.email_signature.as_ref()).filter(|v| !v.is_empty()) != self.email_signature_saved.as_ref().filter(|v| !v.is_empty()) { ui.label("Unsaved signature (save separately)"); }
            if self.email_settings_payroll_provider.as_ref().and_then(|e| e.payroll_department_email.as_ref()).filter(|v| !v.is_empty()) != self.email_provider_saved.as_ref().filter(|v| !v.is_empty()) { ui.label("Unsaved payroll address (save separately)"); }
            if self.smtp_test.stalled() { ui.label("SMTP outcome uncertain — worker still active; retry and closure blocked."); }
            else if self.smtp_test.pending() { ui.spinner(); ui.label("Sending SMTP test…"); }
        });
        ui.small("Save Email Settings saves SMTP, test addresses and templates. Signature and payroll address have their own Save buttons on Signature & Options.");
        ui.add(egui::Label::new(&self.status_message).wrap());
        if self.microsoft_sign_in.pending() {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label("Microsoft sign-in in progress");
                if ui.button("View sign-in").clicked() { self.email_settings_tab = crate::email_settings::EmailSettingsTab::Smtp; }
            });
        }
        if self.email_settings_tab != crate::email_settings::EmailSettingsTab::Smtp && !self.microsoft_sign_in.status.is_empty() {
            ui.add(egui::Label::new(&self.microsoft_sign_in.status).wrap());
        }
    }

    fn guard_smtp_test_close(&mut self, ctx: &egui::Context, requested_close: &mut bool) {
        if *requested_close && self.microsoft_sign_in.pending() {
            self.microsoft_sign_in.cancel();
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.status_message = "Cancelling Microsoft sign-in. Wait for the authorization worker to stop before closing.".into();
            *requested_close = false;
        }
        if *requested_close && self.smtp_test.pending() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.status_message = if self.smtp_test.stalled() {
                "SMTP test outcome is uncertain and the worker is still active. Closing remains blocked until termination.".into()
            } else {
                "SMTP test is in progress. Wait for its outcome before closing.".into()
            };
            *requested_close = false;
        }
    }

    fn poll_smtp_test(&mut self) {
        if let Some(result) = self.smtp_test.poll() {
            self.status_message = match result {
                Ok(()) => "SMTP accepted the test email. Inbox receipt is not established.".into(),
                Err(crate::email_service::ProductionSendError::NotSent(detail)) => {
                    format!("Test email not sent: {detail}")
                }
                Err(crate::email_service::ProductionSendError::Uncertain(detail)) => {
                    format!("Test delivery uncertain: {detail}")
                }
            };
        }
    }

    fn draw_example_preview(&mut self, ctx: &egui::Context) {
        use std::sync::atomic::Ordering;
        if !self.example_preview_open.load(Ordering::Relaxed) {
            return;
        }
        self.refresh_example_preview(ctx);
        let Some(content) = self.example_preview.clone() else { return; };
        if ctx.embed_viewports() {
            let mut open = true;
            egui::Window::new("Email Preview — no sending")
                .id(egui::Id::new("embedded_email_preview"))
                .open(&mut open).default_size([680.0, 480.0]).resizable(true)
                .show(ctx, |ui| { egui::ScrollArea::vertical().show(ui, |ui| { ui.label(&content); }); });
            self.example_preview_open.store(open, Ordering::Relaxed);
            return;
        }
        let open = self.example_preview_open.clone();
        let parent = ctx.clone();
        ctx.show_viewport_deferred(
            egui::ViewportId::from_hash_of("standalone_email_preview"),
            egui::ViewportBuilder::default()
                .with_title("Email Preview — no sending")
                .with_inner_size([680.0, 620.0]),
            move |ctx, class| {
                if class == egui::ViewportClass::Embedded {
                    open.store(false, Ordering::Relaxed);
                    parent.request_repaint_of(egui::ViewportId::ROOT);
                    return;
                }
                if ctx.input(|i| i.viewport().close_requested()) {
                    open.store(false, Ordering::Relaxed);
                    parent.request_repaint_of(egui::ViewportId::ROOT);
                }
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.label(&content);
                    });
                });
            },
        );
    }

    fn email_document_prerequisite(
        &self,
        kind: PayrollEmailKind,
        selected: Option<i64>,
        test: bool,
    ) -> Result<(), String> {
        let check = || -> Result<(), Box<dyn std::error::Error>> {
            let id = selected.ok_or("Select a Personal Assistant.")?;
            let assistant = self
                .email_assistants(kind)?
                .into_iter()
                .find(|p| p.id == id)
                .ok_or("No eligible document/period for this Personal Assistant.")?;
            let employer = self
                .email_settings_employer
                .as_ref()
                .ok_or("Configure an employer for document emails.")?;
            employer
                .email
                .as_deref()
                .ok_or("Employer sender email is required.")?
                .parse::<lettre::message::Mailbox>()?;
            if test {
                let address = match kind {
                    PayrollEmailKind::Timesheet => {
                        &self
                            .application
                            .context
                            .config
                            .email
                            .payroll_test_email_address
                    }
                    PayrollEmailKind::Payslip => {
                        &self.application.context.config.email.pa_test_email_address
                    }
                };
                address.trim().parse::<lettre::message::Mailbox>()?;
            } else {
                match kind {
                    PayrollEmailKind::Timesheet => {
                        self.application
                            .payroll_provider_repository
                            .get()?
                            .and_then(|p| p.payroll_department_email)
                            .ok_or("Payroll Department email is required.")?
                            .parse::<lettre::message::Mailbox>()?;
                    }
                    PayrollEmailKind::Payslip => {
                        crate::email_service::validate_pa_email(assistant.email.as_deref())?;
                    }
                }
            }
            match kind {
                PayrollEmailKind::Timesheet => {
                    let schedule = self.selected_operational_payroll_schedule()?;
                    let row = self.application.payroll_timesheet_repository
                        .get_for_cycle_and_pa(&schedule.payroll_year,schedule.cycle_number,id)?
                        .ok_or("No Payroll Timesheet Preparation record exists for this Personal Assistant.")?;
                    let metadata = self
                        .application
                        .payroll_worked_item_repository
                        .snapshot_metadata(row.id)?
                        .ok_or("Generate a timesheet candidate before using this action.")?;
                    if metadata.state == SnapshotState::Indeterminate {
                        return Err(
                            "Reconcile the uncertain delivery before using this action.".into()
                        );
                    }
                    if metadata.pdf_path.is_empty() {
                        return Err("No generated timesheet path is recorded.".into());
                    }
                    // Render-time hints are database metadata only. The click
                    // handlers still verify the exact file and its digest.
                }
                PayrollEmailKind::Payslip => {
                    let schedule = self
                        .operational_payroll_period
                        .selected
                        .as_ref()
                        .map(|_| self.selected_operational_payroll_schedule())
                        .transpose()?;
                    let repository = &self.application.payroll_timesheet_email_repository;
                    let documents = repository.documents_for_pa(id)?;
                    if documents.iter().any(|d| matches!(d.delivery_state,crate::payroll_timesheet_email_repository::EmailDeliveryState::Indeterminate { .. })) {
                        return Err("Reconcile uncertain document delivery before using this action.".into());
                    }
                    let supplement = documents.iter().any(|d| d.history_state == "needs_sending" && matches!(d.delivery_state,crate::payroll_timesheet_email_repository::EmailDeliveryState::Unsent));
                    let ordinary = if let Some(schedule) = schedule {
                        match repository.get_for_pa_and_cycle(id,&schedule.payroll_year,schedule.cycle_number,"payslip")?.map(|s| s.delivery_state) {
                            Some(crate::payroll_timesheet_email_repository::EmailDeliveryState::Indeterminate { .. }) => return Err("Reconcile uncertain payslip delivery before using this action.".into()),
                            Some(crate::payroll_timesheet_email_repository::EmailDeliveryState::Sent { .. }) => false,
                            _ => true,
                        }
                    } else {
                        false
                    };
                    if !ordinary && !supplement {
                        return Err("No eligible unsent payroll documents are recorded.".into());
                    }
                }
            }
            Ok(())
        };
        check().map_err(|error| format!("Unavailable: {error}"))
    }

    fn draw_standalone_test_email(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let recipient = self.smtp_test_recipient;
        let readiness = crate::email_settings::validate_standalone_test(&self.application.context.config.email, Some(recipient));
        let send_button = ui.horizontal_wrapped(|ui| {
            let send = ui.add_enabled(!self.smtp_test.pending() && !self.microsoft_sign_in.pending() && readiness.is_ok(),
                egui::Button::new(egui::RichText::new("Send Test Email").strong()).min_size(egui::vec2(170.0, 34.0)));
            self.draw_example_preview_button(ui, crate::email_settings::ExamplePreviewKind::SmtpTest);
            send
        }).inner;
        if send_button.clicked() {
            let ctx = ui.ctx().clone();
            match self.smtp_test.start(self.application.context.config.email.clone(), recipient,
                move || ctx.request_repaint_of(egui::ViewportId::ROOT)) {
                Ok(()) => self.status_message = "Send Test Email: sending with current draft settings…".into(),
                Err(error) => self.status_message = format!("Test email not started: {error}"),
            }
        }
        let email = &self.application.context.config.email;
        let address = match recipient {
            crate::email_settings::TestRecipient::Payroll => &email.payroll_test_email_address,
            crate::email_settings::TestRecipient::Pa => &email.pa_test_email_address,
        };
        ui.add(egui::Label::new(if address.trim().is_empty() { "(test recipient not configured)" } else { address.trim() }).wrap());
        if let Err(reason) = readiness { ui.colored_label(egui::Color32::YELLOW, reason); }
        ui.label("Sends a short connection test to the selected test address only: no attachments, CC/BCC or payroll history. No Personal Assistant, payroll cycle or documents are required. SMTP acceptance does not confirm inbox receipt.");
        send_button
    }

    fn current_example_preview(&self) -> String {
        match self.example_preview_kind {
            crate::email_settings::ExamplePreviewKind::Templates => crate::email_settings::example_preview(
                &self.application.context.config,
                self.email_settings_employer.as_ref().and_then(|e| e.email_signature.as_deref())),
            crate::email_settings::ExamplePreviewKind::SmtpTest => crate::email_settings::standalone_preview(
                &self.application.context.config.email, self.smtp_test_recipient),
        }
    }

    fn refresh_example_preview(&mut self, ctx: &egui::Context) {
        if !self.example_preview_open.load(std::sync::atomic::Ordering::Relaxed) { return; }
        let content = self.current_example_preview();
        if self.example_preview.as_ref() != Some(&content) {
            self.example_preview = Some(content);
            // Draft edits happen after the preview callback is registered in
            // update(); request the next frame and refresh its viewport too.
            ctx.request_repaint();
            if !ctx.embed_viewports() {
                ctx.request_repaint_of(egui::ViewportId::from_hash_of("standalone_email_preview"));
            }
        }
    }

    fn draw_example_preview_button(&mut self, ui: &mut egui::Ui, kind: crate::email_settings::ExamplePreviewKind) -> egui::Response {
        let button = ui.add(egui::Button::new(egui::RichText::new("Preview Email").strong()).min_size(egui::vec2(150.0, 34.0)));
        if button.clicked() {
            self.example_preview_kind = kind;
            self.example_preview = Some(self.current_example_preview());
            self.example_preview_open.store(true, std::sync::atomic::Ordering::Relaxed);
            ui.ctx().request_repaint();
            self.status_message = "Email preview opened. No email sent or history changed.".into();
        }
        button
    }

    fn draw_test_timesheet_email_action(&mut self, ui: &mut egui::Ui) {
        ui.heading("Document test sends");
        ui.checkbox(&mut self.real_document_tests, "Use real payroll documents for this test (sensitive information)");
        if !self.real_document_tests {
            ui.label("Safe default: the standalone connection test uses fixed synthetic wording and no documents. Use Send Test Email above.");
            return;
        }
        ui.colored_label(ui.visuals().warn_fg_color, "Real document tests send sensitive payroll data to the configured test addresses. They require confirmation and do not mark production documents as delivered.");
        ui.small("Document buttons use metadata hints; files and integrity are checked when you execute an action.");

        let assistants = match self.payslip_email_assistants() {
            Ok(assistants) => assistants.into_iter().collect::<Vec<_>>(),
            Err(error) => {
                ui.label(format!("Unable to load Personal Assistants: {}", error));
                unavailable_email_actions(ui, true);
                return;
            }
        };

        if assistants.is_empty() {
            ui.label("No Personal Assistants are eligible for the selected payroll period or have unsent payroll documents.");
            unavailable_email_actions(ui, true);
            return;
        }

        if !assistants
            .iter()
            .any(|assistant| Some(assistant.id) == self.test_personal_assistant_id)
        {
            self.test_personal_assistant_id = Some(assistants[0].id);
        }

        let selected_name = assistants
            .iter()
            .find(|assistant| Some(assistant.id) == self.test_personal_assistant_id)
            .map(|assistant| format!("{} {}", assistant.first_name, assistant.surname))
            .unwrap_or_default();

        ui.horizontal_wrapped(|ui| {
            crate::gui_controls::combo_box("test_timesheet_personal_assistant")
                .selected_text(selected_name)
                .show_ui(ui, |ui| {
                    for assistant in &assistants {
                        crate::gui_controls::combo_value(
                            ui,
                            &mut self.test_personal_assistant_id,
                            Some(assistant.id),
                            format!("{} {}", assistant.first_name, assistant.surname),
                        );
                    }
                });

            let timesheet = self.email_document_prerequisite(
                PayrollEmailKind::Timesheet,
                self.test_personal_assistant_id,
                true,
            );
            let payslip = self.email_document_prerequisite(
                PayrollEmailKind::Payslip,
                self.test_personal_assistant_id,
                true,
            );
            if ui
                .add_enabled(timesheet.is_ok() && !self.smtp_test.pending() && !self.microsoft_sign_in.pending(), egui::Button::new("Test Timesheet Email"))
                .on_disabled_hover_text(timesheet.clone().err().unwrap_or_default())
                .clicked()
            {
                self.pending_document_test = Some(false);
                self.document_test_review = None;
                self.document_test_message = None;
            }

            if ui
                .add_enabled(payslip.is_ok() && !self.smtp_test.pending() && !self.microsoft_sign_in.pending(), egui::Button::new("Test Payslip Email"))
                .on_disabled_hover_text(payslip.err().unwrap_or_default())
                .clicked()
            {
                self.pending_document_test = Some(true);
                self.document_test_review = None;
                self.document_test_message = None;
            }
        });
    }


    fn prepare_document_test(
        &self,
        payslip: bool,
    ) -> Result<(lettre::Message, String), Box<dyn std::error::Error>> {
        let id = self.test_personal_assistant_id.ok_or("Select a PA")?;
        let schedule = self
            .operational_payroll_period
            .selected
            .as_ref()
            .map(|_| self.selected_operational_payroll_schedule())
            .transpose()?;
        let assistant = self
            .email_assistants(if payslip {
                PayrollEmailKind::Payslip
            } else {
                PayrollEmailKind::Timesheet
            })?
            .into_iter()
            .find(|p| p.id == id)
            .ok_or("PA unavailable")?;
        let employer = self
            .email_settings_employer
            .clone()
            .or_else(|| {
                self.application
                    .employer_repository
                    .get_all()
                    .ok()?
                    .into_iter()
                    .next()
            })
            .ok_or("Employer unavailable")?;
        let sender = employer.email.as_deref().ok_or("Employer email required")?;
        let name = format!("{} {}", assistant.first_name, assistant.surname);
        let email = &self.application.context.config.email;
        let period = schedule
            .as_ref()
            .map(crate::payroll_file_naming::payroll_period_code)
            .transpose()?
            .unwrap_or_else(|| "PA payroll documents".into());
        let note = self
            .additional_notes_by_personal_assistant
            .get(&id)
            .map(String::as_str);
        let mut approved_bundle = None;
        let (preview, paths) = if payslip {
            let bundle = self.unsent_payslip_documents(&assistant, schedule.as_ref())?;
            approved_bundle = Some(bundle.clone());
            let subject = crate::email_service::payslip_subject(&bundle, schedule.as_ref())?;
            let (subject, body) = crate::email_service::payroll_document_wording(
                &bundle,
                &subject,
                &self.application.context.config.payroll.payslip_email_body,
            );
            let mut preview = crate::email_service::preview_test_payslip_email(
                sender,
                &email.pa_test_email_address,
                &name,
                assistant.date_of_birth.as_deref(),
                assistant.national_insurance_number.as_deref(),
                &period,
                bundle.paths.first().ok_or("No eligible documents")?,
                body,
                note,
                employer.email_signature.as_deref(),
                subject,
            )?;
            preview.additional_attachment_paths = bundle.paths.iter().skip(1).cloned().collect();
            preview.attachment_filenames = crate::email_service::canonical_attachment_filenames(
                &bundle,
                &name,
                schedule.as_ref(),
            )?;
            (preview, bundle.paths)
        } else {
            let schedule = schedule.as_ref().ok_or("Select a period")?;
            let path =
                crate::payroll_snapshot_service::attachment_path(&self.application, id, schedule)?;
            verify_timesheet_candidate_for_attachment(&self.application, id, schedule, &path)?;
            let preview = crate::email_service::preview_test_payroll_email(
                sender,
                &email.payroll_test_email_address,
                Some(&email.pa_test_email_address),
                &name,
                assistant.date_of_birth.as_deref(),
                assistant.national_insurance_number.as_deref(),
                &period,
                &path,
                &self.application.context.config.payroll.timesheet_email_body,
                note,
                employer.email_signature.as_deref(),
                &self.application.context.config.payroll.email_subject_format,
            )?;
            (preview, vec![path])
        };
        let bytes = if let Some(bundle) = approved_bundle {
            let approval = crate::payroll_delivery::Approval::capture(
                bundle,
                preview.clone(),
                self.email_settings_digest()?,
            )?;
            self.verify_attachment_approval(&approval)?;
            approval.bytes
        } else {
            paths
                .iter()
                .map(std::fs::read)
                .collect::<std::io::Result<Vec<_>>>()?
        };
        if !payslip {
            verify_timesheet_candidate_for_attachment(
                &self.application,
                id,
                schedule.as_ref().ok_or("Select a period")?,
                &paths[0],
            )?;
            if crate::payroll_document_repository::file_digest(&paths[0])?
                != crate::payroll_delivery::digest(&bytes[0])
            {
                return Err("Attachment changed while capturing test approval".into());
            }
        }
        if bytes.iter().any(|b| !b.starts_with(b"%PDF-")) {
            return Err("Attachment is not a PDF".into());
        }
        let mut summary = format!(
            "REAL PAYROLL DATA\nFrom: {}\nTo: {}\nCC: {}\nBCC: {}\nSubject: {}\n{}\nSettings: {}\n",
            preview.from,
            preview.to,
            preview.cc.as_deref().unwrap_or("none"),
            preview.bcc.as_deref().unwrap_or("none"),
            preview.subject,
            preview.body,
            self.email_settings_digest()?
        );
        for (path, bytes) in paths.iter().zip(&bytes) {
            summary.push_str(&format!(
                "Attachment: {} — SHA-256 {}\n",
                path.display(),
                crate::payroll_delivery::digest(bytes)
            ));
        }
        let message = crate::email_service::prepare_bundle_message(
            &preview,
            &bytes,
            &format!("<{}@directpaymenttimesheets.local>", uuid::Uuid::new_v4()),
        )?;
        Ok((message, summary))
    }
    fn confirm_document_test(&mut self, ctx: &egui::Context) {
        let Some(payslip) = self.pending_document_test else {
            return;
        };
        let (message, current) = match self.prepare_document_test(payslip) {
            Ok(v) => v,
            Err(e) => {
                self.status_message = format!("Document test refused: {e}");
                self.pending_document_test = None;
                self.document_test_review = None;
                self.document_test_message = None;
                return;
            }
        };
        if self.document_test_review.is_none() {
            self.document_test_review = Some(current.clone());
            self.document_test_message = Some(message);
        }
        let changed = self.document_test_review.as_ref() != Some(&current);
        let mut confirm = false;
        let mut cancel = false;
        egui::Modal::new(egui::Id::new("confirm_real_document_test")).show(ctx, |ui| {
            ui.heading("Confirm sensitive document test email");
            egui::ScrollArea::vertical()
                .max_height(400.0)
                .show(ui, |ui| {
                    ui.label(self.document_test_review.as_deref().unwrap_or_default());
                });
            if changed {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "Recipients, documents or settings changed. Cancel and review again.",
                );
            }
            confirm = ui
                .add_enabled(!changed, egui::Button::new("Send listed real documents"))
                .clicked();
            cancel = ui.button("Cancel").clicked();
        });
        if cancel || confirm {
            self.pending_document_test = None;
            self.document_test_review = None;
        }
        if confirm {
            if let Some(message) = self.document_test_message.take() {
                match crate::email_service::send_prepared_test(&self.application.context.config.email,&message) {
                    Ok(())=>self.status_message="SMTP accepted the confirmed document test; production history is unchanged.".into(),
                    Err(error)=>self.status_message=format!("Document test: {error}. Do not automatically retry uncertain delivery."),
                }
            }
        } else if cancel {
            self.document_test_message = None;
        }
    }

    fn current_email_pa(pa: &crate::models::PersonalAssistant) -> bool { pa.is_currently_active() }

    fn verify_recipient_employment(&self, pa: &crate::models::PersonalAssistant, batch: &PendingEmailBatch) -> Result<(), Box<dyn std::error::Error>> {
        if batch.employment.get(&pa.id) != Some(&pa.employment_identity()) {
            return Err("PA status changed; review the recipient selection".into());
        }
        if matches!(batch.kind, PayrollEmailKind::Timesheet) && !batch.retained_timesheets && !pa.is_currently_active() {
            return Err("PA status changed; review the recipient selection".into());
        }
        Ok(())
    }

    fn begin_retained_timesheet_batch(&mut self) {
        self.begin_email_batch(PayrollEmailKind::Timesheet);
        let result = self.selected_operational_payroll_schedule().and_then(|schedule| self.production_choices_for_access(&schedule, true, true));
        match result {
            Ok(choices) => if let Some(batch) = self.pending_email_batch.as_mut() {
                batch.retained_timesheets = true;
                batch.choices = choices;
                batch.selected_personal_assistant_ids.clear();
            },
            Err(error) => { self.clear_pending_email_batch(); self.status_message = error.to_string(); }
        }
    }

    fn payslip_email_assistants(
        &self,
    ) -> Result<Vec<crate::models::PersonalAssistant>, Box<dyn std::error::Error>> {
        self.payslip_assistants(true)
    }

    fn payslip_assistants(
        &self,
        include_standalone_documents: bool,
    ) -> Result<Vec<crate::models::PersonalAssistant>, Box<dyn std::error::Error>> {
        let mut assistants = if self.operational_payroll_period.selected.is_some() {
            self.selected_period_assistants()?.into_iter().filter(Self::current_email_pa).collect()
        } else {
            Vec::new()
        };
        for assistant in self.application.personal_assistant_repository.get_all()? {
            let revised = if let Some(period) = self.operational_payroll_period.selected.as_ref() {
                crate::payroll_replacement::current_payslip(
                    &self
                        .application
                        .payroll_timesheet_email_repository
                        .connection,
                    assistant.id,
                    &period.payroll_year,
                    period.cycle_number,
                )?
                .is_some()
            } else {
                false
            };
            let retained_ordinary = if let Some(period) = self.operational_payroll_period.selected.as_ref() {
                match self.application.payroll_schedule_repository.get_for_year_and_cycle(&period.payroll_year,period.cycle_number)? {
                    Some(schedule) => {
                        let root=crate::paths::expand_path(&self.application.context.config.folders.payslip_folder);
                        let name=format!("{} {}",assistant.first_name,assistant.surname);
                        match crate::payroll_file_naming::existing_payslip_path(&root,&name,&schedule) {
                            Ok(path)=>path.try_exists()?,
                            Err(_)=>true, // Preserve the unavailable choice and its specific safety diagnostic.
                        }
                    },
                    None=>false,
                }
            } else {false};
            if !assistants
                .iter()
                .any(|selected| selected.id == assistant.id)
                && (revised || retained_ordinary || (include_standalone_documents
                    && self.application.payroll_timesheet_email_repository.documents_for_pa(assistant.id)?
                        .iter().any(|d| !matches!(d.delivery_state, crate::payroll_timesheet_email_repository::EmailDeliveryState::Sent { .. }))))
            {
                assistants.push(assistant);
            }
        }
        Ok(assistants)
    }

    fn email_assistants(
        &self,
        kind: PayrollEmailKind,
    ) -> Result<Vec<crate::models::PersonalAssistant>, Box<dyn std::error::Error>> {
        match kind {
            PayrollEmailKind::Payslip => self.payslip_email_assistants(),
            PayrollEmailKind::Timesheet => Ok(self.selected_period_assistants()?.into_iter().filter(Self::current_email_pa).collect()),
        }
    }

    fn selected_period_assistants(
        &self,
    ) -> Result<Vec<crate::models::PersonalAssistant>, Box<dyn std::error::Error>> {
        let schedule = self.selected_operational_payroll_schedule()?;
        let start = parse_date_checked(&schedule.first_week_commencing)
            .ok_or("Invalid payroll period start date.")?;
        let records = self
            .application
            .payroll_timesheet_repository
            .get_all_for_cycle(&schedule.payroll_year, schedule.cycle_number)?;
        self.application
            .personal_assistant_repository
            .get_all()?
            .into_iter()
            .filter_map(|assistant| {
                match assistant.eligible_for_period(
                    start,
                    start + chrono::Duration::days(27),
                    records
                        .iter()
                        .any(|record| record.personal_assistant_id == assistant.id),
                ) {
                    Ok(true) => Some(Ok(assistant)),
                    Ok(false) => None,
                    Err(error) => Some(Err(error.into())),
                }
            })
            .collect()
    }

    fn selected_operational_payroll_schedule(
        &self,
    ) -> Result<PayrollSchedule, Box<dyn std::error::Error>> {
        let selected = self
            .operational_payroll_period
            .selected
            .as_ref()
            .ok_or("No operational payroll period is selected.")?;
        self.application
            .payroll_schedule_repository
            .get_for_year_and_cycle(&selected.payroll_year, selected.cycle_number)?
            .ok_or_else(|| {
                format!(
                    "The selected payroll period for {} is no longer available. Refresh the payroll periods and select another period.",
                    selected.payroll_year
                )
                .into()
            })
    }

    fn validated_schedule_for_email_batch(
        &self,
        batch: &PendingEmailBatch,
    ) -> Result<Option<PayrollSchedule>, Box<dyn std::error::Error>> {
        let Some(period) = &batch.payroll_period else {
            if matches!(batch.kind, PayrollEmailKind::Payslip)
                && self.operational_payroll_period.selected.is_none()
            {
                return Ok(None);
            }
            return Err("Payroll selection changed; restart the email batch.".into());
        };
        let schedule = self
            .application
            .payroll_schedule_repository
            .get_for_year_and_cycle(&period.key.payroll_year, period.key.cycle_number)?;
        validate_captured_email_batch_period(
            period,
            batch.operational_selection_revision,
            &self.operational_payroll_period,
            schedule.as_ref(),
        )?;
        schedule
            .map(Some)
            .ok_or_else(|| "The captured payroll period is unavailable.".into())
    }

    fn refresh_operational_payroll_schedules(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let schedules = ordered_payroll_schedules(
            self.application.payroll_schedule_repository.get_all()?,
            None,
        );
        let current = self
            .application
            .payroll_schedule_repository
            .resolve_for_date(chrono::Local::now().date_naive())
            .ok();
        let mut needs_default = self.operational_payroll_period.selected.is_none();
        if let Some(selected) = &self.operational_payroll_period.selected {
            if !schedules
                .iter()
                .any(|schedule| operational_period_key(schedule) == *selected)
            {
                needs_default = true;
                self.email_preview = None;
                self.operational_payroll_period_error = Some(
                    "The previously selected payroll period is no longer available. Select another payroll period."
                        .to_string(),
                );
            }
        }
        if needs_default {
            self.operational_payroll_period =
                default_operational_payroll_period(&schedules, current.as_ref());
        }
        self.operational_payroll_schedules = schedules;
        Ok(())
    }

    fn draw_operational_payroll_period_selector(&mut self, ui: &mut egui::Ui) {
        ui.group(|ui| {
            ui.label("Payroll period for generation and email operations:");

            if self.operational_payroll_schedules.is_empty() {
                ui.label("No imported payroll schedules are available.");
                if let Some(error) = &self.operational_payroll_period_error {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
                return;
            }

            let current = self
                .application
                .payroll_schedule_repository
                .resolve_for_date(chrono::Local::now().date_naive())
                .ok();
            let selected_schedule =
                self.operational_payroll_period
                    .selected
                    .as_ref()
                    .and_then(|selected| {
                        self.operational_payroll_schedules
                            .iter()
                            .find(|schedule| operational_period_key(schedule) == *selected)
                    });
            let selected_text = selected_schedule
                .map(|s| {
                    crate::date_utils::calendar_text(
                        crate::date_utils::preference(ui),
                        &payroll_schedule_label(s),
                    )
                })
                .unwrap_or_else(|| "Select a payroll period".to_string());
            let mut selected_key = self.operational_payroll_period.selected.clone();

            crate::gui_controls::combo_box("operational_payroll_period")
                .height(220.0)
                .width(540.0)
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    for schedule in &self.operational_payroll_schedules {
                        crate::gui_controls::combo_value(
                            ui,
                            &mut selected_key,
                            Some(operational_period_key(schedule)),
                            crate::date_utils::calendar_text(
                                crate::date_utils::preference(ui),
                                &payroll_schedule_label(schedule),
                            ),
                        );
                    }
                });

            if selected_key != self.operational_payroll_period.selected {
                if let Some(selected_key) = selected_key {
                    if let Some(schedule) = self
                        .operational_payroll_schedules
                        .iter()
                        .find(|schedule| operational_period_key(schedule) == selected_key)
                    {
                        self.operational_payroll_period
                            .select(schedule, current.as_ref());
                        self.operational_payroll_period_error = None;
                        self.email_preview = None;
                    }
                }
            }

            if let Some(schedule) =
                self.operational_payroll_period
                    .selected
                    .as_ref()
                    .and_then(|selected| {
                        self.operational_payroll_schedules
                            .iter()
                            .find(|schedule| operational_period_key(schedule) == *selected)
                    })
            {
                match operational_period_timing(schedule, chrono::Local::now().date_naive()) {
                    Some(OperationalPeriodTiming::Historical) => {
                        ui.label("Historical payroll period selected");
                    }
                    Some(OperationalPeriodTiming::Future) => {
                        ui.label("Future payroll period selected");
                    }
                    Some(OperationalPeriodTiming::Current) | None => {}
                }
            }

            if self.operational_payroll_period.explicitly_selected {
                if let Some(current) = current {
                    if ui.button("Use current payroll period").clicked() {
                        self.operational_payroll_period.use_current(&current);
                        self.operational_payroll_period_error = None;
                        self.email_preview = None;
                    }
                }
            }

            if let Some(error) = &self.operational_payroll_period_error {
                ui.colored_label(ui.visuals().error_fg_color, error);
            }
        });
    }

    fn begin_payroll_return_import(&mut self) {
        self.payroll_document_import = None;
        let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Payroll Documents (ZIP, PDF or Prep Sheet DOCX)",
                &["zip", "pdf", "docx"],
            )
            .pick_file()
        else {
            return;
        };
        match self.application.payroll_source_requires_period(&path) {
            Ok(false) => {
                self.import_selected_payroll_documents(&path, None);
                return;
            }
            Ok(true) => {}
            Err(error) => {
                self.status_message = format!("Payroll document classification failed: {error}");
                return;
            }
        }
        let result = (|| -> Result<PendingPayrollReturnImport, Box<dyn std::error::Error>> {
            let today = chrono::Local::now().date_naive();
            let current_schedule_id = self
                .application
                .resolve_payroll_schedule(today)
                .ok()
                .map(|schedule| schedule.id);
            let schedules = ordered_payroll_schedules(
                self.application.payroll_source_period_candidates(&path)?,
                current_schedule_id,
            );
            let selected_schedule_id =
                default_payroll_return_schedule_id(&schedules, current_schedule_id)
                    .ok_or("No payroll periods are available. Use Import Payroll Documents to select an individual Payroll Prep Sheet PDF first.")?;

            Ok(PendingPayrollReturnImport {
                source_path: path,
                schedules,
                selected_schedule_id,
            })
        })();

        match result {
            Ok(pending) => self.pending_payroll_return_import = Some(pending),
            Err(error) => {
                self.pending_payroll_return_import = None;
                self.status_message = format!("Payroll return import failed: {error}");
            }
        }
    }

    fn draw_payroll_return_schedule_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = &mut self.pending_payroll_return_import else {
            return;
        };

        let mut import = false;
        let mut cancel = false;
        egui::Window::new("Choose ordinary payslip period")
            .collapsible(false)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(
                    "Choose the payroll period for the ordinary payslips only. Other documents use their own information. Payslips incompatible with this period will be reported as not imported.",
                );

                let selected_text = selected_payroll_return_schedule(
                    &pending.schedules,
                    pending.selected_schedule_id,
                )
                .map(|s| crate::date_utils::calendar_text(crate::date_utils::preference(ui), &payroll_schedule_label(s)))
                .unwrap_or_else(|| "Select a payroll period".to_string());

                crate::gui_controls::combo_box("payroll_return_schedule_selection")
                    .width(540.0)
                    .selected_text(selected_text)
                    .show_ui(ui, |ui| {
                        for schedule in &pending.schedules {
                            crate::gui_controls::combo_value(
                                ui,
                                &mut pending.selected_schedule_id,
                                schedule.id,
                                crate::date_utils::calendar_text(crate::date_utils::preference(ui), &payroll_schedule_label(schedule)),
                            );
                        }
                    });

                if let Some(schedule) = selected_payroll_return_schedule(
                    &pending.schedules,
                    pending.selected_schedule_id,
                ) {
                    ui.separator();
                    match payroll_schedule_details(schedule) {
                        Ok(details) => {
                            for detail in details {
                                ui.label(crate::date_utils::calendar_text(crate::date_utils::preference(ui), &detail));
                            }
                        }
                        Err(error) => {
                            ui.colored_label(
                                ui.visuals().error_fg_color,
                                format!("Cannot use this schedule: {error}"),
                            );
                        }
                    }
                }

                ui.horizontal(|ui| {
                    import = ui.button("Import Payroll Documents").clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });

        if cancel {
            self.pending_payroll_return_import = None;
            self.status_message = "Payroll return import cancelled; no files were changed.".into();
        } else if import {
            let pending = self.pending_payroll_return_import.take().unwrap();
            let Some(schedule) =
                selected_payroll_return_schedule(&pending.schedules, pending.selected_schedule_id)
                    .cloned()
            else {
                self.status_message =
                    "Payroll document import failed: no payroll period was selected.".into();
                return;
            };
            self.import_selected_payroll_documents(&pending.source_path, Some(&schedule));
        }
    }

    fn import_selected_payroll_documents(
        &mut self,
        path: &std::path::Path,
        schedule: Option<&PayrollSchedule>,
    ) {
        self.payroll_document_import = None;
        self.file_status = None;
        match self.application.import_payroll_documents(path, schedule) {
            Ok(result) => {
                self.status_message = payroll_return_status_message(&result);
                self.payroll_document_import = Some(result);
                if let Err(error) = self.refresh_operational_payroll_schedules() {
                    self.operational_payroll_period_error = Some(format!(
                        "Could not refresh operational payroll periods: {error}"
                    ));
                }
            }
            Err(error) => {
                self.status_message = format!("Payroll document import failed: {error}");
                self.file_status = None;
            }
        }
    }

    fn begin_view_payroll_schedule(&mut self) {
        let result = (|| -> Result<(Vec<String>, String), Box<dyn std::error::Error>> {
            let schedules = self.application.payroll_schedule_repository.get_all()?;
            let years = payroll_schedule_years_newest_first(&schedules);
            if years.is_empty() {
                return Err("No imported payroll schedules are available.".into());
            }

            let today = chrono::Local::now().date_naive();
            let current_year = match self
                .application
                .payroll_schedule_repository
                .resolve_for_date(today)
            {
                Ok(schedule) => Some(schedule.payroll_year),
                Err(
                    crate::payroll_schedule_repository::PayrollScheduleResolutionError::NoCurrentCycle(
                        _,
                    ),
                ) => None,
                Err(error) => {
                    return Err(format!(
                        "Could not determine the current payroll year: {error}"
                    )
                    .into());
                }
            };
            let selected_year = default_payroll_schedule_year(&years, current_year.as_deref())
                .ok_or("No imported payroll schedules are available.")?;

            Ok((years, selected_year))
        })();

        match result {
            Ok((years, selected_year)) => {
                self.payroll_schedule_years = years;
                self.load_payroll_schedule_year(&selected_year);
            }
            Err(error) => {
                self.payroll_schedule_years.clear();
                self.selected_payroll_schedule_year = None;
                self.payroll_schedules.clear();
                self.status_message = format!("Failed loading payroll schedule: {error}");
            }
        }
    }

    fn load_payroll_schedule_year(&mut self, payroll_year: &str) {
        match self.application.get_payroll_schedule(payroll_year) {
            Ok(schedules) => {
                self.payroll_schedules = schedules;
                self.selected_payroll_schedule_year = Some(payroll_year.to_string());
                self.status_message = format!(
                    "Loaded {} payroll schedule entries for {}.",
                    self.payroll_schedules.len(),
                    payroll_year
                );
            }
            Err(error) => {
                self.payroll_schedules.clear();
                self.status_message =
                    format!("Failed loading payroll schedule for {payroll_year}: {error}");
            }
        }
    }

    fn begin_hours_csv_import(&mut self) {
        match self.application.import_csv() {
            Ok(summary) => {
                let period=self.selected_operational_payroll_schedule().ok()
                    .and_then(|s|crate::date_utils::parse_legacy(&s.first_week_commencing).ok())
                    .map(|start|(start,start+chrono::Duration::days(27)));
                let session=match period {
                    Some(period)=>crate::clipboard_csv_import::Session::for_period(&self.application,&summary,Some(period)),
                    None=>crate::clipboard_csv_import::Session::new(&self.application,&summary),
                };
                self.record_hours_import(summary);
                match session {
                    Ok(session) if !session.outstanding.is_empty() => self.clipboard_import = Some(session),
                    Ok(_) => {},
                    Err(e) => self.status_message = format!("Folder import retained; could not list outstanding PAs: {e}"),
                }
            }
            Err(error) => {
                self.status_message = format!("Import failed: {error}");
                self.file_status = None;
                self.last_import = None;
            }
        }
    }

    fn record_hours_import(&mut self, summary: ImportSummary) {
        self.status_message = if summary.has_failures() {
            format!("Import completed with {} refused and {} failed file(s). Review the Import Summary.", summary.files_refused, summary.files_failed)
        } else {
            format!("Import completed: {} file(s) succeeded, {} already imported.", summary.files_succeeded, summary.files_already_imported)
        };
        self.file_status = Some((self.status_message.clone(), summary.archived_paths.clone()));
        if summary.files_succeeded > 0 {
            self.payroll_timesheet_screen.historical_csv_imported();
            if let Err(e) = self.duplicate_ui.refresh(&self.application, None) {
                self.status_message = format!("Import retained; duplicate preflight failed: {e}");
            }
            self.duplicate_ui.pending.retain(|g| g.candidates.iter().any(|e| e.date().is_ok_and(|d| summary.affected_pa_dates.contains(&(e.pa,d)))));
        }
        self.imported_hours_ui.refresh();
        self.last_import = Some(summary);
    }

    fn draw_clipboard_import(&mut self, ctx: &egui::Context) {
        let Some(mut session) = self.clipboard_import.take() else { return; };
        let mut finish = false;
        let mut import = false;
        let mut cancel_editor = false;
        if let Some(text) = session.paste_text.as_mut() {
            egui::Modal::new(egui::Id::new("clipboard_csv_editor")).show(ctx, |ui| {
                ui.set_width(700.0_f32.min(ctx.content_rect().width() - 40.0).max(240.0));
                ui.heading("Import Hours CSV");
                if let Some(pa) = session.outstanding.iter().find(|pa| pa.id == session.selected) {
                    ui.label(format!("Personal Assistant: {} {}", pa.first_name, pa.surname));
                }
                for line in clipboard_csv_guidance(&self.application.context.config.csv_import) {
                    ui.label(line);
                }
                egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                    let response = ui.add(egui::TextEdit::multiline(text)
                        .id(egui::Id::new("clipboard_csv_text"))
                        .desired_width(f32::INFINITY).desired_rows(16).code_editor());
                    if session.paste_focus {
                        response.request_focus();
                        session.paste_focus = false;
                    }
                });
                if !session.error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &session.error);
                }
                ui.horizontal(|ui| {
                    import = ui.add_enabled(!text.trim().is_empty(), egui::Button::new("Import")).clicked();
                    cancel_editor = ui.button("Cancel").clicked();
                });
            });
        } else {
            egui::Modal::new(egui::Id::new("clipboard_hours_csv")).show(ctx, |ui| {
                ui.heading("Outstanding active Personal Assistants");
                egui::ScrollArea::vertical().max_height(180.0).show(ui, |ui| {
                    for pa in &session.outstanding {
                        ui.label(format!("{} {}", pa.first_name, pa.surname));
                    }
                });
                if !session.accepting {
                    ui.label("Import CSV from the clipboard for the remaining PAs?");
                    ui.horizontal(|ui| {
                        if ui.button("Yes").clicked() { session.accepting = true; }
                        if ui.button("No").clicked() { finish = true; }
                    });
                } else {
                    crate::gui_controls::combo_box("clipboard_pa").selected_text(
                        session.outstanding.iter().find(|p|p.id==session.selected).map(|p|format!("{} {}",p.first_name,p.surname)).unwrap_or_default()
                    ).show_ui(ui, |ui| {
                        for pa in &session.outstanding {
                            ui.selectable_value(&mut session.selected, pa.id, format!("{} {}",pa.first_name,pa.surname));
                        }
                    });
                    if ui.button("Import from Clipboard").clicked() {
                        session.paste_text = Some(String::new());
                        session.error.clear();
                        session.paste_focus = true;
                    }
                    if ui.button("Cancel remaining — import saved CSVs").clicked() { finish = true; }
                }
                if !session.error.is_empty() { ui.colored_label(ui.visuals().error_fg_color, &session.error); }
            });
        }
        if cancel_editor {
            session.paste_text = None;
            session.error.clear();
        }
        if import {
            let text = session.paste_text.as_deref().unwrap_or_default().to_owned();
            let outstanding = session.outstanding.clone();
            let selected = session.selected;
            match session.save_paste(&self.application, &text) {
                Err(error) => session.error = error.to_string(),
                Ok(()) => match session.finish(&self.application) {
                    Ok(summary) => {
                        session.paths.clear(); // Already processed; never count these paths twice.
                        if summary.has_failures() {
                            session.outstanding = outstanding;
                            session.selected = selected;
                            session.error = format!("CSV saved, but import failed: {}. Review the Import Summary. The saved CSV remains available.", summary.failure_messages.join("; "));
                        } else {
                            session.paste_text = None;
                            finish = session.outstanding.is_empty();
                        }
                        let first = self.last_import.take().unwrap_or_default();
                        self.record_hours_import(crate::clipboard_csv_import::combine(first, summary));
                    }
                    Err(error) => {
                        session.paths.clear(); // Failed CSVs stay on disk for a deliberate retry.
                        session.outstanding = outstanding;
                        session.selected = selected;
                        session.error = format!("CSV saved, but import failed: {error}. The saved CSV remains available.");
                    }
                },
            }
        }
        if finish {
            if !session.paths.is_empty() {
                match session.finish(&self.application) {
                    Ok(summary) => {
                        let first = self.last_import.take().unwrap_or_default();
                        self.record_hours_import(crate::clipboard_csv_import::combine(first, summary));
                    }
                    Err(e) => self.status_message = format!("Folder import retained; clipboard import failed: {e}. Saved CSVs remain available for retry."),
                }
            }
        } else { self.clipboard_import = Some(session); }
    }

    fn draw_dashboard(&mut self, ui: &mut egui::Ui) {
        if !self.duplicate_ui.pending.is_empty() {
            if self.duplicate_ui.show(ui, &self.application) { self.imported_hours_ui.refresh(); }
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Dashboard");

            self.draw_operational_payroll_period_selector(ui);

            ui.separator();

            let actions = draw_dashboard_workflow_actions(ui, self.application.context.config.dashboard_buttons);

                if actions.enter_hours {
                    self.enter_hours_screen.reload();
                    navigate_to_enter_hours(&mut self.active_screen);
                }

                if actions.import_hours_csv && self.clipboard_import.is_none() {
                    self.begin_hours_csv_import();
                }

                if actions.view_imported_hours {
                    match self.application.get_timesheets() {
                        Ok(entries) => {
                            self.timesheets = entries;
                            self.imported_hours_ui.refresh();
                            self.timesheet_sort = TimesheetSortState::default();
                            self.timesheet_pa_filter = None;
                            self.timesheet_all_cycles = false;

                            self.status_message =
                                format!("Loaded {} timesheets.", self.timesheets.len());
                        }

                        Err(error) => {
                            self.status_message = format!("Failed loading timesheets: {}", error);
                        }
                    }
                }
                if actions.prepare_timesheets {
                    self.payroll_timesheet_screen.open_active();
                    self.active_screen = ActiveScreen::PayrollTimesheet;
                }

                if actions.generate_timesheets {
                    self.begin_generation();
                }

                if actions.email_timesheets {
                    self.begin_email_batch(PayrollEmailKind::Timesheet);
                }

                if actions.import_payroll_documents {
                    self.begin_payroll_return_import();
                }

                if actions.email_payslips {
                    self.begin_email_batch(PayrollEmailKind::Payslip);
                }

                if actions.view_payroll_schedule {
                    self.begin_view_payroll_schedule();
                }

            self.draw_generation_selection(ui);
            self.draw_production_report(ui);
            self.draw_additional_note_prompt(ui);

            ui.separator();

            let theme = self.application.context.config.theme;

            dashboard_status_panel(ui, 0, theme, |ui| {
                ui.heading("Import Summary");
                match self.application.repository.recent_csv_import_results() {
                    Ok(results) if results.is_empty() => {
                        ui.label("No CSV import result recorded.");
                    }
                    Ok(results) => {
                        for (index, result) in results.iter().enumerate() {
                            let label = if index == 0 { "Latest recorded CSV file" }
                                else { "Last successful CSV file" };
                            let filename = std::path::Path::new(&result.filename).file_name()
                                .and_then(|name| name.to_str())
                                .unwrap_or("Filename unavailable");
                            let status = match result.status.as_str() {
                                "SUCCESS" => "Succeeded",
                                "REFUSED" => "Refused",
                                "FAILED" => "Failed",
                                other => other,
                            };
                            ui.label(format!("{label}: {filename} · {} · {status} · {} imported, {} skipped",
                                result.recorded_at, result.imported, result.skipped));
                        }
                    }
                    Err(error) => { ui.label(format!("CSV import history unavailable: {error}")); }
                }
                ui.strong("This session");

                match &self.last_import {
                    Some(summary) => {
                        ui.label(format!("Files discovered: {}", summary.files_discovered));
                        ui.label(format!("Files attempted: {}", summary.files_processed));
                        ui.label(format!("Files succeeded: {}", summary.files_succeeded));
                        ui.label(format!(
                            "Files already imported: {}",
                            summary.files_already_imported
                        ));
                        ui.label(format!("Files refused: {}", summary.files_refused));
                        ui.label(format!("Files failed: {}", summary.files_failed));
                        ui.label(format!("Rows imported: {}", summary.rows_imported));
                        ui.label(format!("Rows skipped: {}", summary.rows_skipped));
                        for message in &summary.failure_messages {
                            ui.label(egui::RichText::new(message).color(egui::Color32::RED));
                        }
                        for path in &summary.orphaned_archives {
                            ui.horizontal(|ui| {
                                ui.label(format!("Recoverable orphan archive: {}", path.display()));
                                let _ = crate::folder_opener::button(ui, path);
                            });
                        }
                    }

                    None => {
                        ui.label("No CSV import summary in this session. Use Import Hours CSV to start.");
                    }
                }
            });

            dashboard_status_panel(ui, 1, theme, |ui| {
                let mut open_error = None;
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Status: {}", self.status_message));
                    if let Some((message, paths)) = &self.file_status {
                        if message == &self.status_message {
                            for path in paths {
                                if open_error.is_none() {
                                    open_error = crate::folder_opener::button(ui, path);
                                }
                            }
                        }
                    }
                });
                let mut close_import_result = false;
                if let Some(result) = &self.payroll_document_import {
                    ui.separator();
                    // This is independently labelled history, not a link attached
                    // to whichever unrelated status message was set most recently.
                    if let Some(error) = draw_payroll_document_import_result(ui, result) {
                        open_error = Some(error);
                    }
                    close_import_result = ui.button("Close import result").clicked();
                }
                if close_import_result { self.payroll_document_import = None; }
                if let Some(error) = open_error {
                    self.status_message = error;
                    self.file_status = None;
                }
            });

            dashboard_status_panel(ui, 2, theme, |ui| {
                if let Some(selected_year) = draw_payroll_schedule_year_selector(
                    ui,
                    &self.payroll_schedule_years,
                    self.selected_payroll_schedule_year.as_deref(),
                ) {
                    self.load_payroll_schedule_year(&selected_year);
                }
                draw_payroll_schedule(ui, &self.payroll_schedules);
            });
            dashboard_status_panel(ui, 3, theme, |ui| {
                let scope = imported_cycle_scope(&self.application.payroll_schedule_repository, chrono::Local::now().date_naive());
                draw_timesheets(ui, &self.timesheets, &mut self.timesheet_sort, &mut self.timesheet_pa_filter, &mut self.timesheet_all_cycles, &scope, &self.application, &mut self.imported_hours_ui);
                if self.imported_hours_ui.show(ui.ctx(), &self.application) {
                    self.payroll_timesheet_screen.reload();
                    self.status_message=self.imported_hours_ui.message.clone();
                    if let Err(e)=self.duplicate_ui.refresh(&self.application,None){self.status_message.push_str(&format!(" Duplicate review refresh failed: {e}"));}
                }
            });
            dashboard_status_panel(ui, 4, theme, |ui| {
                self.draw_timesheet_email_status(ui);
            });
            self.draw_payroll_return_schedule_dialog(ui.ctx());
        });
    }

    fn draw_email_preview_controls(&mut self, ui: &mut egui::Ui) {
        ui.heading("Document previews");
        let assistants = match self.payslip_email_assistants() {
            Ok(assistants) => assistants.into_iter().collect::<Vec<_>>(),
            Err(error) => {
                ui.label(format!("Unable to load Personal Assistants: {}", error));
                unavailable_email_actions(ui, false);
                return;
            }
        };

        if assistants.is_empty() {
            ui.label(
                "No Personal Assistants are relevant to the selected payroll period for preview.",
            );
            unavailable_email_actions(ui, false);
            return;
        }

        if !assistants
            .iter()
            .any(|assistant| Some(assistant.id) == self.preview_personal_assistant_id)
        {
            self.preview_personal_assistant_id = Some(assistants[0].id);
        }

        let selected_name = assistants
            .iter()
            .find(|assistant| Some(assistant.id) == self.preview_personal_assistant_id)
            .map(|assistant| format!("{} {}", assistant.first_name, assistant.surname))
            .unwrap_or_default();

        ui.horizontal_wrapped(|ui| {
            crate::gui_controls::combo_box("email_preview_personal_assistant")
                .selected_text(selected_name)
                .show_ui(ui, |ui| {
                    for assistant in &assistants {
                        crate::gui_controls::combo_value(
                            ui,
                            &mut self.preview_personal_assistant_id,
                            Some(assistant.id),
                            format!("{} {}", assistant.first_name, assistant.surname),
                        );
                    }
                });

            let timesheet = self.email_document_prerequisite(
                PayrollEmailKind::Timesheet,
                self.preview_personal_assistant_id,
                false,
            );
            let payslip = self.email_document_prerequisite(
                PayrollEmailKind::Payslip,
                self.preview_personal_assistant_id,
                false,
            );
            if ui
                .add_enabled(
                    timesheet.is_ok(),
                    egui::Button::new("Preview Timesheet Email"),
                )
                .on_disabled_hover_text(timesheet.err().unwrap_or_default())
                .clicked()
            {
                self.load_email_preview(PayrollEmailKind::Timesheet);
            }

            if ui
                .add_enabled(payslip.is_ok(), egui::Button::new("Preview Payslip Email"))
                .on_disabled_hover_text(payslip.err().unwrap_or_default())
                .clicked()
            {
                self.load_email_preview(PayrollEmailKind::Payslip);
            }
        });

        if let Some(preview) = &self.email_preview {
            ui.separator();
            ui.label(format!("From: {}", preview.from));
            ui.label(format!("To: {}", preview.to));
            ui.label(format!("CC: {}", preview.cc.as_deref().unwrap_or("None")));
            ui.label(format!("BCC: {}", preview.bcc.as_deref().unwrap_or("None")));
            ui.label(format!("Subject: {}", preview.subject));
            ui.label(format!("Attachment: {}", preview.attachment_path));
            for path in &preview.additional_attachment_paths {
                ui.label(format!("Attachment: {}", path.display()));
            }
            ui.label("Body:");
            ui.add_sized(
                [ui.available_width(), 140.0],
                egui::TextEdit::multiline(&mut preview.body.clone()).interactive(false),
            );
        }
    }

    fn load_email_preview(&mut self, kind: PayrollEmailKind) {
        let result = (|| -> Result<PayrollEmailPreview, Box<dyn std::error::Error>> {
            let personal_assistant_id = self
                .preview_personal_assistant_id
                .ok_or("Select a Personal Assistant to preview an email.")?;

            let assistant = self
                .email_assistants(kind)?
                .into_iter()
                .find(|assistant| assistant.id == personal_assistant_id)
                .ok_or("Selected Personal Assistant was not found.")?;

            let employer = self
                .application
                .employer_repository
                .get_all()?
                .into_iter()
                .next()
                .ok_or("No employer has been configured.")?;

            let employer_email = employer
                .email
                .as_deref()
                .map(str::trim)
                .filter(|email| !email.is_empty())
                .ok_or("Employer has no email address.")?;

            if matches!(kind, PayrollEmailKind::Payslip) {
                let schedule = self
                    .operational_payroll_period
                    .selected
                    .as_ref()
                    .map(|_| self.selected_operational_payroll_schedule())
                    .transpose()?;
                let bundle = self.unsent_payslip_documents(&assistant, schedule.as_ref())?;
                return crate::email_service::preview_payslip_email(
                    employer_email,
                    assistant.email.as_deref(),
                    &format!("{} {}", assistant.first_name, assistant.surname),
                    &bundle,
                    schedule.as_ref(),
                    &self.application.context.config.payroll.payslip_email_body,
                    self.additional_notes_by_personal_assistant
                        .get(&assistant.id)
                        .map(String::as_str),
                    employer.email_signature.as_deref(),
                );
            }

            let payroll_department_email = self
                .application
                .payroll_provider_repository
                .get()?
                .and_then(|provider| provider.payroll_department_email)
                .map(|email| email.trim().to_string())
                .filter(|email| !email.is_empty())
                .ok_or("Payroll Department has no email address.")?;

            let current_schedule = self.selected_operational_payroll_schedule()?;
            let personal_assistant_name = format!("{} {}", assistant.first_name, assistant.surname);
            let attachment_path = crate::payroll_snapshot_service::attachment_path(
                &self.application,
                assistant.id,
                &current_schedule,
            )?;
            verify_timesheet_candidate_for_attachment(
                &self.application,
                assistant.id,
                &current_schedule,
                &attachment_path,
            )?;
            self.application.preview_payroll_email(
                &payroll_department_email,
                employer_email,
                assistant.email.as_deref(),
                &personal_assistant_name,
                assistant.date_of_birth.as_deref(),
                assistant.national_insurance_number.as_deref(),
                &current_schedule,
                &attachment_path,
                &self.application.context.config.payroll.timesheet_email_body,
                &self.application.context.config.payroll.email_subject_format,
                self.additional_notes_by_personal_assistant
                    .get(&assistant.id)
                    .map(String::as_str),
                employer.email_signature.as_deref(),
            )
        })();

        match result {
            Ok(preview) => {
                self.email_preview = Some(preview);
                self.status_message = "Email preview generated. No email was sent.".to_string();
            }
            Err(error) => {
                self.email_preview = None;
                self.status_message = format!("Email preview failed: {}", error);
            }
        }
    }

    fn unsent_payslip_documents<'a>(
        &self,
        assistant: &crate::models::PersonalAssistant,
        schedule: impl Into<Option<&'a PayrollSchedule>>,
    ) -> Result<crate::payslip_delivery_service::PayslipEmailBundle, Box<dyn std::error::Error>>
    {
        let root =
            crate::paths::expand_path(&self.application.context.config.folders.payslip_folder);
        let name = format!("{} {}", assistant.first_name, assistant.surname);
        let schedule = schedule.into();
        let payslip = schedule
            .map(|s| -> Result<_, Box<dyn std::error::Error>> {
                Ok(crate::payroll_replacement::current_payslip(
                    &self
                        .application
                        .payroll_timesheet_email_repository
                        .connection,
                    assistant.id,
                    &s.payroll_year,
                    s.cycle_number,
                )?
                .map(|r| Ok(r.0))
                .unwrap_or_else(|| {
                    crate::payroll_file_naming::existing_payslip_path(&root, &name, s)
                })?)
            })
            .transpose()?;
        crate::payslip_delivery_service::select_payroll_documents(
            &self.application.payroll_timesheet_email_repository,
            assistant.id,
            schedule.zip(payslip.as_deref()).map(|(s, path)| {
                (
                    crate::payslip_delivery_service::PayslipDeliveryIdentity {
                        personal_assistant_id: assistant.id,
                        payroll_year: &s.payroll_year,
                        cycle_number: s.cycle_number,
                    },
                    path,
                )
            }),
        )
    }

    fn unknown_supplements(
        &self,
    ) -> Result<
        Vec<(String, crate::payroll_document_repository::PayrollDocument)>,
        Box<dyn std::error::Error>,
    > {
        let mut unknown = Vec::new();
        for pa in self.application.personal_assistant_repository.get_all()? {
            for doc in self
                .application
                .payroll_timesheet_email_repository
                .documents_for_pa(pa.id)?
            {
                if doc.history_state == "unknown"
                    && matches!(
                        doc.delivery_state,
                        crate::payroll_timesheet_email_repository::EmailDeliveryState::Unsent
                    )
                {
                    unknown.push((format!("{} {}", pa.first_name, pa.surname), doc));
                }
            }
        }
        Ok(unknown)
    }

    fn continue_after_reconciliation(&mut self) -> Result<(), Box<dyn std::error::Error>> {
        let batch = self
            .pending_email_batch
            .as_ref()
            .ok_or("No pending email batch")?;
        let schedule = self.validated_schedule_for_email_batch(batch)?;
        let choices = self.payslip_recipient_choices(schedule.as_ref())?;
        let current_ids: HashSet<_> = self.application.personal_assistant_repository.get_all()?
            .iter().filter(|pa| Self::current_email_pa(pa)).map(|pa| pa.id).collect();
        let batch = self.pending_email_batch.as_mut().unwrap();
        batch.selected_personal_assistant_ids = choices
            .iter()
            .filter(|c| c.available && current_ids.contains(&c.id))
            .map(|c| c.id)
            .collect();
        batch.choices = choices;
        batch.stage = EmailBatchNoteStage::ChooseAdditionalNote;
        Ok(())
    }

    fn draw_supplement_reconciliation(&mut self, ui: &mut egui::Ui) {
        let docs = match self.unknown_supplements() {
            Ok(docs) => docs,
            Err(error) => {
                self.status_message = error.to_string();
                self.clear_pending_email_batch();
                return;
            }
        };
        let mut decision = None;
        let mut proceed = false;
        let mut cancel = false;
        egui::Window::new("Review supplement delivery history").collapsible(false).show(ui.ctx(), |ui| {
            ui.label("Unknown history does not mean unsent. Confirm each document's history before it can be emailed. Decisions are saved immediately; no email is sent here.");
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                for (name, doc) in &docs {
                    ui.push_id(doc.id, |ui| {
                        ui.label(format!("{} — {} — {}", name, doc.document_type.to_uppercase(), doc.document_year.as_deref().unwrap_or("Year unspecified")));
                        ui.label(doc.path.file_name().unwrap_or_default().to_string_lossy());
                        ui.horizontal(|ui| {
                            if ui.button("Already delivered externally").clicked() { decision = Some((doc.id, false)); }
                            if ui.button("Needs sending").clicked() { decision = Some((doc.id, true)); }
                        });
                        ui.separator();
                    });
                }
            });
            if docs.is_empty() { ui.label("All supplement histories have been reviewed."); }
            ui.label("Unresolved supplements will be excluded. Ordinary payslips can still be sent. Cancel stops this email batch; saved history decisions remain.");
            proceed = ui.button("Continue to additional notes").clicked();
            cancel = ui.button("Cancel").clicked();
        });
        if let Some((id, needs_sending)) = decision {
            match self
                .application
                .payroll_timesheet_email_repository
                .reconcile_document(id, needs_sending)
            {
                Ok(true) => {
                    self.status_message = "Supplement history decision saved. No email sent.".into()
                }
                Ok(false) => {
                    self.status_message = "Document history changed; reload and review it.".into()
                }
                Err(error) => self.status_message = format!("Could not save history: {error}"),
            }
        }
        if cancel {
            self.clear_pending_email_batch();
        } else if proceed {
            if let Err(error) = self.continue_after_reconciliation() {
                self.status_message = error.to_string();
                self.clear_pending_email_batch();
            }
        }
    }

    fn payslip_recipient_choices(
        &self,
        schedule: Option<&PayrollSchedule>,
    ) -> Result<Vec<ProductionChoice>, Box<dyn std::error::Error>> {
        self.payslip_email_assistants()?
            .into_iter()
            .map(|pa| {
                let (available, detail) =
                    match crate::email_service::validate_pa_email(pa.email.as_deref())
                        .and_then(|_| self.unsent_payslip_documents(&pa, schedule))
                    {
                        Ok(bundle) if !bundle.paths.is_empty() => (
                            true,
                            format!(
                                "{} · {} attachment(s): {} · Subject: {}",
                                pa.email.as_deref().unwrap_or("Missing PA email address"),
                                bundle.paths.len(),
                                bundle.email_types.join(" + ").to_uppercase(),
                                crate::email_service::payslip_subject(&bundle, schedule)?.replace(
                                    "{Personal Assistant Name}",
                                    &format!("{} {}", pa.first_name, pa.surname)
                                )
                            ),
                        ),
                        Ok(_) => (false, "No unsent documents available".into()),
                        Err(error) => (false, format!("Unavailable: {error}")),
                    };
                Ok(ProductionChoice {
                    id: pa.id,
                    automatic: pa.is_currently_active(),
                    name: format!("{} {}", pa.first_name, pa.surname),
                    available,
                    detail: if pa.is_currently_active() { detail } else { format!("Retained/final documents — select individually. {detail}") },
                    intent: None,
                })
            })
            .collect()
    }

    fn dispatch_payslip_selection(
        &self,
        batch: &PendingEmailBatch,
    ) -> Result<usize, Box<dyn std::error::Error>> {
        crate::email_send_policy::validate_batch(batch.selected_personal_assistant_ids.len(),batch.volume_acknowledged)?;
        if !matches!(batch.kind, PayrollEmailKind::Payslip)
            || batch.stage != EmailBatchNoteStage::ConfirmDispatch
        {
            return Err("Confirm the selected payslip recipients before sending.".into());
        }
        if batch
            .selected_personal_assistant_ids
            .iter()
            .any(|id| !batch.choices.iter().any(|c| c.id == *id && c.available))
        {
            return Err("Recipient selection is unavailable; start a new email batch.".into());
        }
        let schedule = self.validated_schedule_for_email_batch(batch)?;
        self.validate_email_confirmation(batch)?;
        self.email_payslips(schedule.as_ref(), &batch.selected_personal_assistant_ids, batch)
    }

    fn email_payslips(
        &self,
        schedule: Option<&PayrollSchedule>,
        selected_ids: &[i64],
        batch: &PendingEmailBatch,
    ) -> Result<usize, Box<dyn std::error::Error>> {
        if selected_ids.is_empty() {
            return Err("Select at least one Personal Assistant.".into());
        }
        if selected_ids.iter().collect::<HashSet<_>>().len() != selected_ids.len() {
            return Err("Duplicate recipient selection.".into());
        }
        let required_assistants = if schedule.is_some() {
            self.selected_period_assistants()?
        } else {
            Vec::new()
        };
        let assistants: Vec<_> = self
            .payslip_email_assistants()?
            .into_iter()
            .filter(|pa| selected_ids.contains(&pa.id))
            .collect();
        if assistants.len() != selected_ids.len() {
            return Err(
                "Selected recipients are no longer eligible; start a new email batch.".into(),
            );
        }

        let mut sent = 0usize;
        let mut errors = Vec::new();

        for assistant in &assistants {
            let approved = batch
                .approved_bundles
                .get(&assistant.id)
                .ok_or("Missing final attachment approval")?;
            let mut db = crate::payroll_evidence::open(&self.application)?;
            let outcome = crate::payroll_delivery::dispatch(
                &mut db,
                assistant.id,
                schedule.map(
                    |s| crate::payslip_delivery_service::PayslipDeliveryIdentity {
                        personal_assistant_id: assistant.id,
                        payroll_year: &s.payroll_year,
                        cycle_number: s.cycle_number,
                    },
                ),
                approved,
                |_| {
                    let current_schedule = self.validated_schedule_for_email_batch(batch)?;
                    let fresh = crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(self.application.repository.connection(), assistant.id)?;
                    self.verify_recipient_employment(&fresh, batch)?;
                    self.payslip_approval(assistant.id, current_schedule.as_ref())
                },
                |p, bytes, message_id| {
                    let message =
                        crate::email_service::prepare_bundle_message(p, bytes, message_id)
                            .map_err(|e| {
                                crate::email_service::ProductionSendError::NotSent(e.to_string())
                            })?;
                    crate::email_service::send_prepared_timesheet(
                        &self.application.context.config.email,
                        &message,
                    )
                },
            );
            match outcome {
                Ok(()) => sent += 1,
                Err(e) => errors.push(format!(
                    "{} {}: {e}",
                    assistant.first_name, assistant.surname
                )),
            }
        }

        if let Some(schedule) = schedule {
            let required = required_assistants
                .iter()
                .map(
                    |assistant| crate::payslip_delivery_service::PayslipDeliveryIdentity {
                        personal_assistant_id: assistant.id,
                        payroll_year: &schedule.payroll_year,
                        cycle_number: schedule.cycle_number,
                    },
                )
                .collect::<Vec<_>>();
            if !required.is_empty() {
                crate::payslip_delivery_service::mark_schedule_sent_if_complete(
                    &self.application.payroll_timesheet_email_repository,
                    &self.application.payroll_schedule_repository,
                    schedule.id,
                    &required,
                )?;
            }
        }
        if !errors.is_empty() {
            return Err(format!(
                "{sent} PA bundle(s) accepted; remaining failures: {}",
                errors.join("; ")
            )
            .into());
        }
        Ok(sent)
    }
    fn timesheet_preview(
        &self,
        schedule: &PayrollSchedule,
        assistant: &crate::models::PersonalAssistant,
    ) -> Result<crate::email_service::PayrollEmailPreview, Box<dyn std::error::Error>> {
        let employer = self
            .application
            .employer_repository
            .get_all()?
            .into_iter()
            .next()
            .ok_or("No employer configured")?;
        let provider = self
            .application
            .payroll_provider_repository
            .get()?
            .ok_or("No payroll provider configured")?;
        let path = crate::payroll_snapshot_service::attachment_path(
            &self.application,
            assistant.id,
            schedule,
        )?;
        self.application.preview_payroll_email(
            provider
                .payroll_department_email
                .as_deref()
                .ok_or("No payroll email")?,
            employer.email.as_deref().ok_or("No employer email")?,
            assistant.email.as_deref(),
            &format!("{} {}", assistant.first_name, assistant.surname),
            assistant.date_of_birth.as_deref(),
            assistant.national_insurance_number.as_deref(),
            schedule,
            &path,
            &self.application.context.config.payroll.timesheet_email_body,
            &self.application.context.config.payroll.email_subject_format,
            self.additional_notes_by_personal_assistant
                .get(&assistant.id)
                .map(String::as_str),
            employer.email_signature.as_deref(),
        )
    }

    fn email_settings_digest(&self) -> Result<String, Box<dyn std::error::Error>> {
        let config = &self.application.context.config;
        let path = self
            .application
            .context
            .environment
            .data_dir
            .join("config.toml");
        let disk = match std::fs::read(path) {
            Ok(bytes) => crate::payroll_delivery::digest(&bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "absent".into(),
            Err(e) => return Err(e.into()),
        };
        Ok(crate::payroll_delivery::digest(
            format!("{}:{disk}:{:016x}", toml::to_string(config)?, crate::smtp_credentials::runtime_change_tag(&config.email)).as_bytes(),
        ))
    }

    fn payslip_approval(
        &self,
        id: i64,
        schedule: Option<&PayrollSchedule>,
    ) -> Result<crate::payroll_delivery::Approval, Box<dyn std::error::Error>> {
        let assistant =
            crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(
                &self
                    .application
                    .payroll_timesheet_email_repository
                    .connection,
                id,
            )?;
        if !self
            .payslip_email_assistants()?
            .iter()
            .any(|pa| pa.id == id)
        {
            return Err("PA is no longer eligible".into());
        }
        let employer = self
            .application
            .employer_repository
            .get_all()?
            .into_iter()
            .next()
            .ok_or("Employer missing")?;
        let bundle = self.unsent_payslip_documents(&assistant, schedule)?;
        let preview = crate::email_service::preview_payslip_email(
            employer.email.as_deref().ok_or("Employer email missing")?,
            assistant.email.as_deref(),
            &format!("{} {}", assistant.first_name, assistant.surname),
            &bundle,
            schedule,
            &self.application.context.config.payroll.payslip_email_body,
            self.additional_notes_by_personal_assistant
                .get(&id)
                .map(String::as_str),
            employer.email_signature.as_deref(),
        )?;
        let approval = crate::payroll_delivery::Approval::capture(
            bundle,
            preview,
            crate::payroll_delivery::digest(format!("{}:{}", self.email_settings_digest()?, assistant.employment_identity()).as_bytes()),
        )?;
        self.verify_attachment_approval(&approval)?;
        Ok(approval)
    }

    fn verify_attachment_approval(&self, approval: &crate::payroll_delivery::Approval) -> Result<(),Box<dyn std::error::Error>> {
        // Bind bytes to registered hashes, including files changed during capture.
        if approval
            .bundle
            .ordinary_attachment
            .as_ref()
            .is_some_and(|(_, hash)| approval.digests.first() != Some(hash))
        {
            return Err("Payslip bytes changed during approval".into());
        }
        let mut documents = approval.bundle.document_ids.iter();
        for (index, (kind, _)) in approval.bundle.attachment_identity.iter().enumerate() {
            if *kind != "payslip" {
                let document = documents.next().ok_or("Missing document identity")?;
                let hash: String = self
                    .application
                    .payroll_timesheet_email_repository
                    .connection
                    .query_row(
                        "SELECT sha256 FROM imported_payroll_documents WHERE id=?1",
                        [document],
                        |r| r.get(0),
                    )?;
                if hash != approval.digests[index] {
                    return Err("Registered attachment bytes changed during approval".into());
                }
            }
        }
        for (index, path) in approval.bundle.paths.iter().enumerate() {
            if crate::payroll_document_repository::file_digest(path)? != approval.digests[index] {
                return Err("Attachment changed during approval".into());
            }
        }
        Ok(())
    }

    fn capture_email_confirmation(
        &self,
        batch: &mut PendingEmailBatch,
    ) -> Result<(), Box<dyn std::error::Error>> {
        batch.approved_settings = self.email_settings_digest()?;
        if matches!(batch.kind, PayrollEmailKind::Payslip) {
            let schedule = self.validated_schedule_for_email_batch(batch)?;
            for id in &batch.selected_personal_assistant_ids {
                let pa = crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(self.application.repository.connection(), *id)?;
                self.verify_recipient_employment(&pa, batch)?;
                let approval = self.payslip_approval(*id, schedule.as_ref())?;
                batch.approved.insert(*id, approval.preview.clone());
                batch.approved_bundles.insert(*id, approval);
            }
            batch.approved_selection = batch.selected_personal_assistant_ids.clone();
            return Ok(());
        }
        let schedule = self
            .validated_schedule_for_email_batch(batch)?
            .ok_or("Timesheet period required")?;
        let holiday_start = crate::date_utils::parse_legacy(&schedule.first_week_commencing)?;
        batch.approved_holidays =
            Some(crate::public_holidays::for_application(&self.application, holiday_start).binding);
        let db = crate::payroll_evidence::open(&self.application)?;
        let mut approved = std::collections::HashMap::new();
        for id in &batch.selected_personal_assistant_ids {
            let choice = batch
                .choices
                .iter()
                .find(|c| c.id == *id)
                .ok_or("Selection missing")?;
            let intent = choice
                .intent
                .as_ref()
                .ok_or("No approved generated document")?;
            let current = crate::timesheet_delivery::capture(&db, intent.record)?;
            if current.document != intent.document
                || current.digest != intent.digest
                || current.resend != intent.resend
                || current.path != intent.path
            {
                return Err("Document changed; cancel and start a new selection".into());
            }
            crate::timesheet_delivery::bytes(&db, intent)?;
            let pa =
                crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(
                    &db, *id,
                )?;
            self.verify_recipient_employment(&pa, batch)?;
            approved.insert(*id, self.timesheet_preview(&schedule, &pa)?);
        }
        batch.approved = approved;
        batch.approved_selection = batch.selected_personal_assistant_ids.clone();
        batch.resend_acknowledged = false;
        Ok(())
    }

    fn validate_email_confirmation(
        &self,
        batch: &PendingEmailBatch,
    ) -> Result<(), Box<dyn std::error::Error>> {
        if batch.approved_selection != batch.selected_personal_assistant_ids {
            return Err("Recipient selection changed".into());
        }
        if self.email_settings_digest()? != batch.approved_settings {
            return Err("Email settings changed; approve a fresh selection".into());
        }
        if matches!(batch.kind, PayrollEmailKind::Payslip) {
            let schedule = self.validated_schedule_for_email_batch(batch)?;
            for id in &batch.selected_personal_assistant_ids {
                let pa = crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(self.application.repository.connection(), *id)?;
                self.verify_recipient_employment(&pa, batch)?;
                batch
                    .approved_bundles
                    .get(id)
                    .ok_or("No attachment approval")?
                    .verify(&self.payslip_approval(*id, schedule.as_ref())?)?;
            }
            return Ok(());
        }
        if batch.approved_selection != batch.selected_personal_assistant_ids {
            return Err("Recipient selection changed".into());
        }
        let schedule = self
            .validated_schedule_for_email_batch(batch)?
            .ok_or("Period missing")?;
        crate::public_holidays::verify(
            &self.application,
            crate::date_utils::parse_legacy(&schedule.first_week_commencing)?,
            batch
                .approved_holidays
                .as_ref()
                .ok_or("Holiday calendar approval missing")?,
        )?;
        let db = crate::payroll_evidence::open(&self.application)?;
        for id in &batch.selected_personal_assistant_ids {
            let intent = batch
                .choices
                .iter()
                .find(|c| c.id == *id)
                .and_then(|c| c.intent.as_ref())
                .ok_or("Document missing")?;
            let current = crate::timesheet_delivery::capture(&db, intent.record)?;
            if current.document != intent.document
                || current.digest != intent.digest
                || current.path != intent.path
                || current.resend != intent.resend
            {
                return Err("Captured document or send classification changed".into());
            }
            crate::timesheet_delivery::bytes(&db, intent)?;
            let pa =
                crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(
                    &db, *id,
                )?;
            self.verify_recipient_employment(&pa, batch)?;
            if batch.approved.get(id) != Some(&self.timesheet_preview(&schedule, &pa)?) {
                return Err("Email contents or actual recipients changed".into());
            }
        }
        Ok(())
    }
    fn email_timesheet_intent(
        &self,
        schedule: &PayrollSchedule,
        assistant: &crate::models::PersonalAssistant,
        batch: &PendingEmailBatch,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        self.verify_recipient_employment(assistant, batch)?;
        let intent = batch
            .choices
            .iter()
            .find(|c| c.id == assistant.id)
            .and_then(|c| c.intent.as_ref())
            .ok_or("Approved document missing")?;
        let approved = batch
            .approved
            .get(&assistant.id)
            .ok_or("Email not confirmed")?;
        if self.timesheet_preview(schedule, assistant)? != *approved {
            return Err("Email recipients or contents changed; review a new selection".into());
        }
        let db = crate::payroll_evidence::open(&self.application)?;
        let bytes = crate::timesheet_delivery::bytes(&db, intent)?;
        let message_id = format!("<{}@direct-payment-timesheets.local>", intent.intent_id);
        let recipients = format!(
            "To: {}; CC: {}; BCC: {}",
            approved.to,
            approved.cc.as_deref().unwrap_or(""),
            approved.bcc.as_deref().unwrap_or("")
        );
        crate::timesheet_delivery::execute(
            &db,
            intent,
            &recipients,
            &message_id,
            &bytes,
            |locked| {
                if !intent.resend {
                    let record = self.application.payroll_timesheet_repository
                        .get_for_cycle_and_pa(&schedule.payroll_year, schedule.cycle_number, assistant.id)?
                        .filter(|record| record.id == intent.record)
                        .ok_or("Payroll record changed during claim")?;
                    crate::payroll_evidence::reconciliation::verify_receiving_allocations(
                        &self.application, locked, &record,
                    )?;
                }
                if self.email_settings_digest()? != batch.approved_settings {
                    return Err("Email settings changed during claim".into());
                }
                crate::public_holidays::verify(
                    &self.application,
                    crate::date_utils::parse_legacy(&schedule.first_week_commencing)?,
                    batch
                        .approved_holidays
                        .as_ref()
                        .ok_or("Holiday calendar approval missing")?,
                )?;
                let fresh=crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(locked,assistant.id)?;
                self.verify_recipient_employment(&fresh, batch)?;
                let current_schedule = self
                    .validated_schedule_for_email_batch(batch)?
                    .ok_or("Period missing")?;
                if self.timesheet_preview(&current_schedule, &fresh)? != *approved {
                    return Err(
                        "Recipients or email contents changed during claim; review a new selection"
                            .into(),
                    );
                }
                Ok(())
            },
            || {
                let message =
                    crate::email_service::prepare_timesheet_message(approved, &bytes, &message_id)
                        .map_err(|e| {
                            crate::email_service::ProductionSendError::NotSent(e.to_string())
                        })?;
                crate::email_service::send_prepared_timesheet(
                    &self.application.context.config.email,
                    &message,
                )
            },
        )
    }

    fn draw_timesheet_email_status(&mut self, ui: &mut egui::Ui) {
        self.draw_delivery_attempt_history(ui);
        ui.separator();
        ui.heading("Timesheet Email Status");

        let current_schedule = match self.selected_operational_payroll_schedule() {
            Ok(schedule) => schedule,
            Err(error) => {
                ui.label(format!(
                    "Unable to load the selected payroll period: {}",
                    error
                ));
                return;
            }
        };
        let payroll_year = current_schedule.payroll_year.clone();

        let assistants = match self.email_assistants(PayrollEmailKind::Timesheet) {
            Ok(assistants) => assistants,
            Err(error) => {
                ui.label(format!("Unable to load Personal Assistants: {}", error));
                return;
            }
        };

        egui::Grid::new("timesheet_email_status")
            .num_columns(3)
            .striped(true)
            .show(ui, |ui| {
                ui.label("Personal Assistant");
                ui.label("Status");
                ui.label("Submission acceptance");
                ui.end_row();

                for assistant in &assistants {
                    let name = format!("{} {}", assistant.first_name, assistant.surname);

                    let status = self
                        .application
                        .payroll_timesheet_email_repository
                        .get_for_pa_and_cycle(
                            assistant.id,
                            &payroll_year,
                            current_schedule.cycle_number,
                            "timesheet",
                        );

                    let current=(||->Result<(bool,Option<crate::payroll_worked_item_repository::SnapshotMetadata>),Box<dyn std::error::Error>> {
                        let record=self.application.payroll_timesheet_repository.get_for_cycle_and_pa(&payroll_year,current_schedule.cycle_number,assistant.id)?;
                        match record {Some(record)=>Ok((crate::timesheet_delivery::blocked(&self.application.payroll_worked_item_repository.connection,record.id)?,self.application.payroll_worked_item_repository.snapshot_metadata(record.id)?)),None=>Ok((false,None))}
                    })();
                    match current {
                        Err(error)=>{ui.label(&name);ui.label("Status unavailable");ui.label(error.to_string());ui.end_row();continue;}
                        Ok((blocked,metadata))=>{
                            let legacy_uncertain=status.as_ref().ok().and_then(|s|s.as_ref()).and_then(|s|s.sent_at.as_deref()).is_some_and(|s|s.starts_with("indeterminate:"));
                            if blocked || legacy_uncertain || metadata.as_ref().is_some_and(|m|m.state==SnapshotState::Indeterminate) {
                                ui.label(&name);ui.colored_label(ui.visuals().warn_fg_color,"Delivery uncertain — review required");ui.label("See attempt history");ui.end_row();continue;
                            }
                            if metadata.as_ref().is_some_and(|m|m.state==SnapshotState::Candidate) {
                                ui.label(&name);ui.label("Current PDF not sent");
                                ui.label(status.as_ref().ok().and_then(|s|s.as_ref()).and_then(|s|s.sent_at.as_deref()).map(|s|format!("Earlier version: {}",display_email_status_time(s))).unwrap_or_default());
                                ui.end_row();continue;
                            }
                        }
                    }
                    match status {
                        Ok(Some(status)) if status.sent_at.is_some() => {
                            let sent_at = status.sent_at.unwrap();

                            let display_time = chrono::DateTime::parse_from_rfc3339(&sent_at)
                                .map(|date_time| {
                                    date_time
                                        .with_timezone(&chrono::Local)
                                        .format("%d %b %Y %H:%M")
                                        .to_string()
                                })
                                .unwrap_or(sent_at);

                            ui.label(name);
                            ui.label("Accepted by SMTP");
                            ui.label(display_time);
                        }

                        Ok(_) => {
                            ui.label(name);
                            ui.label("Not sent");
                            ui.label("");
                        }

                        Err(error) => {
                            ui.label(name);
                            ui.label("Error");
                            ui.label(format!("{}", error));
                        }
                    }

                    ui.end_row();
                }
            });

        ui.separator();
        ui.heading("Payslip Delivery Status");
        let payslip_assistants = match self.payslip_assistants(false) {
            Ok(assistants) => assistants,
            Err(error) => {
                ui.label(format!("Unable to load payslip recipients: {error}"));
                return;
            }
        };
        egui::Grid::new("payslip_email_status")
            .num_columns(3)
            .striped(true)
            .show(ui, |ui| {
                ui.label("Personal Assistant");
                ui.label("Status");
                ui.label("Recorded");
                ui.end_row();

                for assistant in payslip_assistants {
                    let name = format!("{} {}", assistant.first_name, assistant.surname);
                    let status = self
                        .application
                        .payroll_timesheet_email_repository
                        .get_for_pa_and_cycle(
                            assistant.id,
                            &payroll_year,
                            current_schedule.cycle_number,
                            "payslip",
                        );
                    ui.label(name);
                    match status {
                        Ok(Some(status)) => match status.delivery_state {
                            crate::payroll_timesheet_email_repository::EmailDeliveryState::Sent {
                                sent_at,
                            } => {
                                ui.label("Sent");
                                ui.label(display_email_status_time(&sent_at));
                            }
                            crate::payroll_timesheet_email_repository::EmailDeliveryState::Indeterminate {
                                attempted_at,
                            } => {
                                ui.colored_label(
                                    ui.visuals().warn_fg_color,
                                    "Delivery uncertain — do not resend",
                                );
                                ui.label(display_email_status_time(&attempted_at));
                            }
                            crate::payroll_timesheet_email_repository::EmailDeliveryState::Unsent => {
                                ui.label("Not sent");
                                ui.label("");
                            }
                        },
                        Ok(None) => {
                            ui.label("Not sent");
                            ui.label("");
                        }
                        Err(error) => {
                            ui.label("Error");
                            ui.label(error.to_string());
                        }
                    }
                    ui.end_row();
                }
            });
    }

    // Provider domains in these tests intentionally exercise SMTP/OAuth provider handling.
// All fictional-test-only-identity-* local parts are invented fixtures, never real accounts.
#[cfg(test)]
    fn generate_payroll_timesheet(
        &self,
        schedule: &PayrollSchedule,
        assistant: &crate::models::PersonalAssistant,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        self.generate_payroll_timesheet_with_unsigned(schedule, assistant, &HashSet::new())
    }

    #[cfg(test)]
    fn generate_payroll_timesheet_with_unsigned(
        &self,
        current_schedule: &PayrollSchedule,
        assistant: &crate::models::PersonalAssistant,
        unsigned: &HashSet<crate::signature::Owner>,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let start = crate::date_utils::parse_legacy(&current_schedule.first_week_commencing)?;
        let binding = crate::public_holidays::for_application(&self.application, start).binding;
        self.generate_payroll_timesheet_calendar(current_schedule, assistant, unsigned, &binding)
    }

    fn generate_payroll_timesheet_calendar(
        &self,
        current_schedule: &PayrollSchedule,
        assistant: &crate::models::PersonalAssistant,
        unsigned: &HashSet<crate::signature::Owner>,
        binding: &crate::public_holidays::CalendarBinding,
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let generation_db = crate::payroll_evidence::open(&self.application)?;
        let _generation_lock = crate::timesheet_delivery::production_lock(&generation_db)?;
        crate::public_holidays::verify(
            &self.application,
            crate::date_utils::parse_legacy(&current_schedule.first_week_commencing)?,
            binding,
        )?;
        // Signature drawing saves immediately; never use a cached PA signature.
        let fresh_assistant =
            crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(
                &generation_db,
                assistant.id,
            )?;
        let assistant = &fresh_assistant;

        let employers = self.application.employer_repository.get_all()?;

        let employer = employers
            .into_iter()
            .next()
            .ok_or("No employer has been configured.")?;

        let payroll_year = current_schedule.payroll_year.clone();
        let previous_schedule = self
            .application
            .payroll_schedule_repository
            .resolve_previous(&current_schedule)?;

        let first_week = parse_date_checked(&current_schedule.first_week_commencing)
            .ok_or("Invalid first week commencing date in payroll schedule.")?;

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

        let output_dir =
            crate::paths::expand_path(&self.application.context.config.folders.pdf_output);

        let personal_assistant_name = format!("{} {}", assistant.first_name, assistant.surname);

        let payroll_timesheet = self
            .application
            .payroll_timesheet_repository
            .get_for_cycle_and_pa(&payroll_year, current_schedule.cycle_number, assistant.id)?
            .ok_or_else(|| {
                format!(
                    "No Payroll Timesheet Preparation record exists for {}.",
                    personal_assistant_name
                )
            })?;

        crate::payroll_evidence::lifecycle::ensure_generatable(
            &*crate::payroll_evidence::open(&self.application)?,
            payroll_timesheet.id,
        )?;
        let payroll_weeks = self
            .application
            .payroll_timesheet_repository
            .get_weeks(payroll_timesheet.id)?;

        if payroll_weeks.len() != 4 {
            return Err(format!(
                "Expected 4 payroll weeks for {}, found {}.",
                personal_assistant_name,
                payroll_weeks.len()
            )
            .into());
        }

        let previous_record = if let Some(previous_schedule) = &previous_schedule {
            self.application
                .payroll_timesheet_repository
                .get_for_cycle_and_pa(
                    &previous_schedule.payroll_year,
                    previous_schedule.cycle_number,
                    assistant.id,
                )?
        } else {
            None
        };
        let historical_backfill = self
            .application
            .payroll_worked_item_repository
            .get_manual_adjustments(payroll_timesheet.id)?
            .iter()
            .any(|adjustment| {
                crate::historical_adjustment_compatibility::is_historical_adjustment_reason(
                    adjustment.reason.as_deref(),
                )
            });
        let previous_context = if let Some(previous_record) = &previous_record {
            let previous_weeks = self
                .application
                .payroll_timesheet_repository
                .get_weeks(previous_record.id)?;
            previous_weeks.get(2).and_then(|week| {
                parse_date_checked(&week.week_commencing).map(|week_three_start| {
                    crate::pay_rate_allocation::PreviousCycleContext {
                        payroll_timesheet_id: previous_record.id,
                        week_three_start,
                        legacy_adjustment_minutes: payroll_timesheet
                            .previous_cycle_hours
                            .map(|hours| (hours * 60.0).round() as i64)
                            .unwrap_or(0),
                    }
                })
            })
        } else if historical_backfill && payroll_timesheet.previous_cycle_hours.is_some() {
            Some(crate::pay_rate_allocation::PreviousCycleContext {
                payroll_timesheet_id: payroll_timesheet.id,
                week_three_start: week_dates[0],
                legacy_adjustment_minutes: payroll_timesheet
                    .previous_cycle_hours
                    .map(|hours| (hours * 60.0).round() as i64)
                    .unwrap_or(0),
            })
        } else {
            None
        };
        let reconciled = crate::payroll_evidence::reconciliation::calculate_for_generation(
            &self.application,
            &payroll_timesheet,
            &week_dates,
            previous_context.as_ref(),
        )
        .map_err(|error| {
            format!("Cannot generate payroll timesheet for {personal_assistant_name}: {error}")
        })?;

        let contracted_for_week = |week_date| -> rusqlite::Result<String> {
            Ok(self
                .application
                .contracted_hours_repository
                .get_for_personal_assistant_as_of(assistant.id, week_date)?
                .map(|hours| hours.summary_value().to_string())
                .unwrap_or_else(|| "Unavailable".to_string()))
        };
        let contracted_hours_by_week = [
            contracted_for_week(week_dates[0])?,
            contracted_for_week(week_dates[1])?,
            contracted_for_week(week_dates[2])?,
            contracted_for_week(week_dates[3])?,
        ];
        let contracted_weekly_hours = crate::pdf_generator::contracted_hours_summary(
            &contracted_hours_by_week,
            &week_date_strings,
        );

        let hours_worked: [String; 4] = std::array::from_fn(|index| {
            crate::pay_rate_allocation::format_total_minutes(reconciled.week_totals_minutes[index])
        });

        let annual_leave_hours = [
            format_pdf_hours(payroll_weeks[0].annual_leave_hours),
            format_pdf_hours(payroll_weeks[1].annual_leave_hours),
            format_pdf_hours(payroll_weeks[2].annual_leave_hours),
            format_pdf_hours(payroll_weeks[3].annual_leave_hours),
        ];

        let sickness_periods = crate::sickness_service::projection(
            &crate::sickness_service::evidence(&generation_db, payroll_timesheet.id)?,
            &week_dates,
        )?;
        let sickness_correction_note =
            crate::sickness_service::correction_note(&generation_db, payroll_timesheet.id)?;

        let public_holidays = self
            .application
            .payroll_timesheet_repository
            .get_public_holidays(payroll_timesheet.id)?;

        validate_public_holidays_for_generation(
            &payroll_weeks,
            &public_holidays,
            snapshot_state_for_generation(
                &self.application.payroll_worked_item_repository,
                payroll_timesheet.id,
            )?,
        )?;
        let public_holiday_entries = std::array::from_fn(|index| {
            public_holidays
                .iter()
                .filter(|holiday| holiday.week_number == (index + 1) as i64 && holiday.hours > 0.0)
                .map(|holiday| PublicHolidayPdfEntry {
                    hours: format_pdf_hours(holiday.hours),
                    date: holiday.holiday_date.clone(),
                })
                .collect::<Vec<_>>()
        });

        let travel_miles = [
            format_pdf_hours(payroll_weeks[0].travel_miles),
            format_pdf_hours(payroll_weeks[1].travel_miles),
            format_pdf_hours(payroll_weeks[2].travel_miles),
            format_pdf_hours(payroll_weeks[3].travel_miles),
        ];

        let previous_cycle_hours = (reconciled.previous_cycle_minutes != 0).then(|| {
            crate::pay_rate_allocation::format_total_minutes(reconciled.previous_cycle_minutes)
        });

        let employer_signature_path = crate::signature::checked_path(
            employer.employer_signature.as_deref(),
            unsigned.contains(&crate::signature::Owner::Employer(employer.id)),
        )?;
        let pa_signature_path = crate::signature::checked_path(
            assistant.signature.as_deref(),
            unsigned.contains(&crate::signature::Owner::Pa(assistant.id)),
        )?;

        let historical_public_holidays =
            crate::payroll_evidence::reconciliation::public_holiday_applications(
                &generation_db, payroll_timesheet.id,
            )?;

        let data = TimesheetPdfData {
            payroll_department_notes: &payroll_timesheet.payroll_department_notes,
            sickness_correction_note: sickness_correction_note.as_deref(),
            schedule: &current_schedule,
            employer_name: &employer.name,

            personal_assistant_name: &personal_assistant_name,

            national_insurance_number: assistant.national_insurance_number.as_deref().unwrap_or(""),

            contracted_weekly_hours: &contracted_weekly_hours,

            week_commencing_dates: [
                &week_date_strings[0],
                &week_date_strings[1],
                &week_date_strings[2],
                &week_date_strings[3],
            ],

            hours_worked: [
                &hours_worked[0],
                &hours_worked[1],
                &hours_worked[2],
                &hours_worked[3],
            ],

            annual_leave_hours: [
                &annual_leave_hours[0],
                &annual_leave_hours[1],
                &annual_leave_hours[2],
                &annual_leave_hours[3],
            ],

            sickness_periods,

            public_holidays: public_holiday_entries,

            travel_miles: [
                &travel_miles[0],
                &travel_miles[1],
                &travel_miles[2],
                &travel_miles[3],
            ],

            previous_cycle_hours: previous_cycle_hours.as_deref(),
            historical_public_holidays: &historical_public_holidays,

            employer_signature_path: employer_signature_path.as_deref(),

            pa_signature_path: pa_signature_path.as_deref(),
        };

        let captured_at = chrono::Local::now().to_rfc3339();
        let mut final_pdf_path = PdfGenerator::output_path(&output_dir, &data)?;
        if let Some(correction) =
            crate::sickness_service::correction(&generation_db, payroll_timesheet.id)?
        {
            let stem = final_pdf_path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy();
            final_pdf_path = final_pdf_path
                .with_file_name(format!("{stem}_Sickness-Correction-{correction}.pdf"));
        }
        let week_ids = [
            payroll_weeks[0].id,
            payroll_weeks[1].id,
            payroll_weeks[2].id,
            payroll_weeks[3].id,
        ];
        crate::public_holidays::verify(&self.application, first_week, binding)?;
        crate::payroll_snapshot_service::publish_candidate_locked(
            &self.application.payroll_worked_item_repository,
            crate::payroll_snapshot_service::CandidatePublication {
                payroll_timesheet_id: payroll_timesheet.id,
                items: &reconciled.snapshot_items,
                final_pdf_path: &final_pdf_path,
                generated_at: &captured_at,
                previous_cycle_minutes: reconciled.previous_cycle_minutes,
                week_ids: &week_ids,
                week_totals_minutes: &reconciled.week_totals_minutes,
            },
            |temporary_path| {
                PdfGenerator::generate_to_path(
                    temporary_path,
                    &data,
                    &self.application.context.config.pdf,
                    &self.application.context.config.payroll,
                )
            },
        )?;

        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OperationalPeriodTiming {
    Historical,
    Current,
    Future,
}

fn operational_period_key(schedule: &PayrollSchedule) -> OperationalPayrollPeriodKey {
    OperationalPayrollPeriodKey {
        payroll_year: schedule.payroll_year.clone(),
        cycle_number: schedule.cycle_number,
    }
}

fn capture_operational_payroll_period(
    schedule: &PayrollSchedule,
) -> CapturedOperationalPayrollPeriod {
    CapturedOperationalPayrollPeriod {
        key: operational_period_key(schedule),
        first_week_commencing: schedule.first_week_commencing.clone(),
        pay_date: schedule.pay_date.clone(),
        display_label: payroll_schedule_label(schedule),
    }
}

fn captured_operational_period_timing(
    captured: &CapturedOperationalPayrollPeriod,
    today: chrono::NaiveDate,
) -> Option<OperationalPeriodTiming> {
    let first_week = parse_date_checked(&captured.first_week_commencing)?;
    if today < first_week {
        Some(OperationalPeriodTiming::Future)
    } else if today > first_week + chrono::Duration::days(27) {
        Some(OperationalPeriodTiming::Historical)
    } else {
        Some(OperationalPeriodTiming::Current)
    }
}

fn validate_captured_email_batch_period(
    captured: &CapturedOperationalPayrollPeriod,
    captured_revision: u64,
    operational_state: &OperationalPayrollPeriodState,
    stored_schedule: Option<&PayrollSchedule>,
) -> Result<(), Box<dyn std::error::Error>> {
    if operational_state.revision != captured_revision
        || operational_state.selected.as_ref() != Some(&captured.key)
    {
        return Err("The operational payroll period selection changed after this payroll operation began. Cancel this operation and start it again for the intended payroll period.".into());
    }

    let stored_schedule = stored_schedule.ok_or_else(|| {
        "The payroll period captured for this payroll operation no longer exists. Cancel this operation and select an available payroll period."
    })?;
    if !crate::date_utils::same(
        &stored_schedule.first_week_commencing,
        &captured.first_week_commencing,
    ) || !crate::date_utils::same(&stored_schedule.pay_date, &captured.pay_date)
    {
        return Err("The payroll schedule dates changed after this payroll operation began. Nothing was processed; cancel this operation and start it again using the updated payroll period.".into());
    }

    Ok(())
}

fn initial_operational_payroll_period(
    application: &Application,
) -> (
    Vec<PayrollSchedule>,
    OperationalPayrollPeriodState,
    Option<String>,
) {
    let schedules = match application.payroll_schedule_repository.get_all() {
        Ok(schedules) => ordered_payroll_schedules(schedules, None),
        Err(error) => {
            return (
                Vec::new(),
                OperationalPayrollPeriodState::default(),
                Some(format!(
                    "Could not load operational payroll periods: {error}"
                )),
            );
        }
    };
    if schedules.is_empty() {
        return (
            schedules,
            OperationalPayrollPeriodState::default(),
            Some("No imported payroll schedules are available.".to_string()),
        );
    }

    let today = chrono::Local::now().date_naive();
    let current = match application
        .payroll_schedule_repository
        .resolve_for_date(today)
    {
        Ok(current) => Some(current),
        Err(
            crate::payroll_schedule_repository::PayrollScheduleResolutionError::NoCurrentCycle(_),
        ) => None,
        Err(error) => {
            return (
                schedules,
                OperationalPayrollPeriodState::default(),
                Some(format!(
                    "Could not determine the default operational payroll period: {error}"
                )),
            );
        }
    };
    let state = default_operational_payroll_period(&schedules, current.as_ref());

    (schedules, state, None)
}

fn default_operational_payroll_period(
    schedules: &[PayrollSchedule],
    current: Option<&PayrollSchedule>,
) -> OperationalPayrollPeriodState {
    OperationalPayrollPeriodState {
        selected: current
            .or_else(|| schedules.first())
            .map(operational_period_key),
        explicitly_selected: false,
        revision: 0,
    }
}

fn operational_period_timing(
    schedule: &PayrollSchedule,
    today: chrono::NaiveDate,
) -> Option<OperationalPeriodTiming> {
    let first_week = parse_date_checked(&schedule.first_week_commencing)?;
    if today < first_week {
        Some(OperationalPeriodTiming::Future)
    } else if today > first_week + chrono::Duration::days(27) {
        Some(OperationalPeriodTiming::Historical)
    } else {
        Some(OperationalPeriodTiming::Current)
    }
}

fn ordered_payroll_schedules(
    mut schedules: Vec<PayrollSchedule>,
    current_schedule_id: Option<i64>,
) -> Vec<PayrollSchedule> {
    schedules.sort_by(|left, right| {
        let left_date = parse_date_checked(&left.first_week_commencing);
        let right_date = parse_date_checked(&right.first_week_commencing);
        match (left_date, right_date) {
            (Some(left_date), Some(right_date)) => right_date.cmp(&left_date),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| right.payroll_year.cmp(&left.payroll_year))
        .then_with(|| right.cycle_number.cmp(&left.cycle_number))
        .then_with(|| right.id.cmp(&left.id))
    });

    if let Some(current_schedule_id) = current_schedule_id {
        if let Some(index) = schedules
            .iter()
            .position(|schedule| schedule.id == current_schedule_id)
        {
            let current = schedules.remove(index);
            schedules.insert(0, current);
        }
    }

    schedules
}

fn default_payroll_return_schedule_id(
    schedules: &[PayrollSchedule],
    current_schedule_id: Option<i64>,
) -> Option<i64> {
    current_schedule_id
        .filter(|id| schedules.iter().any(|schedule| schedule.id == *id))
        .or_else(|| schedules.first().map(|schedule| schedule.id))
}

fn selected_payroll_return_schedule(
    schedules: &[PayrollSchedule],
    selected_schedule_id: i64,
) -> Option<&PayrollSchedule> {
    schedules
        .iter()
        .find(|schedule| schedule.id == selected_schedule_id)
}

fn payroll_return_status_message(result: &crate::archive::PayrollReturnImportResult) -> String {
    if !result.failures.is_empty() || !result.prep_sheet_failures.is_empty() {
        format!("Payroll document import completed with issues: {} successfully imported; {} not imported. See the result below.", result.imported_count(), result.failures.len())
    } else {
        "Payroll document import completed. See the result below.".into()
    }
}

fn payroll_document_count_rows(
    result: &crate::archive::PayrollReturnImportResult,
) -> [(&'static str, usize, usize); 4] {
    [
        (
            "Cycle-associated ordinary payslips",
            result.payslips_imported,
            result.payslips_already_present,
        ),
        (
            "Historical / unassociated payslip archives",
            result.archival_payslips_imported,
            result.archival_payslips_already_present,
        ),
        (
            "P60/P45 supplements",
            result.supplements_imported,
            result.supplements_already_present,
        ),
        (
            "Information documents (includes Payroll Prep Sheets)",
            result.information_files_imported,
            result.information_files_already_present,
        ),
    ]
}

fn draw_payroll_document_import_result(
    ui: &mut egui::Ui,
    result: &crate::archive::PayrollReturnImportResult,
) -> Option<String> {
    ui.heading("Last payroll-document import");
    if !result.failures.is_empty() {
        ui.label(format!("{} successfully imported; {} not imported. Already-present files are counted separately below.", result.imported_count(), result.failures.len()));
    }
    for failure in result
        .failures
        .iter()
        .chain(result.prep_sheet_failures.iter())
    {
        ui.colored_label(ui.visuals().error_fg_color, failure);
    }
    egui::Grid::new("payroll_document_import_counts").show(ui, |ui| {
        ui.label("Files");
        ui.label("Imported / stored");
        ui.label("Already present");
        ui.end_row();
        for (label, imported, present) in payroll_document_count_rows(result) {
            ui.label(label);
            ui.label(imported.to_string());
            ui.label(present.to_string());
            ui.end_row();
        }
    });
    ui.label(format!(
        "Entries skipped: {} · Payroll schedule entries imported: {}",
        result.files_skipped, result.schedule_entries_imported
    ));
    ui.label("File counts describe storage, not overall import success. Schedule entries may come from parsing an already-present prep sheet.");
    if result.archival_payslips_imported > 0 || result.archival_payslips_already_present > 0 {
        ui.label("Unassociated payslips are archived only: not automatically email-eligible and do not settle payroll.");
    }
    let mut open_error = None;
    if let Some(path) = result.open_zip_path() {
        if ui.button("Open ZIP").clicked() {
            if let Err(error) = result
                .verified_zip_path()
                .and_then(crate::folder_opener::open)
            {
                open_error = Some(format!("Could not open ZIP '{}': {error}", path.display()));
            }
        }
    }
    egui::CollapsingHeader::new("Details")
        .id_salt("payroll_document_import_details")
        .default_open(false)
        .show(ui, |ui| {
            for detail in &result.details {
                ui.label(detail);
            }
            for (heading, paths) in [
                ("Published files", &result.published_paths),
                (
                    "Payroll Prep Sheets available for parsing (new or already present)",
                    &result.prep_sheet_paths,
                ),
            ] {
                if !paths.is_empty() {
                    ui.strong(heading);
                    for path in paths {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(path.display().to_string());
                            if let Some(error) = crate::folder_opener::button(ui, path) {
                                open_error = Some(error);
                            }
                        });
                    }
                }
            }
        });
    open_error
}

fn display_email_status_time(value: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(value)
        .map(|date_time| {
            date_time
                .with_timezone(&chrono::Local)
                .format("%d %b %Y %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| value.to_string())
}

fn payroll_schedule_label(schedule: &PayrollSchedule) -> String {
    let paye_week = crate::payroll_file_naming::paye_week(schedule)
        .map(|week| week.to_string())
        .unwrap_or_else(|_| "unavailable".to_string());

    format!(
        "{} · Week {} · {} · Pay {}",
        schedule.payroll_year,
        paye_week,
        payroll_schedule_period(schedule),
        schedule.pay_date
    )
}

fn payroll_schedule_period(schedule: &PayrollSchedule) -> String {
    parse_date_checked(&schedule.first_week_commencing)
        .map(|start| {
            format!(
                "{} to {}",
                start.format("%d/%m/%Y"),
                (start + chrono::Duration::days(27)).format("%d/%m/%Y")
            )
        })
        .unwrap_or_else(|| format!("from {}", schedule.first_week_commencing))
}

fn payroll_schedule_details(
    schedule: &PayrollSchedule,
) -> Result<[String; 4], Box<dyn std::error::Error>> {
    Ok([
        format!("Payroll year: {}", schedule.payroll_year),
        format!(
            "Payroll week: {}",
            crate::payroll_file_naming::paye_week(schedule)?
        ),
        format!("Timesheet period: {}", payroll_schedule_period(schedule)),
        format!("Scheduled pay date: {}", schedule.pay_date),
    ])
}

fn format_pdf_hours(value: f64) -> String {
    if value == 0.0 {
        return "0".to_string();
    }

    if value.fract() == 0.0 {
        return format!("{:.0}", value);
    }

    let text = format!("{:.2}", value);

    text.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn snapshot_state_for_generation(
    repository: &PayrollWorkedItemRepository,
    payroll_timesheet_id: i64,
) -> rusqlite::Result<Option<SnapshotState>> {
    Ok(repository
        .snapshot_metadata(payroll_timesheet_id)?
        .map(|metadata| metadata.state))
}

fn validate_public_holidays_for_generation(
    weeks: &[PayrollTimesheetWeek],
    holidays: &[PayrollTimesheetPublicHoliday],
    snapshot_state: Option<SnapshotState>,
) -> Result<(), Box<dyn std::error::Error>> {
    if matches!(
        snapshot_state,
        Some(SnapshotState::Submitted | SnapshotState::Indeterminate)
    ) {
        return Ok(());
    }
    for holiday in holidays {
        if !holiday.hours.is_finite() || holiday.hours < 0.0 {
            return Err(format!(
                "Public-holiday hours for {} must be a finite value of zero or more.",
                holiday.holiday_date
            )
            .into());
        }
    }
    for week in weeks {
        let detail_total: f64 = holidays
            .iter()
            .filter(|holiday| holiday.week_number == week.week_number)
            .map(|holiday| holiday.hours)
            .sum();
        if (week.public_holiday_hours - detail_total).abs() > 0.000_001 {
            return Err(format!(
                "Public-holiday data for payroll week {} is inconsistent: the compatibility aggregate is {}, while dated entries total {}. Review Payroll Timesheet Preparation before generating.",
                week.week_number,
                format_pdf_hours(week.public_holiday_hours),
                format_pdf_hours(detail_total)
            )
            .into());
        }
    }
    Ok(())
}

fn verify_timesheet_candidate_for_attachment(
    application: &Application,
    personal_assistant_id: i64,
    schedule: &PayrollSchedule,
    attachment_path: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let payroll_timesheet = application
        .payroll_timesheet_repository
        .get_for_cycle_and_pa(
            &schedule.payroll_year,
            schedule.cycle_number,
            personal_assistant_id,
        )?
        .ok_or("No Payroll Timesheet Preparation record exists for this Personal Assistant.")?;
    crate::payroll_snapshot_service::verify_preview_or_test_attachment(
        &application.payroll_worked_item_repository,
        payroll_timesheet.id,
        attachment_path,
    )?;
    Ok(())
}

fn navigate_to_enter_hours(active_screen: &mut ActiveScreen) {
    *active_screen = ActiveScreen::EnterHours;
}

const WORKFLOW_COLUMN_WIDTHS: [f32; 3] = [225.0, 225.0, 185.0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DashboardWorkflowLayout {
    AlignedColumns,
    HorizontalScroll,
}

#[cfg(test)]
fn dashboard_workflow_layout(
    available_width: f32,
    horizontal_spacing: f32,
) -> DashboardWorkflowLayout {
    dashboard_workflow_layout_for_columns(available_width, horizontal_spacing, WORKFLOW_COLUMN_WIDTHS)
}

fn dashboard_workflow_layout_for_columns(available_width: f32, horizontal_spacing: f32, columns: [f32; 3]) -> DashboardWorkflowLayout {
    let aligned_width = columns.iter().sum::<f32>() + horizontal_spacing * 2.0;
    if available_width >= aligned_width {
        DashboardWorkflowLayout::AlignedColumns
    } else {
        DashboardWorkflowLayout::HorizontalScroll
    }
}

pub(crate) fn draw_dashboard_workflow_actions(ui: &mut egui::Ui, settings: crate::config::DashboardButtons) -> DashboardWorkflowActions {
    let settings = settings.normalised();
    let columns = dashboard_column_widths(ui, settings);
    let mut actions = DashboardWorkflowActions::default();
    let width = ui.available_width().min(ui.clip_rect().width());
    let spacing = ui.spacing().item_spacing.x;
    let visibility = match dashboard_workflow_layout_for_columns(width, spacing, columns) {
        DashboardWorkflowLayout::AlignedColumns => egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
        DashboardWorkflowLayout::HorizontalScroll => egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded,
    };
    egui::ScrollArea::horizontal().id_salt("dashboard_workflow_horizontal")
        .max_width(width).scroll_bar_visibility(visibility).show(ui, |ui| {
            egui::Grid::new("dashboard_workflow_actions")
                .spacing([spacing, ui.spacing().item_spacing.y])
                .show(ui, |ui| {
                    actions.enter_hours = workflow_button(ui, settings, columns, 0, "Enter Hours/Shifts");
                    actions.import_hours_csv = workflow_button(ui, settings, columns, 1, "Import Hours CSV");
                    actions.view_imported_hours = workflow_button(ui, settings, columns, 2, "View Imported Hours");
                    ui.end_row();

                    actions.prepare_timesheets =
                        workflow_button(ui, settings, columns, 0, "Payroll Timesheet Preparation");
                    actions.generate_timesheets =
                        workflow_button(ui, settings, columns, 1, "Generate Payroll Timesheets");
                    actions.email_timesheets = workflow_button(ui, settings, columns, 2, "Email Payroll Timesheets");
                    ui.end_row();

                    actions.import_payroll_documents =
                        workflow_button(ui, settings, columns, 0, "Import Payroll Documents");
                    actions.email_payslips = workflow_button(ui, settings, columns, 1, "Email Payslips");
                    actions.view_payroll_schedule = workflow_button(ui, settings, columns, 2, "View Payroll Schedule");
                    ui.end_row();
                });
        });
    actions
}

fn dashboard_column_widths(ui: &egui::Ui, settings: crate::config::DashboardButtons) -> [f32; 3] {
    let labels = ["Payroll Timesheet Preparation", "Generate Payroll Timesheets", "Email Payroll Timesheets"];
    std::array::from_fn(|i| {
        let text = ui.painter().layout_no_wrap(labels[i].into(), egui::FontId::proportional(settings.font_size), egui::Color32::WHITE);
        WORKFLOW_COLUMN_WIDTHS[i].max(text.size().x + ui.spacing().button_padding.x * 2.0 + 4.0)
    })
}
fn workflow_button(ui: &mut egui::Ui, settings: crate::config::DashboardButtons, columns: [f32; 3], column: usize, label: &str) -> bool {
    sized_workflow_button(ui, columns[column], label, settings)
}

// Prominent choices use the dashboard palette with explicit pressed feedback.
fn additional_note_choice(ui: &mut egui::Ui, width: f32, label: &str) -> bool {
    // Allocate the button directly so horizontal_wrapped can move it as one item.
    let previous = ui.style().clone();
    let mut style = (*previous).clone();
    style.animation_time = 0.0;
    let widgets = &mut style.visuals.widgets;
    for visual in [&mut widgets.inactive, &mut widgets.hovered] {
        visual.weak_bg_fill = egui::Color32::from_rgb(185, 222, 250);
        visual.bg_fill = egui::Color32::from_rgb(185, 222, 250);
        visual.fg_stroke.color = egui::Color32::from_rgb(15, 40, 60);
        visual.expansion = 0.0;
    }
    widgets.active.weak_bg_fill = egui::Color32::from_rgb(125, 190, 235);
    widgets.active.bg_fill = egui::Color32::from_rgb(125, 190, 235);
    widgets.active.fg_stroke.color = egui::Color32::from_rgb(15, 40, 60);
    widgets.active.bg_stroke = egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(15, 40, 60));
    ui.set_style(style);
    let clicked = ui.add_sized([width, 32.0], egui::Button::new(label).wrap_mode(egui::TextWrapMode::Extend)).clicked();
    ui.set_style(previous);
    clicked
}

fn sized_workflow_button(ui: &mut egui::Ui, width: f32, label: &str, settings: crate::config::DashboardButtons) -> bool {
    ui.scope(|ui| {
        ui.style_mut().animation_time = 0.0;
        let hovered = &mut ui.visuals_mut().widgets.hovered;
        hovered.expansion = 0.0;
        hovered.weak_bg_fill = egui::Color32::from_rgb(185, 222, 250);
        hovered.bg_fill = egui::Color32::from_rgb(185, 222, 250);
        hovered.fg_stroke.color = egui::Color32::from_rgb(15, 40, 60);
        ui.add_sized([width, settings.height.max(settings.font_size + ui.spacing().button_padding.y * 2.0)], egui::Button::new(egui::RichText::new(label).size(settings.font_size)).wrap_mode(egui::TextWrapMode::Extend)).clicked()
    }).inner
}

fn dashboard_status_panel(
    ui: &mut egui::Ui,
    displayed_index: usize,
    theme: ApplicationTheme,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    let style = dashboard_status_panel_style(displayed_index, theme, ui.visuals());
    egui::Frame::new()
        .fill(style.fill)
        .stroke(style.stroke)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .outer_margin(egui::Margin::symmetric(0, 4))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn dashboard_status_panel_style(
    displayed_index: usize,
    theme: ApplicationTheme,
    visuals: &egui::Visuals,
) -> DashboardStatusPanelStyle {
    if theme == ApplicationTheme::AccessibleHighContrast {
        return DashboardStatusPanelStyle {
            fill: visuals.panel_fill,
            stroke: visuals.widgets.noninteractive.bg_stroke,
        };
    }

    let faint_weight = if displayed_index % 2 == 0 { 20 } else { 35 };
    DashboardStatusPanelStyle {
        fill: blend_theme_colors(visuals.panel_fill, visuals.faint_bg_color, faint_weight),
        stroke: egui::Stroke::NONE,
    }
}

fn blend_theme_colors(
    base: egui::Color32,
    accent: egui::Color32,
    accent_percent: u16,
) -> egui::Color32 {
    let mix = |base: u8, accent: u8| {
        let base_weight = 100 - accent_percent;
        ((u16::from(base) * base_weight + u16::from(accent) * accent_percent) / 100) as u8
    };
    egui::Color32::from_rgb(
        mix(base.r(), accent.r()),
        mix(base.g(), accent.g()),
        mix(base.b(), accent.b()),
    )
}

fn parse_date_checked(value: &str) -> Option<chrono::NaiveDate> {
    crate::date_utils::parse_legacy(value).ok()
}

fn format_date(date: chrono::NaiveDate) -> String {
    crate::date_utils::uk(date)
}

// Names need the most room; timestamps include strings such as
// "30 January 2026 at 09:00:00" and retain their existing presentation.
// Monetary columns stay compact, with a little more room for total amounts.
const TIMESHEET_COLUMN_WIDTHS: [f32; 6] = [240.0, 210.0, 210.0, 85.0, 65.0, 80.0];

fn draw_timesheets(
    ui: &mut egui::Ui,
    timesheets: &[TimesheetEntry],
    sort_state: &mut TimesheetSortState,
    pa_filter: &mut Option<String>,
    all_cycles: &mut bool,
    scope: &Result<(chrono::NaiveDate, chrono::NaiveDate), String>,
    app: &Application,
    imported_ui: &mut crate::imported_hours_ui::ImportedHoursUi,
) {
    ui.separator();

    ui.heading("Imported Hours — original source values");
    imported_ui.begin_frame(app);

    if timesheets.is_empty() {
        ui.label("Use View Imported Hours to load the stored hours.");
        return;
    }

    let pa_names = imported_pa_names(timesheets);
    if pa_filter
        .as_ref()
        .is_some_and(|name| !pa_names.contains(&name.as_str()))
    {
        *pa_filter = None;
    }
    ui.label(format!(
        "PA filter: {}",
        pa_filter.as_deref().unwrap_or("All PAs")
    ));

    match scope {
        Ok((start, end)) if !*all_cycles => {
            ui.label(format!(
                "Cycle scope: current and previous payroll cycles — {} to {} (shift start date)",
                start.format("%d/%m/%Y"),
                end.format("%d/%m/%Y")
            ));
        }
        Ok(_) => {
            ui.label("Cycle scope: all cycles");
        }
        Err(error) => {
            ui.label(format!(
                "Cycle scope: all cycles — schedule information unavailable: {error}"
            ));
        }
    }
    if !*all_cycles
        && scope.is_ok()
        && timesheets
            .iter()
            .any(|entry| crate::csv_import::parse_supported_timestamp(&entry.start_time).is_none())
    {
        ui.label("Entries with unrecognised start dates are also shown so they are not hidden.");
    }

    if sort_state.column == TimesheetSortColumn::PaName {
        ui.horizontal(|ui| {
            ui.label("Dates within each PA:");
            ui.selectable_value(
                &mut sort_state.pa_date_direction,
                SortDirection::Descending,
                "Newest first",
            );
            ui.selectable_value(
                &mut sort_state.pa_date_direction,
                SortDirection::Ascending,
                "Oldest first",
            );
        });
    }

    let visible_count = filtered_timesheets(timesheets, *sort_state, pa_filter.as_deref())
        .into_iter()
        .filter(|entry| imported_entry_in_scope(entry, *all_cycles, scope))
        .count();
    ui.label(format!(
        "Showing {visible_count} of {} loaded entries",
        timesheets.len()
    ));

    ui.label("Review actions are available beside each PA name; scroll horizontally for full original/effective evidence.");
    egui::ScrollArea::horizontal().id_salt("imported_hours_horizontal").show(ui,|ui| {
    egui::Grid::new("timesheet_grid")
        .num_columns(7)
        .striped(true)
        .show(ui, |ui| {
            timesheet_control_heading(
                ui,
                sort_state,
                TimesheetSortColumn::PaName,
                "PA Name",
                28.0,
                |ui| {
                    let menu = ui.menu_button("   ", |ui| {
                        if ui
                            .selectable_label(pa_filter.is_none(), "All PAs")
                            .clicked()
                        {
                            *pa_filter = None;
                            ui.close();
                        }
                        for name in &pa_names {
                            if ui
                                .selectable_label(pa_filter.as_deref() == Some(*name), *name)
                                .clicked()
                            {
                                *pa_filter = Some((*name).to_owned());
                                ui.close();
                            }
                        }
                    });
                    let rect = egui::Rect::from_center_size(
                        menu.response.rect.center(),
                        egui::vec2(12.0, 12.0),
                    );
                    let color = if pa_filter.is_some() {
                        ui.visuals().selection.stroke.color
                    } else {
                        ui.visuals().text_color()
                    };
                    // Draw a funnel without depending on an icon font.
                    ui.painter().add(egui::Shape::closed_line(
                        vec![
                            rect.left_top(),
                            rect.right_top(),
                            rect.center() + egui::vec2(2.0, 0.0),
                            rect.center() + egui::vec2(2.0, 6.0),
                            rect.center() + egui::vec2(-2.0, 6.0),
                            rect.center() + egui::vec2(-2.0, 0.0),
                        ],
                        egui::Stroke::new(1.0_f32, color),
                    ));
                    menu.response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::WidgetType::Button,
                            true,
                            "Filter imported hours by PA",
                        )
                    });
                    menu.response.on_hover_text("Filter imported hours by PA");
                },
            );
            timesheet_control_heading(
                ui,
                sort_state,
                TimesheetSortColumn::Start,
                "Start",
                133.0,
                |ui| {
                    ui.checkbox(all_cycles, "Include all cycles");
                },
            );
            timesheet_sort_heading(ui, sort_state, TimesheetSortColumn::End, "End");
            timesheet_sort_heading(ui, sort_state, TimesheetSortColumn::Worked, "Worked");
            timesheet_sort_heading(ui, sort_state, TimesheetSortColumn::Rate, "Rate");
            timesheet_sort_heading(ui, sort_state, TimesheetSortColumn::Amount, "Amount");
            ui.label("Effective evidence / review");
            ui.end_row();

            for entry in filtered_timesheets(timesheets, *sort_state, pa_filter.as_deref())
                .into_iter()
                .filter(|entry| imported_entry_in_scope(entry, *all_cycles, scope))
            {
                let (rate, amount) = imported_ui.source_money(app.repository.connection(), entry.id);
                for (column, (text, width)) in [
                    entry.pa_name.clone(),
                    entry.start_time.clone(),
                    entry.end_time.clone(),
                    format_worked_time(entry.worked_minutes),
                    rate,
                    amount,
                ]
                .into_iter()
                .zip(TIMESHEET_COLUMN_WIDTHS)
                .enumerate()
                {
                    // add_sized uses a centered-and-justified layout. Use an
                    // explicit left-to-right cell instead, with the same text
                    // inset as the header button.
                    let padding = ui.spacing().button_padding.x;
                    ui.vertical(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(width, ui.spacing().interact_size.y),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 0.0;
                            ui.add_space(padding);
                            ui.add(egui::Label::new(text).wrap());
                        },
                    );
                    if column==0 && ui.button("Edit / review…").clicked(){imported_ui.open(app,entry.id);}
                    });
                }
                ui.vertical(|ui| {ui.set_max_width(420.0); imported_ui.row(ui,app,entry.id)});
                ui.end_row();
            }
        });
    });
}

fn imported_cycle_scope(
    repository: &crate::payroll_schedule_repository::PayrollScheduleRepository,
    today: chrono::NaiveDate,
) -> Result<(chrono::NaiveDate, chrono::NaiveDate), String> {
    let current = repository
        .resolve_for_date(today)
        .map_err(|error| error.to_string())?;
    let previous = repository
        .resolve_previous(&current)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "No immediately preceding payroll cycle is available.".to_owned())?;
    let start =
        parse_date_checked(&previous.first_week_commencing).ok_or("Invalid previous cycle date")?;
    let end = parse_date_checked(&current.first_week_commencing)
        .ok_or("Invalid current cycle date")?
        + chrono::Duration::days(27);
    Ok((start, end))
}

fn imported_entry_in_scope(
    entry: &TimesheetEntry,
    all_cycles: bool,
    scope: &Result<(chrono::NaiveDate, chrono::NaiveDate), String>,
) -> bool {
    if all_cycles {
        return true;
    }
    match (
        scope,
        crate::csv_import::parse_supported_timestamp(&entry.start_time),
    ) {
        (Ok((start, end)), Some(date)) => *start <= date.date() && date.date() <= *end,
        _ => true,
    }
}

// The heading has one outer rectangle, with disjoint sort and control hit areas.
fn timesheet_control_heading(
    ui: &mut egui::Ui,
    sort_state: &mut TimesheetSortState,
    column: TimesheetSortColumn,
    label: &str,
    control_width: f32,
    control: impl FnOnce(&mut egui::Ui),
) {
    // Allocate exactly one parent grid cell. All heading widgets must live in
    // this child UI: put/scope_builder also advance a grid when called on it.
    ui.allocate_ui_with_layout(
        egui::vec2(
            TIMESHEET_COLUMN_WIDTHS[column as usize],
            ui.spacing().interact_size.y,
        ),
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(
                    TIMESHEET_COLUMN_WIDTHS[column as usize],
                    ui.spacing().interact_size.y,
                ),
                egui::Sense::hover(),
            );
            let visuals = &ui.visuals().widgets.inactive;
            ui.painter().rect(
                rect,
                visuals.corner_radius,
                visuals.weak_bg_fill,
                visuals.bg_stroke,
                egui::StrokeKind::Inside,
            );
            let split = rect.right() - control_width - 4.0;
            let sort_rect = egui::Rect::from_min_max(rect.min, egui::pos2(split, rect.bottom()));
            let control_rect = egui::Rect::from_min_max(
                egui::pos2(split + 2.0, rect.top()),
                rect.max - egui::vec2(2.0, 0.0),
            );
            let indicator = if sort_state.column == column {
                match sort_state.direction {
                    SortDirection::Ascending => " ▲",
                    SortDirection::Descending => " ▼",
                }
            } else {
                ""
            };
            if ui
                .put(
                    sort_rect,
                    egui::Button::new((format!("{label}{indicator}"), egui::Atom::grow()))
                        .frame(false),
                )
                .clicked()
            {
                sort_state.select(column);
            }
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(control_rect)
                    .layout(egui::Layout::right_to_left(egui::Align::Center)),
                control,
            );
        },
    );
}

fn timesheet_sort_heading(
    ui: &mut egui::Ui,
    sort_state: &mut TimesheetSortState,
    column: TimesheetSortColumn,
    label: &str,
) {
    let indicator = if sort_state.column == column {
        match sort_state.direction {
            SortDirection::Ascending => " ▲",
            SortDirection::Descending => " ▼",
        }
    } else {
        ""
    };
    if ui
        .add_sized(
            [
                TIMESHEET_COLUMN_WIDTHS[column as usize],
                ui.spacing().interact_size.y,
            ],
            // The trailing growing atom consumes spare width to the right of
            // the text, retaining the native full-cell button interaction and
            // theme feedback without centering the caption.
            egui::Button::new((format!("{label}{indicator}"), egui::Atom::grow()))
                .wrap_mode(egui::TextWrapMode::Extend),
        )
        .clicked()
    {
        sort_state.select(column);
    }
}

fn clipboard_csv_guidance(config: &crate::csv_import::CsvImportConfig) -> [String; 5] {
    use crate::csv_import::{HoursMethod, FIELD_NAMES};
    let required = (0..8)
        .filter(|&f| config.hours_method.requires(f))
        .map(|f| format!("{} [{}]", FIELD_NAMES[f], config.headings[f].join(" | ")))
        .collect::<Vec<_>>()
        .join(", ");
    let optional = (0..8)
        .filter(|&f| config.enabled[f] && !config.hours_method.requires(f))
        .map(|f| FIELD_NAMES[f])
        .collect::<Vec<_>>()
        .join(", ");
    let explanation = match config.hours_method {
        HoursMethod::WorkedHours => "The supplied worked duration is authoritative.",
        HoursMethod::WorkedHoursMinusBreak => "Subtract Break from CSV Worked Hours; Break must be present on every shift and cannot exceed either Worked Hours or elapsed shift duration.",
        HoursMethod::EndMinusStart => "Use elapsed duration without break deduction. Worked Hours is not required.",
        HoursMethod::EndMinusStartMinusBreak => "Subtract Break from elapsed shift duration; Break must be present on every shift and cannot exceed elapsed duration. Worked Hours is not required.",
    };
    [
        "Paste the CSV with Ctrl+V, then review or edit it before importing. Format settings: Payroll Settings / CSV Import.".into(),
        format!("Skip {} introductory line(s); the next line is the heading row. Columns may be in any order; disabled and unmapped columns are ignored.", config.introductory_rows),
        format!("Required headings: {required}."),
        format!("Optional enabled columns: {optional}. These may be omitted or blank. Use their configured heading aliases when present."),
        format!("Hours method: {}. {explanation} Payroll rounding is applied once per shift in preparation.", config.hours_method.label()),
    ]
}
fn imported_pa_names(timesheets: &[TimesheetEntry]) -> Vec<&str> {
    let mut names: Vec<_> = timesheets
        .iter()
        .map(|entry| entry.pa_name.as_str())
        .collect();
    names.sort_by_cached_key(|name| (name.to_lowercase(), *name));
    names.dedup();
    names
}

fn filtered_timesheets<'a>(
    timesheets: &'a [TimesheetEntry],
    sort_state: TimesheetSortState,
    pa_filter: Option<&str>,
) -> Vec<&'a TimesheetEntry> {
    sorted_timesheets(timesheets, sort_state)
        .into_iter()
        .filter(|entry| pa_filter.is_none_or(|name| entry.pa_name == name))
        .collect()
}

fn sorted_timesheets(
    timesheets: &[TimesheetEntry],
    sort_state: TimesheetSortState,
) -> Vec<&TimesheetEntry> {
    let mut sorted: Vec<_> = timesheets.iter().collect();
    sorted.sort_by(|left, right| {
        let ordering = match sort_state.column {
            TimesheetSortColumn::PaName => directed_ordering(
                left.pa_name
                    .to_lowercase()
                    .cmp(&right.pa_name.to_lowercase()),
                sort_state.direction,
            )
            .then_with(|| {
                compare_timesheet_datetimes(
                    &left.start_time,
                    &right.start_time,
                    sort_state.pa_date_direction,
                )
            }),
            TimesheetSortColumn::Start => compare_timesheet_datetimes(
                &left.start_time,
                &right.start_time,
                sort_state.direction,
            ),
            TimesheetSortColumn::End => {
                compare_timesheet_datetimes(&left.end_time, &right.end_time, sort_state.direction)
            }
            TimesheetSortColumn::Worked => directed_ordering(
                left.worked_minutes.cmp(&right.worked_minutes),
                sort_state.direction,
            ),
            TimesheetSortColumn::Rate => {
                compare_timesheet_numbers(left.hourly_rate, right.hourly_rate, sort_state.direction)
            }
            TimesheetSortColumn::Amount => {
                compare_timesheet_numbers(left.amount, right.amount, sort_state.direction)
            }
        };
        ordering.then_with(|| left.id.cmp(&right.id))
    });
    sorted
}

fn directed_ordering(ordering: std::cmp::Ordering, direction: SortDirection) -> std::cmp::Ordering {
    match direction {
        SortDirection::Ascending => ordering,
        SortDirection::Descending => ordering.reverse(),
    }
}

fn compare_timesheet_datetimes(
    left: &str,
    right: &str,
    direction: SortDirection,
) -> std::cmp::Ordering {
    match (
        crate::csv_import::parse_supported_timestamp(left),
        crate::csv_import::parse_supported_timestamp(right),
    ) {
        (Some(left), Some(right)) => directed_ordering(left.cmp(&right), direction),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => left.cmp(right),
    }
}

fn compare_timesheet_numbers(
    left: f64,
    right: f64,
    direction: SortDirection,
) -> std::cmp::Ordering {
    match (left.is_finite(), right.is_finite()) {
        (true, true) => directed_ordering(left.total_cmp(&right), direction),
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        (false, false) => left.total_cmp(&right),
    }
}

#[cfg(test)]
mod timesheet_sort_tests {
    use super::*;

    fn entry(
        id: i64,
        name: &str,
        start: &str,
        end: &str,
        worked: i64,
        rate: f64,
        amount: f64,
    ) -> TimesheetEntry {
        TimesheetEntry {
            id,
            pa_name: name.to_string(),
            personal_assistant_id: Some(id),
            start_time: start.to_string(),
            end_time: end.to_string(),
            break_minutes: 0,
            worked_minutes: worked,
            hourly_rate: rate,
            amount,
            notes: None,
        }
    }

    fn ids(entries: &[TimesheetEntry], state: TimesheetSortState) -> Vec<i64> {
        sorted_timesheets(entries, state)
            .into_iter()
            .map(|entry| entry.id)
            .collect()
    }

    fn entries() -> Vec<TimesheetEntry> {
        vec![
            entry(
                1,
                "zoe",
                "30 January 2026 at 09:00:00",
                "30 January 2026 at 10:00:00",
                90,
                15.0,
                22.5,
            ),
            entry(
                2,
                "Alice",
                "2 February 2026 at 09:00:00",
                "2 February 2026 at 12:00:00",
                30,
                12.0,
                6.0,
            ),
            entry(
                3,
                "bob",
                "1 February 2026 at 09:00:00",
                "1 February 2026 at 11:00:00",
                60,
                14.0,
                14.0,
            ),
        ]
    }

    #[test]
    fn default_is_newest_start_first_using_chronological_values() {
        assert_eq!(
            ids(&entries(), TimesheetSortState::default()),
            vec![2, 3, 1]
        );
    }

    #[test]
    fn selecting_active_start_toggles_to_oldest_first() {
        let mut state = TimesheetSortState::default();
        state.select(TimesheetSortColumn::Start);
        assert_eq!(state.direction, SortDirection::Ascending);
        assert_eq!(ids(&entries(), state), vec![1, 3, 2]);
    }

    #[test]
    fn pa_name_sorts_case_insensitively_and_toggles_direction() {
        let mut state = TimesheetSortState::default();
        state.select(TimesheetSortColumn::PaName);
        assert_eq!(ids(&entries(), state), vec![2, 3, 1]);
        state.select(TimesheetSortColumn::PaName);
        assert_eq!(ids(&entries(), state), vec![1, 3, 2]);
    }

    #[test]
    fn pa_date_order_is_independent_of_name_order() {
        let mut values = entries();
        let mut older = values[1].clone();
        older.id = 4;
        older.pa_name = "alice".into();
        older.start_time = "31 January 2026 at 09:00:00".into();
        values.push(older);
        let mut state = TimesheetSortState::default();
        state.select(TimesheetSortColumn::PaName);
        assert_eq!(ids(&values, state), vec![2, 4, 3, 1]);
        state.pa_date_direction = SortDirection::Ascending;
        assert_eq!(ids(&values, state), vec![4, 2, 3, 1]);
        state.select(TimesheetSortColumn::PaName);
        assert_eq!(ids(&values, state), vec![1, 3, 4, 2]);
        state.pa_date_direction = SortDirection::Descending;
        assert_eq!(ids(&values, state), vec![1, 3, 2, 4]);
    }

    #[test]
    fn pa_filter_lists_loaded_names_and_preserves_date_order() {
        let mut values = entries();
        let mut older = values[1].clone();
        older.id = 4;
        older.start_time = "31 January 2026 at 09:00:00".into();
        values.push(older);
        assert_eq!(imported_pa_names(&values), vec!["Alice", "bob", "zoe"]);
        let mut state = TimesheetSortState::default();
        state.select(TimesheetSortColumn::PaName);
        let filtered_ids = |state, filter| {
            filtered_timesheets(&values, state, filter)
                .iter()
                .map(|entry| entry.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(filtered_ids(state, Some("Alice")), vec![2, 4]);
        state.pa_date_direction = SortDirection::Ascending;
        assert_eq!(filtered_ids(state, Some("Alice")), vec![4, 2]);
        assert_eq!(filtered_ids(state, Some("bob")), vec![3]);
        assert_eq!(filtered_ids(state, None), vec![4, 2, 3, 1]);
        state.select(TimesheetSortColumn::PaName);
        assert_eq!(filtered_ids(state, None), vec![1, 3, 4, 2]);
        assert_eq!(
            values.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            vec![1, 2, 3, 4]
        );
        assert!(imported_pa_names(&[]).is_empty());
    }

    #[test]
    fn imported_scope_uses_schedule_rollover_and_inclusive_work_dates() {
        let connection = crate::database::open_in_memory().unwrap();
        crate::database::create_schema(&connection).unwrap();
        let repository =
            crate::payroll_schedule_repository::PayrollScheduleRepository::new(connection);
        let today = chrono::NaiveDate::from_ymd_opt(2027, 3, 25).unwrap();
        assert!(imported_cycle_scope(&repository, today).is_err());
        // Use an independent connection fixture with year rollover before April.
        let connection = crate::database::open_in_memory().unwrap();
        crate::database::create_schema(&connection).unwrap();
        for (year, cycle, start) in [("2026/27", 13, "22/02/2027"), ("2027/28", 1, "22/03/2027")] {
            connection.execute("INSERT INTO payroll_schedules (payroll_year, cycle_number, first_week_commencing, latest_posting_date, pay_date, created_at, payslips_sent) VALUES (?1, ?2, ?3, '01/04/2027', '08/04/2027', 'test', 0)", rusqlite::params![year, cycle, start]).unwrap();
        }
        let repository =
            crate::payroll_schedule_repository::PayrollScheduleRepository::new(connection);
        let scope = imported_cycle_scope(&repository, today);
        assert_eq!(
            scope,
            Ok((
                chrono::NaiveDate::from_ymd_opt(2027, 2, 22).unwrap(),
                chrono::NaiveDate::from_ymd_opt(2027, 4, 18).unwrap()
            ))
        );
        for (start, expected) in [
            ("2027-02-21 at 23:59:00", false),
            ("2027-02-22 at 00:00:00", true),
            ("2027-04-18 at 23:59:00", true),
            ("2027-04-19 at 00:00:00", false),
            ("unknown", true),
        ] {
            let row = entry(1, "Alice", start, start, 60, 12.0, 12.0);
            assert_eq!(
                imported_entry_in_scope(&row, false, &scope),
                expected,
                "{start}"
            );
            assert!(imported_entry_in_scope(&row, true, &scope));
            assert!(imported_entry_in_scope(
                &row,
                false,
                &Err("No schedule".into())
            ));
        }
        // The first known cycle has no previous schedule: do not silently hide data.
        assert!(imported_cycle_scope(
            &repository,
            chrono::NaiveDate::from_ymd_opt(2027, 2, 25).unwrap()
        )
        .is_err());
    }

    #[test]
    fn compound_headings_each_occupy_one_grid_cell() {
        let ctx = egui::Context::default();
        let mut state = TimesheetSortState::default();
        let mut headings = Vec::new();
        let mut cells = Vec::new();
        for _ in 0..3 {
            headings.clear();
            cells.clear();
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1400.0, 600.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::Grid::new("heading_alignment_test")
                            .num_columns(6)
                            .show(ui, |ui| {
                                for (column, label) in [
                                    (TimesheetSortColumn::PaName, "PA Name"),
                                    (TimesheetSortColumn::Start, "Start"),
                                    (TimesheetSortColumn::End, "End"),
                                    (TimesheetSortColumn::Worked, "Worked"),
                                    (TimesheetSortColumn::Rate, "Rate"),
                                    (TimesheetSortColumn::Amount, "Amount"),
                                ] {
                                    headings.push(ui.next_widget_position());
                                    if matches!(
                                        column,
                                        TimesheetSortColumn::PaName | TimesheetSortColumn::Start
                                    ) {
                                        let width = if column == TimesheetSortColumn::PaName {
                                            28.0
                                        } else {
                                            133.0
                                        };
                                        timesheet_control_heading(
                                            ui,
                                            &mut state,
                                            column,
                                            label,
                                            width,
                                            |ui| {
                                                if column == TimesheetSortColumn::PaName {
                                                    ui.menu_button("   ", |_| {});
                                                } else {
                                                    ui.checkbox(&mut false, "Include all cycles");
                                                }
                                            },
                                        );
                                    } else {
                                        timesheet_sort_heading(ui, &mut state, column, label);
                                    }
                                }
                                ui.end_row();
                                for width in TIMESHEET_COLUMN_WIDTHS {
                                    cells.push(ui.next_widget_position());
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(width, ui.spacing().interact_size.y),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label("entry");
                                        },
                                    );
                                }
                                ui.end_row();
                            });
                    });
                },
            );
        }
        for (heading, cell) in headings.iter().zip(&cells) {
            assert!(
                (heading.x - cell.x).abs() < 0.1,
                "heading {heading:?}, data {cell:?}"
            );
            assert!((heading.y - headings[0].y).abs() < 0.1);
            assert!(cell.y > heading.y);
        }
    }

    #[test]
    fn heading_control_click_does_not_sort() {
        let ctx = egui::Context::default();
        let mut state = TimesheetSortState::default();
        let mut enabled = false;
        let mut control_rect = egui::Rect::NOTHING;
        let mut frame = |events| {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(800.0, 600.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        timesheet_control_heading(
                            ui,
                            &mut state,
                            TimesheetSortColumn::Start,
                            "Start",
                            133.0,
                            |ui| {
                                control_rect = ui.checkbox(&mut enabled, "Include all cycles").rect;
                            },
                        );
                    });
                },
            );
            control_rect
        };
        let pos = frame(vec![]).center();
        frame(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        frame(vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        assert!(enabled);
        assert_eq!(state, TimesheetSortState::default());
    }

    #[test]
    fn worked_rate_and_amount_sort_numerically() {
        let values = entries();
        for (column, expected) in [
            (TimesheetSortColumn::Worked, vec![2, 3, 1]),
            (TimesheetSortColumn::Rate, vec![2, 3, 1]),
            (TimesheetSortColumn::Amount, vec![2, 3, 1]),
        ] {
            let mut state = TimesheetSortState::default();
            state.select(column);
            assert_eq!(ids(&values, state), expected);
            state.select(column);
            assert_eq!(ids(&values, state), vec![1, 3, 2]);
        }
    }

    #[test]
    fn end_sorts_chronologically_and_legacy_non_finite_numbers_sort_last() {
        let values = entries();
        let mut state = TimesheetSortState::default();
        state.select(TimesheetSortColumn::End);
        assert_eq!(ids(&values, state), vec![1, 3, 2]);

        let rates = vec![
            entry(1, "A", "bad", "bad", 0, f64::NAN, 0.0),
            entry(2, "B", "bad", "bad", 0, 10.0, 0.0),
        ];
        state.select(TimesheetSortColumn::Rate);
        assert_eq!(ids(&rates, state), vec![2, 1]);
        state.select(TimesheetSortColumn::Rate);
        assert_eq!(ids(&rates, state), vec![2, 1]);
    }
}

fn format_worked_time(minutes: i64) -> String {
    let hours = minutes / 60;
    let remaining_minutes = minutes % 60;

    format!("{}h {}m", hours, remaining_minutes)
}

fn payroll_schedule_years_newest_first(schedules: &[PayrollSchedule]) -> Vec<String> {
    let ordered = ordered_payroll_schedules(schedules.to_vec(), None);
    let mut seen = HashSet::new();
    ordered
        .into_iter()
        .filter_map(|schedule| {
            seen.insert(schedule.payroll_year.clone())
                .then_some(schedule.payroll_year)
        })
        .collect()
}

fn default_payroll_schedule_year(
    payroll_years: &[String],
    current_payroll_year: Option<&str>,
) -> Option<String> {
    current_payroll_year
        .filter(|current| payroll_years.iter().any(|year| year == current))
        .map(str::to_string)
        .or_else(|| payroll_years.first().cloned())
}

fn draw_payroll_schedule_year_selector(
    ui: &mut egui::Ui,
    payroll_years: &[String],
    selected_payroll_year: Option<&str>,
) -> Option<String> {
    let mut selected = selected_payroll_year
        .map(str::to_string)
        .or_else(|| payroll_years.first().cloned())?;
    let original = selected.clone();

    ui.horizontal(|ui| {
        ui.label("Payroll year:");
        crate::gui_controls::combo_box("view_payroll_schedule_year")
            .selected_text(&selected)
            .show_ui(ui, |ui| {
                for payroll_year in payroll_years {
                    crate::gui_controls::combo_value(
                        ui,
                        &mut selected,
                        payroll_year.clone(),
                        payroll_year,
                    );
                }
            });
    });

    (selected != original).then_some(selected)
}

fn draw_payroll_schedule(ui: &mut egui::Ui, schedules: &[PayrollSchedule]) {
    ui.separator();

    ui.heading("Payroll Schedule");

    if schedules.is_empty() {
        ui.label("Use View Payroll Schedule to load the stored schedules.");
        return;
    }

    egui::Grid::new("payroll_schedule_grid")
        .striped(true)
        .show(ui, |ui| {
            ui.label("Cycle");
            ui.label("First Week Commencing");
            ui.label("Latest Posting Date");
            ui.label("Pay Date");
            ui.label("Payslips");
            ui.end_row();

            for schedule in schedules {
                ui.label(schedule.cycle_number.to_string());
                ui.label(crate::date_utils::screen(
                    ui,
                    &schedule.first_week_commencing,
                ));
                ui.label(crate::date_utils::screen(ui, &schedule.latest_posting_date));
                ui.label(crate::date_utils::screen(ui, &schedule.pay_date));

                if schedule.payslips_sent {
                    ui.label("Sent");
                } else {
                    ui.label("Not sent");
                }

                ui.end_row();
            }
        });
}

#[cfg(test)]
mod payroll_return_schedule_selection_tests {
    use super::*;

    #[test]
    fn enter_hours_action_uses_the_existing_active_screen_navigation_state() {
        let mut active_screen = ActiveScreen::Dashboard;

        navigate_to_enter_hours(&mut active_screen);

        assert_eq!(active_screen, ActiveScreen::EnterHours);
    }

    #[test]
    fn dashboard_renders_exact_three_row_workflow_with_unified_import() {
        fn collect(shape: &egui::Shape, labels: &mut Vec<(String, egui::Pos2)>) {
            match shape {
                egui::Shape::Text(text) => labels.push((text.galley.job.text.clone(), text.pos)),
                egui::Shape::Vec(shapes) => {
                    for shape in shapes {
                        collect(shape, labels);
                    }
                }
                _ => {}
            }
        }
        let expected = [
            [
                "Enter Hours/Shifts",
                "Import Hours CSV",
                "View Imported Hours",
            ],
            [
                "Payroll Timesheet Preparation",
                "Generate Payroll Timesheets",
                "Email Payroll Timesheets",
            ],
            [
                "Import Payroll Documents",
                "Email Payslips",
                "View Payroll Schedule",
            ],
        ];
        for width in [900.0, 500.0] {
            let context = egui::Context::default();
            let mut labels = Vec::new();
            for _ in 0..2 {
                let output = context.run(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 600.0),
                        )),
                        ..Default::default()
                    },
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| {
                            draw_dashboard_workflow_actions(ui, Default::default());
                        });
                    },
                );
                labels.clear();
                for shape in &output.shapes {
                    collect(&shape.shape, &mut labels);
                }
            }
            assert_eq!(labels.len(), 9);
            for (row_index, row) in expected.iter().enumerate() {
                let positions = row.map(|label| {
                    labels
                        .iter()
                        .find(|(text, _)| text == label)
                        .expect(label)
                        .1
                });
                {
                    assert!((positions[0].y - positions[1].y).abs() < 1.0);
                    assert!((positions[1].y - positions[2].y).abs() < 1.0);
                    assert!(positions[0].x < positions[1].x && positions[1].x < positions[2].x);
                    if row_index > 0 {
                        let previous = labels
                            .iter()
                            .find(|(text, _)| text == expected[row_index - 1][0])
                            .unwrap()
                            .1;
                        assert!(previous.y < positions[0].y);
                    }
                }
            }
            assert!(!labels
                .iter()
                .any(|(text, _)| text == "Import Payroll Prep Sheet"));
        }
    }

    #[test]
    fn dashboard_workflow_scrolls_horizontally_only_when_columns_do_not_fit() {
        let spacing = 8.0;
        let required = WORKFLOW_COLUMN_WIDTHS.iter().sum::<f32>() + spacing * 2.0;

        assert_eq!(
            dashboard_workflow_layout(required, spacing),
            DashboardWorkflowLayout::AlignedColumns
        );
        assert_eq!(
            dashboard_workflow_layout(required - 1.0, spacing),
            DashboardWorkflowLayout::HorizontalScroll
        );
    }

    #[test]
    fn dashboard_status_panel_styles_are_deterministic_for_all_themes() {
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
            let first = dashboard_status_panel_style(0, theme, &visuals);
            let second = dashboard_status_panel_style(1, theme, &visuals);
            assert_eq!(first, dashboard_status_panel_style(2, theme, &visuals));

            if theme == ApplicationTheme::AccessibleHighContrast {
                assert_eq!(first.fill, visuals.panel_fill);
                assert_eq!(second.fill, visuals.panel_fill);
                assert_ne!(first.stroke, egui::Stroke::NONE);
            } else {
                assert_ne!(first.fill, second.fill);
                assert_eq!(first.stroke, egui::Stroke::NONE);
                assert_eq!(second.stroke, egui::Stroke::NONE);
            }
        }
    }

    #[test]
    fn partial_import_summary_and_open_zip_require_problem_documents_and_original_zip() {
        let dir = tempfile::TempDir::new().unwrap();
        let zip = dir.path().join("original.ZIP");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&zip).unwrap());
        writer
            .start_file(
                "Payslip Unknown Person.pdf",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
        std::io::Write::write_all(&mut writer, b"%PDF-1.4").unwrap();
        writer.finish().unwrap();
        let mut result = crate::archive::import_payroll_documents(
            &zip,
            &dir.path().join("pa"),
            &dir.path().join("info"),
            &[],
            |_| Ok(None),
            |_, _, _, _| Ok(()),
        )
        .unwrap();
        result.failures.clear();
        assert!(result.open_zip_path().is_none());
        result.failures = vec![
            "first.pdf: unmatched PA".into(),
            "second.pdf: invalid PDF".into(),
        ];
        assert_eq!(result.open_zip_path(), Some(zip.as_path()));
        assert!(payroll_return_status_message(&result)
            .contains("0 successfully imported; 2 not imported"));
        result.supplements_imported = 3;
        result.supplements_already_present = 1;
        assert!(payroll_return_status_message(&result)
            .contains("3 successfully imported; 2 not imported"));
        assert_eq!(result.verified_zip_path().unwrap(), zip.as_path());
        std::fs::remove_file(&zip).unwrap();
        assert!(result.open_zip_path().is_none());
        assert!(result.verified_zip_path().is_err());
        std::fs::write(&zip, b"unrelated replacement").unwrap();
        assert!(result.open_zip_path().is_none());
        assert!(result.verified_zip_path().is_err());
        result.source_zip = None;
        assert!(result.open_zip_path().is_none());
    }

    #[test]
    fn payroll_document_summary_preserves_grouped_counts_and_issue_status() {
        let mut result = crate::archive::PayrollReturnImportResult {
            payslips_imported: 1,
            payslips_already_present: 2,
            archival_payslips_imported: 3,
            archival_payslips_already_present: 4,
            supplements_imported: 5,
            supplements_already_present: 6,
            information_files_imported: 7,
            information_files_already_present: 8,
            details: vec!["Planning detail, not a success claim".into()],
            ..Default::default()
        };
        let counts = payroll_document_count_rows(&result);
        assert_eq!(
            counts.map(|(_, a, b)| (a, b)),
            [(1, 2), (3, 4), (5, 6), (7, 8)]
        );
        assert!(counts[2].0.contains("P60/P45"));
        assert!(counts[3].0.contains("includes Payroll Prep Sheets"));
        assert_eq!(
            payroll_return_status_message(&result),
            "Payroll document import completed. See the result below."
        );
        result.prep_sheet_failures.push("Parsing failed".into());
        assert!(payroll_return_status_message(&result).contains("with issues"));
        result.prep_sheet_failures.clear();
        result.failures.push("Registration failed".into());
        assert!(payroll_return_status_message(&result).contains("with issues"));
        assert!(!payroll_return_status_message(&result).contains(&result.details[0]));
    }

    fn schedule(
        id: i64,
        payroll_year: &str,
        cycle_number: i64,
        first_week: &str,
        pay_date: &str,
    ) -> PayrollSchedule {
        PayrollSchedule {
            id,
            payroll_year: payroll_year.to_string(),
            cycle_number,
            first_week_commencing: first_week.to_string(),
            latest_posting_date: String::new(),
            pay_date: pay_date.to_string(),
            created_at: String::new(),
            payslips_sent: false,
        }
    }

    #[test]
    fn current_schedule_is_promoted_and_selected_by_default() {
        let schedules = ordered_payroll_schedules(
            vec![
                schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
                schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
            ],
            Some(1),
        );

        assert_eq!(schedules[0].id, 1);
        assert_eq!(
            default_payroll_return_schedule_id(&schedules, Some(1)),
            Some(1)
        );
    }

    #[test]
    fn schedules_are_newest_first_across_payroll_years_without_a_current_cycle() {
        let schedules = ordered_payroll_schedules(
            vec![
                schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
                schedule(3, "2027/28", 2, "19/04/2027", "14/05/2027"),
                schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
            ],
            None,
        );

        assert_eq!(
            schedules
                .iter()
                .map(|schedule| schedule.id)
                .collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        assert_eq!(
            default_payroll_return_schedule_id(&schedules, None),
            Some(3)
        );
    }

    #[test]
    fn a_historical_schedule_can_be_selected_explicitly() {
        let schedules = vec![
            schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
            schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
        ];

        let selected = selected_payroll_return_schedule(&schedules, 1).unwrap();

        assert_eq!(selected.payroll_year, "2026/27");
        assert_eq!(selected.cycle_number, 13);
    }

    #[test]
    fn selected_historical_schedule_drives_the_import_destination_not_today_schedule() {
        let schedules = vec![
            schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
            schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
        ];
        let selected = selected_payroll_return_schedule(&schedules, 1).unwrap();

        let destination = crate::payroll_file_naming::payslip_path(
            std::path::Path::new("/payslips"),
            "Alex Smith",
            selected,
        )
        .unwrap();

        assert!(destination.starts_with("/payslips/2026 to 2027"));
        assert!(!destination.starts_with("/payslips/2027 to 2028"));
    }

    #[test]
    fn schedule_label_contains_all_disambiguating_period_information() {
        let item = schedule(6, "2026/27", 6, "10/08/2026", "04/09/2026");

        let label = payroll_schedule_label(&item);

        assert!(label.contains("2026/27"));
        assert!(label.contains("Week 22"));
        assert!(label.contains("10/08/2026 to 06/09/2026"));
        assert!(label.contains("Pay 04/09/2026"));
        assert!(!label.contains("C6"));
        assert!(!label.contains("cycle"));
        assert!(!label.contains("PAYE"));
    }

    #[test]
    fn schedule_details_use_payroll_user_terminology_only() {
        let item = schedule(6, "2026/27", 6, "10/08/2026", "04/09/2026");

        let details = payroll_schedule_details(&item).unwrap();

        assert_eq!(
            details,
            [
                "Payroll year: 2026/27",
                "Payroll week: 22",
                "Timesheet period: 10/08/2026 to 06/09/2026",
                "Scheduled pay date: 04/09/2026",
            ]
        );
        assert!(!details.iter().any(|detail| detail.contains("cycle")));
        assert!(!details.iter().any(|detail| detail.contains("PAYE")));
    }

    #[test]
    fn payroll_schedule_view_defaults_to_the_current_year() {
        let years = vec!["2027/28".to_string(), "2026/27".to_string()];

        assert_eq!(
            default_payroll_schedule_year(&years, Some("2026/27")),
            Some("2026/27".to_string())
        );
    }

    #[test]
    fn future_year_is_available_without_replacing_the_current_default() {
        let schedules = vec![
            schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
            schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
        ];

        let years = payroll_schedule_years_newest_first(&schedules);

        assert_eq!(years, vec!["2027/28", "2026/27"]);
        assert_eq!(
            default_payroll_schedule_year(&years, Some("2026/27")),
            Some("2026/27".to_string())
        );
    }

    #[test]
    fn explicit_future_year_selection_identifies_only_its_schedule_rows() {
        let schedules = vec![
            schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
            schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
            schedule(3, "2027/28", 2, "19/04/2027", "14/05/2027"),
        ];

        let displayed = schedules
            .iter()
            .filter(|schedule| schedule.payroll_year == "2027/28")
            .collect::<Vec<_>>();

        assert_eq!(displayed.len(), 2);
        assert!(displayed
            .iter()
            .all(|schedule| schedule.payroll_year == "2027/28"));
        assert_eq!(
            displayed
                .iter()
                .map(|schedule| schedule.cycle_number)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );
    }

    #[test]
    fn payroll_schedule_view_falls_back_to_most_recent_imported_year() {
        let schedules = vec![
            schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
            schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
        ];
        let years = payroll_schedule_years_newest_first(&schedules);

        assert_eq!(
            default_payroll_schedule_year(&years, None),
            Some("2027/28".to_string())
        );
    }

    #[test]
    fn payroll_schedule_years_are_ordered_newest_first_and_deduplicated() {
        let schedules = vec![
            schedule(3, "2027/28", 2, "19/04/2027", "14/05/2027"),
            schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
            schedule(4, "2028/29", 1, "20/03/2028", "14/04/2028"),
            schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
        ];

        assert_eq!(
            payroll_schedule_years_newest_first(&schedules),
            vec!["2028/29", "2027/28", "2026/27"]
        );
    }

    #[test]
    fn viewing_and_selecting_payroll_years_creates_no_directories() {
        let directory = tempfile::TempDir::new().unwrap();
        let schedules = vec![
            schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027"),
            schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027"),
        ];

        let years = payroll_schedule_years_newest_first(&schedules);
        let selected = default_payroll_schedule_year(&years, Some("2027/28"));

        assert_eq!(selected, Some("2027/28".to_string()));
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn operational_period_defaults_to_current_schedule_not_newest_future_schedule() {
        let current = schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027");
        let future = schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027");
        let schedules = ordered_payroll_schedules(vec![current.clone(), future], None);

        let state = default_operational_payroll_period(&schedules, Some(&current));

        assert_eq!(state.selected, Some(operational_period_key(&current)));
        assert!(!state.explicitly_selected);
    }

    #[test]
    fn operational_period_defaults_to_newest_schedule_when_none_is_current() {
        let older = schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027");
        let newer = schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027");
        let schedules = ordered_payroll_schedules(vec![older, newer.clone()], None);

        let state = default_operational_payroll_period(&schedules, None);

        assert_eq!(state.selected, Some(operational_period_key(&newer)));
        assert!(!state.explicitly_selected);
    }

    #[test]
    fn historical_and_future_operational_selections_are_explicit_and_can_reset_to_current() {
        let historical = schedule(1, "2026/27", 12, "25/01/2027", "19/02/2027");
        let current = schedule(2, "2026/27", 13, "22/02/2027", "19/03/2027");
        let future = schedule(3, "2027/28", 1, "22/03/2027", "16/04/2027");
        let mut state = default_operational_payroll_period(&[current.clone()], Some(&current));

        state.select(&historical, Some(&current));
        assert_eq!(state.selected, Some(operational_period_key(&historical)));
        assert!(state.explicitly_selected);
        assert_eq!(
            operational_period_timing(
                &historical,
                chrono::NaiveDate::from_ymd_opt(2027, 3, 1).unwrap()
            ),
            Some(OperationalPeriodTiming::Historical)
        );

        state.select(&future, Some(&current));
        assert_eq!(state.selected, Some(operational_period_key(&future)));
        assert!(state.explicitly_selected);
        assert_eq!(
            operational_period_timing(
                &future,
                chrono::NaiveDate::from_ymd_opt(2027, 3, 1).unwrap()
            ),
            Some(OperationalPeriodTiming::Future)
        );

        state.use_current(&current);
        assert_eq!(state.selected, Some(operational_period_key(&current)));
        assert!(!state.explicitly_selected);
    }

    #[test]
    fn operational_selection_is_independent_of_return_and_schedule_view_selections() {
        let current = schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027");
        let future = schedule(2, "2027/28", 1, "22/03/2027", "16/04/2027");
        let state = default_operational_payroll_period(&[current.clone()], Some(&current));
        let return_schedules = [current.clone(), future.clone()];

        let return_selection =
            selected_payroll_return_schedule(&return_schedules, future.id).unwrap();
        let viewed_year = default_payroll_schedule_year(
            &["2027/28".to_string(), "2026/27".to_string()],
            Some("2027/28"),
        );

        assert_eq!(return_selection.payroll_year, "2027/28");
        assert_eq!(viewed_year.as_deref(), Some("2027/28"));
        assert_eq!(state.selected, Some(operational_period_key(&current)));
    }

    #[test]
    fn historical_operational_selection_survives_actions_and_drives_paths_and_dates() {
        let current = schedule(2, "2027/28", 6, "09/08/2027", "03/09/2027");
        let selected = schedule(1, "2026/27", 6, "10/08/2026", "04/09/2026");
        let mut state = default_operational_payroll_period(&[current.clone()], Some(&current));
        state.select(&selected, Some(&current));
        let selected_key = state.selected.clone();

        let timesheet = crate::payroll_file_naming::timesheet_path(
            std::path::Path::new("/timesheets/2027 to 2028"),
            "Alex Smith",
            &selected,
        )
        .unwrap();
        let payslip = crate::payroll_file_naming::payslip_path(
            std::path::Path::new("/payslips/2027 to 2028"),
            "Alex Smith",
            &selected,
        )
        .unwrap();
        let first_week = parse_date_checked(&selected.first_week_commencing).unwrap();
        let week_dates = (0..4)
            .map(|week| first_week + chrono::Duration::days(week * 7))
            .collect::<Vec<_>>();

        assert_eq!(state.selected, selected_key);
        assert!(state.explicitly_selected);
        assert_eq!(selected.payroll_year, "2026/27");
        assert_eq!(week_dates[0].format("%d/%m/%Y").to_string(), "10/08/2026");
        assert_eq!(week_dates[3].format("%d/%m/%Y").to_string(), "31/08/2026");
        assert_eq!(
            timesheet,
            std::path::Path::new("/timesheets/2026 to 2027/Timesheet - Alex Smith - 202608w22.pdf")
        );
        assert_eq!(
            payslip,
            std::path::Path::new("/payslips/2026 to 2027/Payslip for Week 22 for Alex Smith.pdf")
        );
    }

    #[test]
    fn timesheet_status_lookup_uses_the_selected_year_and_cycle() {
        let connection = crate::database::open_in_memory().unwrap();
        crate::database::create_schema(&connection).unwrap();
        let repository =
            crate::payroll_timesheet_email_repository::PayrollTimesheetEmailRepository::new(
                connection,
            );
        let current = schedule(2, "2027/28", 6, "09/08/2027", "03/09/2027");
        let selected = schedule(1, "2026/27", 6, "10/08/2026", "04/09/2026");
        let mut state = default_operational_payroll_period(&[current.clone()], Some(&current));
        state.select(&selected, Some(&current));

        repository
            .mark_sent(42, "2026/27", 6, "timesheet", "2026-09-01T10:00:00Z")
            .unwrap();
        let key = state.selected.unwrap();

        assert!(repository
            .get_for_pa_and_cycle(42, &key.payroll_year, key.cycle_number, "timesheet")
            .unwrap()
            .unwrap()
            .sent_at
            .is_some());
        assert!(repository
            .get_for_pa_and_cycle(42, "2027/28", 6, "timesheet")
            .unwrap()
            .is_none());
    }

    #[test]
    fn selecting_an_operational_period_has_no_filesystem_or_database_side_effect() {
        let directory = tempfile::TempDir::new().unwrap();
        let connection = crate::database::open_in_memory().unwrap();
        crate::database::create_schema(&connection).unwrap();
        let count_before: i64 = connection
            .query_row("SELECT COUNT(*) FROM payroll_schedules", [], |row| {
                row.get(0)
            })
            .unwrap();
        let current = schedule(1, "2026/27", 13, "22/02/2027", "19/03/2027");
        let historical = schedule(2, "2026/27", 12, "25/01/2027", "19/02/2027");
        let mut state = default_operational_payroll_period(&[current.clone()], Some(&current));

        state.select(&historical, Some(&current));

        let count_after: i64 = connection
            .query_row("SELECT COUNT(*) FROM payroll_schedules", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(directory.path().read_dir().unwrap().count(), 0);
        assert_eq!(count_after, count_before);
    }

    #[test]
    fn production_batch_capture_preserves_current_historical_and_future_period_facts() {
        let historical = schedule(1, "2026/27", 5, "13/07/2026", "07/08/2026");
        let current = schedule(2, "2026/27", 6, "10/08/2026", "04/09/2026");
        let future = schedule(3, "2026/27", 7, "07/09/2026", "02/10/2026");
        let today = chrono::NaiveDate::from_ymd_opt(2026, 8, 31).unwrap();

        let captures = [
            (
                capture_operational_payroll_period(&historical),
                OperationalPeriodTiming::Historical,
            ),
            (
                capture_operational_payroll_period(&current),
                OperationalPeriodTiming::Current,
            ),
            (
                capture_operational_payroll_period(&future),
                OperationalPeriodTiming::Future,
            ),
        ];

        for (captured, expected_timing) in captures {
            assert_eq!(
                captured_operational_period_timing(&captured, today),
                Some(expected_timing)
            );
            assert!(!captured.key.payroll_year.is_empty());
            assert!(!captured.first_week_commencing.is_empty());
            assert!(!captured.pay_date.is_empty());
        }
    }

    #[test]
    fn production_confirmation_period_text_uses_week_terminology_without_internal_cycle() {
        let captured = capture_operational_payroll_period(&schedule(
            6,
            "2026/27",
            6,
            "10/08/2026",
            "04/09/2026",
        ));
        let confirmation = format!("Payroll period: {}", captured.display_label);

        assert_eq!(
            confirmation,
            "Payroll period: 2026/27 · Week 22 · 10/08/2026 to 06/09/2026 · Pay 04/09/2026"
        );
        assert!(!confirmation.contains("cycle"));
        assert!(!confirmation.contains("C6"));
    }

    #[test]
    fn production_batch_refuses_any_selection_change_even_if_changed_back() {
        let current = schedule(1, "2026/27", 6, "10/08/2026", "04/09/2026");
        let other = schedule(2, "2026/27", 7, "07/09/2026", "02/10/2026");
        let captured = capture_operational_payroll_period(&current);
        let mut state = default_operational_payroll_period(&[current.clone()], Some(&current));
        let captured_revision = state.revision;

        state.select(&other, Some(&current));
        state.use_current(&current);

        let error = validate_captured_email_batch_period(
            &captured,
            captured_revision,
            &state,
            Some(&current),
        )
        .unwrap_err();
        assert!(error.to_string().contains("selection changed"));
    }

    #[test]
    fn production_batch_accepts_unchanged_selection_and_schedule() {
        let selected = schedule(1, "2026/27", 6, "10/08/2026", "04/09/2026");
        let captured = capture_operational_payroll_period(&selected);
        let state = default_operational_payroll_period(&[selected.clone()], Some(&selected));

        validate_captured_email_batch_period(&captured, state.revision, &state, Some(&selected))
            .unwrap();
    }

    #[test]
    fn production_batch_refuses_missing_or_materially_changed_schedule() {
        let selected = schedule(1, "2026/27", 6, "10/08/2026", "04/09/2026");
        let captured = capture_operational_payroll_period(&selected);
        let state = default_operational_payroll_period(&[selected.clone()], Some(&selected));

        let missing = validate_captured_email_batch_period(&captured, state.revision, &state, None)
            .unwrap_err();
        assert!(missing.to_string().contains("no longer exists"));

        let mut changed = selected;
        changed.pay_date = "05/09/2026".to_string();
        let changed_error =
            validate_captured_email_batch_period(&captured, state.revision, &state, Some(&changed))
                .unwrap_err();
        assert!(changed_error.to_string().contains("schedule dates changed"));
    }

    #[test]
    fn production_uses_captured_period_for_attachment_and_status_identity() {
        let selected = schedule(1, "2026/27", 6, "10/08/2026", "04/09/2026");
        let captured = capture_operational_payroll_period(&selected);
        let state = default_operational_payroll_period(&[selected.clone()], Some(&selected));
        validate_captured_email_batch_period(&captured, state.revision, &state, Some(&selected))
            .unwrap();

        let timesheet = crate::payroll_file_naming::timesheet_path(
            std::path::Path::new("/timesheets/2027 to 2028"),
            "Alex Smith",
            &selected,
        )
        .unwrap();
        let payslip = crate::payroll_file_naming::payslip_path(
            std::path::Path::new("/payslips/2027 to 2028"),
            "Alex Smith",
            &selected,
        )
        .unwrap();
        assert!(timesheet.ends_with("2026 to 2027/Timesheet - Alex Smith - 202608w22.pdf"));
        assert!(payslip.ends_with("2026 to 2027/Payslip for Week 22 for Alex Smith.pdf"));

        let connection = crate::database::open_in_memory().unwrap();
        crate::database::create_schema(&connection).unwrap();
        let repository =
            crate::payroll_timesheet_email_repository::PayrollTimesheetEmailRepository::new(
                connection,
            );
        repository
            .mark_sent(
                42,
                &captured.key.payroll_year,
                captured.key.cycle_number,
                "timesheet",
                "2026-09-01T10:00:00Z",
            )
            .unwrap();
        assert!(repository
            .get_for_pa_and_cycle(42, "2026/27", 6, "timesheet")
            .unwrap()
            .is_some());
        assert!(repository
            .get_for_pa_and_cycle(42, "2027/28", 6, "timesheet")
            .unwrap()
            .is_none());
    }

    #[test]
    fn inactive_historical_generation_uses_selected_schedule_without_creating_unrelated_records() {
        let directory = tempfile::TempDir::new().unwrap();
        let database = directory.path().join("test.sqlite");
        let connection = crate::database::open(&database).unwrap();
        crate::database::create_schema(&connection).unwrap();
        connection
            .execute(
                "INSERT INTO payroll_timesheets (
                personal_assistant_id, payroll_year, cycle_number,
                previous_cycle_hours, created_at, updated_at
             ) VALUES (1, '2026/27', 6, NULL, 'created', 'created')",
                [],
            )
            .unwrap();
        drop(connection);
        let repository = crate::payroll_timesheet_repository::PayrollTimesheetRepository::new(
            crate::database::open(&database).unwrap(),
        );
        let records = repository.get_all_for_cycle("2026/27", 6).unwrap();
        let ids = records
            .iter()
            .map(|record| record.personal_assistant_id)
            .collect::<std::collections::HashSet<_>>();
        let historical = schedule(6, "2026/27", 6, "10/08/2026", "04/09/2026");

        assert!(ids.contains(&1));
        assert!(!ids.contains(&2));
        let path = crate::payroll_file_naming::timesheet_path(
            std::path::Path::new("/timesheets/2027 to 2028"),
            "Historical PA",
            &historical,
        )
        .unwrap();
        assert_eq!(
            path,
            std::path::Path::new(
                "/timesheets/2026 to 2027/Timesheet - Historical PA - 202608w22.pdf"
            )
        );
        assert_eq!(repository.get_all_for_cycle("2026/27", 6).unwrap().len(), 1);
    }
}

#[cfg(test)]
mod preparation_navigation_tests {
    use super::*;
    use crate::payroll_timesheet_screen::{tests::dirty_preparation_fixture, UnsavedChoice};

    #[test]
    fn smtp_security_change_invalidates_send_approval_fingerprint() {
        let (_directory, application, _screen) = dirty_preparation_fixture();
        let mut app = DirectPaymentApp::new(application);
        let approved = app.email_settings_digest().unwrap();
        app.application.context.config.email.allow_remote_plaintext = true;
        assert_ne!(approved, app.email_settings_digest().unwrap());
        app.application.context.config.email.allow_remote_plaintext = false;
        app.application.context.config.email.smtp_security =
            Some(crate::config::SmtpSecurity::Plaintext);
        assert_ne!(approved, app.email_settings_digest().unwrap());
        app.application.context.config.email.smtp_security =
            Some(crate::config::SmtpSecurity::ImplicitTls);
        assert_ne!(approved, app.email_settings_digest().unwrap());
    }

    #[test]
    fn every_screen_destination_and_window_close_obey_save_discard_cancel() {
        for destination in [
            ActiveScreen::Dashboard,
            ActiveScreen::Employer,
            ActiveScreen::PersonalAssistant,
            ActiveScreen::PayrollSettings,
            ActiveScreen::ApplicationSettings,
            ActiveScreen::EmailSettings,
            ActiveScreen::EnterHours,
            ActiveScreen::PayrollTimesheet,
        ] {
            for choice in [
                UnsavedChoice::Save,
                UnsavedChoice::Discard,
                UnsavedChoice::Cancel,
            ] {
                let (_dir, application, screen) = dirty_preparation_fixture();
                let mut app = DirectPaymentApp::new(application);
                app.payroll_timesheet_screen = screen;
                app.active_screen = destination;
                let close = destination == ActiveScreen::PayrollTimesheet;
                assert!(app.defer_preparation_navigation(true, close));
                assert_eq!(app.active_screen, ActiveScreen::PayrollTimesheet);
                let proceed = app
                    .payroll_timesheet_screen
                    .resolve_unsaved(&app.application, choice)
                    .unwrap();
                let closing = app.finish_preparation_navigation(proceed);
                if matches!(choice, UnsavedChoice::Cancel) {
                    assert_eq!(app.active_screen, ActiveScreen::PayrollTimesheet);
                    assert!(app.payroll_timesheet_screen.has_unsaved_changes());
                    assert!(!closing);
                } else {
                    assert_eq!(app.active_screen, destination);
                    assert!(!app.payroll_timesheet_screen.has_unsaved_changes());
                    assert_eq!(closing, close);
                }
                assert!(app.pending_preparation_navigation.is_none());
            }
        }
    }

    #[test]
    fn period_dropdown_restores_old_selection_until_navigation_is_confirmed() {
        for choice in [
            UnsavedChoice::Save,
            UnsavedChoice::Discard,
            UnsavedChoice::Cancel,
        ] {
            let (_dir, application, screen) = dirty_preparation_fixture();
            let mut app = DirectPaymentApp::new(application);
            app.payroll_timesheet_screen = screen;
            app.active_screen = ActiveScreen::PayrollTimesheet;
            let previous = app.operational_payroll_period.clone();
            let requested = OperationalPayrollPeriodState {
                selected: Some(OperationalPayrollPeriodKey {
                    payroll_year: "2027/28".into(),
                    cycle_number: 1,
                }),
                explicitly_selected: true,
                revision: previous.revision + 1,
            };
            app.operational_payroll_period = requested.clone();
            app.guard_preparation_period_change(previous.clone());
            assert_eq!(app.operational_payroll_period, previous);
            let proceed = app
                .payroll_timesheet_screen
                .resolve_unsaved(&app.application, choice)
                .unwrap();
            assert!(!app.finish_preparation_navigation(proceed));
            assert_eq!(
                app.operational_payroll_period,
                if proceed { requested } else { previous }
            );
        }
    }

    #[test]
    fn unchanged_navigation_does_not_open_confirmation() {
        let (_dir, application, screen) = dirty_preparation_fixture();
        let mut app = DirectPaymentApp::new(application);
        app.payroll_timesheet_screen = screen;
        app.payroll_timesheet_screen
            .resolve_unsaved(&app.application, UnsavedChoice::Discard)
            .unwrap();
        app.active_screen = ActiveScreen::Dashboard;
        assert!(!app.defer_preparation_navigation(true, false));
        assert!(!app.defer_preparation_navigation(true, true));
        let previous = app.operational_payroll_period.clone();
        app.operational_payroll_period.revision += 1;
        app.guard_preparation_period_change(previous);
        assert!(app.pending_preparation_navigation.is_none());
    }
}

#[cfg(test)]
mod payroll_period_eligibility_tests {
    use super::*;
    use crate::payroll_timesheet_screen::tests::{
        employment_period_fixture, load_period_for_eligibility_test,
    };

    // Exercise the real GUI -> application -> test SMTP transport path against
    // an isolated database and a loopback SMTP sink, never a configured server.
    #[test]
    fn test_payslip_email_selects_production_bundle_without_writing_delivery_state() {
        payroll_document_email_composition_cases(true);
    }

    #[test]
    fn payroll_document_result_is_independent_of_status_and_cleared_on_failed_import() {
        let (dir, application, _, _) = employment_period_fixture();
        let mut app = DirectPaymentApp::new(application);
        app.payroll_document_import = Some(crate::archive::PayrollReturnImportResult {
            supplements_imported: 2,
            details: vec!["Stored result detail".into()],
            ..Default::default()
        });
        app.status_message = "Unrelated status".into();
        assert_eq!(
            app.payroll_document_import
                .as_ref()
                .unwrap()
                .supplements_imported,
            2
        );
        assert!(app.file_status.is_none());
        app.import_selected_payroll_documents(&dir.path().join("missing.zip"), None);
        assert!(app
            .status_message
            .starts_with("Payroll document import failed:"));
        assert!(app.payroll_document_import.is_none());
        assert!(app.file_status.is_none());
        assert!(app.last_import.is_none());
    }

    #[test]
    fn production_payroll_document_composition_preserves_document_delivery_tracking() {
        payroll_document_email_composition_cases(false);
    }

    fn payroll_document_email_composition_cases(test_send: bool) {
        use std::io::{BufRead, BufReader, Write};
        for (ordinary, kinds, sent, has_schedule) in [
            (false, vec!["P60"], false, false),
            (false, vec!["P45"], false, false),
            (true, vec![], false, true),
            (true, vec!["P60", "P45"], false, true),
            (true, vec!["P60", "P45"], true, true),
            (false, vec!["P60", "P45"], true, false),
            (false, vec![], false, true),
            (false, vec!["P60"], false, true),
            (false, vec!["P45"], false, true),
            (false, vec!["P60", "P45"], false, true),
        ] {
            let (dir, mut application, _, current) = employment_period_fixture();
            application.context.config.folders.payslip_folder = dir.path().join("payslips");
            application
                .context
                .config
                .folders
                .payroll_information_folder = dir.path().join("info");
            let db = crate::database::open(&application.context.environment.database_path).unwrap();
            db.execute_batch("UPDATE employers SET email='employer@example.com', email_signature='Employer signature'; UPDATE personal_assistants SET email='production-pa@example.com'; INSERT INTO payroll_provider(id, name, payroll_department_email) VALUES(1, 'Provider', 'production-payroll@example.com');").unwrap();
            let pa = application
                .personal_assistant_repository
                .get_all()
                .unwrap()
                .into_iter()
                .find(|pa| pa.id == if ordinary || kinds.is_empty() { 2 } else { 1 })
                .unwrap();
            application.context.config.payroll.email_subject_format =
                "Timesheet - {Personal Assistant Name} {YYYYMMwWW}".into();
            application.context.config.payroll.payslip_email_body =
                "Please find attached your payslip for the payroll period.".into();
            let name = format!("{} {}", pa.first_name, pa.surname);
            for kind in &kinds {
                let path = dir.path().join(format!("{kind} for {name}.pdf"));
                std::fs::write(&path, format!("%PDF-1.4 {kind} document")).unwrap();
                application.import_payroll_documents(&path, None).unwrap();
            }
            if sent {
                db.execute_batch("UPDATE imported_payroll_documents SET sent_at='already-sent'")
                    .unwrap();
            }
            if ordinary {
                let path = crate::payroll_file_naming::payslip_path(
                    &application.context.config.folders.payslip_folder,
                    &name,
                    &current,
                )
                .unwrap();
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, b"%PDF-1.4 ordinary").unwrap();
            }
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            application.context.config.email.smtp_transport = "SMTP Server".into();
            application.context.config.email.smtp_security =
                Some(crate::config::SmtpSecurity::Plaintext);
            application.context.config.email.smtp_host = "127.0.0.1".into();
            application.context.config.email.allow_remote_plaintext = true; // Synthetic loopback relay only.
            application.context.config.email.smtp_port = listener.local_addr().unwrap().port();
            application.context.config.email.smtp_username.clear();
            application.context.config.email.pa_test_email_address =
                "  test-pa@example.com  ".into();
            application.context.config.email.payroll_test_email_address =
                "test-payroll@example.com".into();
            reconcile_test_supplements(&application);
            let mut app = DirectPaymentApp::new(application);

            if has_schedule {
                app.operational_payroll_period.select(&current, None);
            } else {
                app.operational_payroll_period.selected = None;
            }
            app.preview_personal_assistant_id = Some(pa.id);
            app.test_personal_assistant_id = Some(pa.id);
            let expected = app
                .unsent_payslip_documents(&pa, has_schedule.then_some(&current))
                .unwrap();
            assert_eq!(
                expected.paths.len(),
                usize::from(ordinary) + if sent { 0 } else { kinds.len() }
            );
            let before: i64 = db
                .query_row("PRAGMA data_version", [], |row| row.get(0))
                .unwrap();
            // data_version changes on ANY commit from another connection, covering
            // all delivery, schedule, evidence and settlement tables, even if a
            // later write were to restore their original values.
            if expected.paths.is_empty() {
                let error = app.prepare_document_test(true).unwrap_err().to_string();
                assert!(matches!(error.as_str(), "PA unavailable" | "No eligible documents"), "{error}");
                assert!(!error.contains("No such file"));
            } else {
                assert!(app
                    .payslip_email_assistants()
                    .unwrap()
                    .iter()
                    .any(|a| a.id == pa.id));
                listener.set_nonblocking(true).unwrap();
                let server = std::thread::spawn(move || {
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                    let mut stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(e)
                                if e.kind() == std::io::ErrorKind::WouldBlock
                                    && std::time::Instant::now() < deadline =>
                            {
                                std::thread::sleep(std::time::Duration::from_millis(10))
                            }
                            Err(e) => panic!("Test SMTP accept failed: {e}"),
                        }
                    };
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(std::time::Duration::from_secs(10)))
                        .unwrap();
                    stream.write_all(b"220 localhost test\r\n").unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut recipients = Vec::new();
                    let mut message = String::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap() == 0 {
                            break;
                        }
                        if line.starts_with("RCPT TO:") {
                            recipients.push(line.trim().to_string());
                        }
                        if line.starts_with("DATA") {
                            stream.write_all(b"354 send data\r\n").unwrap();
                            loop {
                                line.clear();
                                assert!(reader.read_line(&mut line).unwrap() > 0);
                                if line == ".\r\n" {
                                    break;
                                }
                                message.push_str(&line);
                            }
                            stream.write_all(b"250 accepted\r\n").unwrap();
                            break;
                        }
                        stream.write_all(b"250 OK\r\n").unwrap();
                    }
                    (recipients, message)
                });
                // Preview and production transport must agree on the bundle wording.
                app.load_email_preview(PayrollEmailKind::Payslip);
                let preview = app.email_preview.as_ref().expect(&app.status_message);
                let expected_subject = if ordinary {
                    format!(
                        "Payslip for Week {}",
                        crate::payroll_file_naming::paye_week(&current).unwrap()
                    )
                } else {
                    format!("Payroll documents - {name}")
                };
                let expected_body = if ordinary {
                    "Please find attached your payslip for the payroll period."
                } else if expected.paths.len() == 1 {
                    "Please find attached your payroll document."
                } else {
                    "Please find attached your payroll documents."
                };
                assert_eq!(preview.subject, expected_subject);
                assert_eq!(
                    preview.body,
                    format!("{expected_body}\n\nEmployer signature")
                );
                if test_send {
                    let ctx=egui::Context::default();
                    app.pending_document_test=Some(true);
                    let _=ctx.run(Default::default(),|ctx|app.confirm_document_test(ctx));
                    assert!(app.pending_document_test.is_some());
                    assert!(app.document_test_message.is_some());
                    assert!(!app.smtp_test.pending());
                    let address=app.application.context.config.email.pa_test_email_address.clone();
                    app.application.context.config.email.pa_test_email_address="changed@example.test".into();
                    let out=ctx.run(Default::default(),|ctx|app.confirm_document_test(ctx));
                    assert!(format!("{:?}",out.shapes).contains("Cancel and review again"));
                    assert!(app.pending_document_test.is_some(),"Changed review must not send automatically");
                    app.application.context.config.email.pa_test_email_address=address;
                    let path=&expected.paths[0];let original=std::fs::read(path).unwrap();
                    std::fs::write(path,b"%PDF-1.4 synthetic changed bytes").unwrap();
                    let out=ctx.run(Default::default(),|ctx|app.confirm_document_test(ctx));
                    if app.pending_document_test.is_some() {
                        // Legacy, unregistered ordinary files have no stored digest:
                        // comparison with the captured review must still block sending.
                        assert!(format!("{:?}",out.shapes).contains("Cancel and review again"));
                    } else {
                        assert!(app.document_test_message.is_none());
                        assert!(app.document_test_review.is_none());
                    }
                    app.pending_document_test=None;app.document_test_message=None;app.document_test_review=None;
                    std::fs::write(path,original).unwrap();
                    let (message,review)=app.prepare_document_test(true).unwrap();
                    assert!(review.contains("REAL PAYROLL DATA") && review.contains("test-pa@example.com"));
                    crate::email_service::send_prepared_test(&app.application.context.config.email,&message).unwrap();
                } else {
                    app.begin_email_batch(PayrollEmailKind::Payslip);
                    let mut batch=app.pending_email_batch.take().unwrap();
                    batch.selected_personal_assistant_ids=vec![pa.id];
                    batch.stage=EmailBatchNoteStage::ConfirmDispatch;
                    app.capture_email_confirmation(&mut batch).unwrap();
                    assert_eq!(app.dispatch_payslip_selection(&batch).unwrap(),1);
                }
                let (recipients, message) = server.join().unwrap();
                if test_send {
                    assert_eq!(recipients, vec!["RCPT TO:<test-pa@example.com>"]);
                    assert!(message.contains("To: test-pa@example.com"));
                    assert!(!message.contains("Cc:") && !message.contains("Bcc:"));
                    assert!(
                        !message.contains("production-pa@example.com")
                            && !message.contains("production-payroll@example.com")
                            && !message.contains("test-payroll@example.com")
                    );
                    assert!(message.contains(&format!("Subject: TEST: {expected_subject}")));
                    assert!(message.contains("TEST:\r\n"));
                } else {
                    assert_eq!(recipients.len(), 2);
                    for recipient in ["production-pa@example.com", "employer@example.com"] {
                        assert!(recipients.contains(&format!("RCPT TO:<{recipient}>")));
                    }
                    assert!(!message.contains("TEST:"));
                    assert!(message.contains(&format!("Subject: {expected_subject}")));
                    for id in &expected.document_ids {
                        let sent_at: Option<String> = db
                            .query_row(
                                "SELECT sent_at FROM imported_payroll_documents WHERE id=?1",
                                [id],
                                |row| row.get(0),
                            )
                            .unwrap();
                        assert!(sent_at.is_some_and(|value| !value.starts_with("INDETERMINATE")));
                    }
                    assert!(app
                        .unsent_payslip_documents(&pa, has_schedule.then_some(&current))
                        .unwrap()
                        .paths
                        .is_empty());
                }
                assert!(message.contains(expected_body));
                assert!(message.contains("Employer signature"));
                if !ordinary {
                    assert!(!message.contains("Timesheet -"));
                    assert!(
                        !message.contains("your payslip") && !message.contains("payroll period")
                    );
                    assert!(!message.contains(
                        &crate::payroll_file_naming::payroll_period_code(&current).unwrap()
                    ));
                }
                assert_eq!(
                    message.matches("Content-Disposition: attachment").count(),
                    expected.paths.len()
                );
                for path in &expected.paths {
                    assert!(
                        message.contains(path.file_name().unwrap().to_str().unwrap()),
                        "Missing attachment in {message}"
                    );
                }
            }
            // The timesheet action still requires a schedule and period-eligible PA,
            // even when the shared picker includes an inactive document recipient.
            if !has_schedule || (!ordinary && !kinds.is_empty()) {
                let error = app.prepare_document_test(false).unwrap_err().to_string();
                assert!(!error.contains("No such file"), "{error}");
            }
            let after: i64 = db
                .query_row("PRAGMA data_version", [], |row| row.get(0))
                .unwrap();
            if test_send || expected.paths.is_empty() {
                assert_eq!(
                    before, after,
                    "Test email must never commit production state"
                );
            } else {
                assert_ne!(before, after, "Production must record successful delivery");
            }
        }
    }

    fn reconcile_test_supplements(application: &Application) {
        for pa in application.personal_assistant_repository.get_all().unwrap() {
            for doc in application
                .payroll_timesheet_email_repository
                .documents_for_pa(pa.id)
                .unwrap()
            {
                if doc.history_state == "unknown"
                    && matches!(
                        doc.delivery_state,
                        crate::payroll_timesheet_email_repository::EmailDeliveryState::Unsent
                    )
                {
                    assert!(application
                        .payroll_timesheet_email_repository
                        .reconcile_document(doc.id, true)
                        .unwrap());
                }
            }
        }
    }

    #[test]
    fn standalone_document_preview_and_batch_do_not_require_a_schedule() {
        let (dir, mut application, _, _) = employment_period_fixture();
        application.context.config.folders.payslip_folder = dir.path().join("payslips");
        application
            .context
            .config
            .folders
            .payroll_information_folder = dir.path().join("info");
        application.payroll_timesheet_email_repository.connection.execute_batch("UPDATE personal_assistants SET email='pa@example.com'; UPDATE employers SET email='employer@example.com'; INSERT INTO payroll_provider(id, name, payroll_department_email) VALUES(1, 'Provider', 'payroll@example.com');").unwrap();
        let pa = application
            .personal_assistant_repository
            .get_all()
            .unwrap()
            .remove(0);
        let path = dir
            .path()
            .join(format!("P60 for {} {}.pdf", pa.first_name, pa.surname));
        std::fs::write(&path, b"%PDF-1.4 document").unwrap();
        application.import_payroll_documents(&path, None).unwrap();
        reconcile_test_supplements(&application);
        let mut app = DirectPaymentApp::new(application);

        app.operational_payroll_period.selected = None;
        app.preview_personal_assistant_id = Some(pa.id);
        app.load_email_preview(PayrollEmailKind::Payslip);
        let preview = app.email_preview.as_ref().expect(&app.status_message);
        assert!(preview.subject.contains("Payroll documents"));
        assert_eq!(
            app.unsent_payslip_documents(&pa, None)
                .unwrap()
                .document_ids
                .len(),
            1
        );
        app.begin_email_batch(PayrollEmailKind::Payslip);
        let batch = app.pending_email_batch.as_ref().expect(&app.status_message);
        assert!(batch.payroll_period.is_none());
        assert!(app
            .validated_schedule_for_email_batch(batch)
            .unwrap()
            .is_none());
        app.begin_email_batch(PayrollEmailKind::Timesheet);
        assert!(app.status_message.contains("Could not begin"));
    }

    #[test]
    fn later_supplements_import_and_preview_without_resending_an_ordinary_payslip() {
        use std::io::Write;
        for types in [vec!["P60"], vec!["P45"], vec!["P60", "P45"]] {
            for ordinary_sent in [false, true] {
                let (dir, mut application, _, current) = employment_period_fixture();
                application.context.config.folders.payslip_folder = dir.path().join("payslips");
                application
                    .context
                    .config
                    .folders
                    .payroll_information_folder = dir.path().join("info");
                let db =
                    crate::database::open(&application.context.environment.database_path).unwrap();
                db.execute_batch("UPDATE employers SET email='employer@example.com'; INSERT INTO payroll_provider(id, name, payroll_department_email) VALUES(1, 'Provider', 'payroll@example.com'); UPDATE personal_assistants SET email='pa@example.com' WHERE id=1;").unwrap();
                let before = format!(
                    "{:?}",
                    application.personal_assistant_repository.get_all().unwrap()
                );
                let pa = application
                    .personal_assistant_repository
                    .get_all()
                    .unwrap()
                    .into_iter()
                    .find(|pa| pa.id == 1)
                    .unwrap();
                let full_name = format!("{} {}", pa.first_name, pa.surname);
                let ordinary_path = crate::payroll_file_naming::payslip_path(
                    &application.context.config.folders.payslip_folder,
                    &full_name,
                    &current,
                )
                .unwrap();
                if ordinary_sent {
                    std::fs::create_dir_all(ordinary_path.parent().unwrap()).unwrap();
                    std::fs::write(&ordinary_path, b"%PDF-1.4 previously sent").unwrap();
                    application
                        .payroll_timesheet_email_repository
                        .mark_sent(
                            pa.id,
                            &current.payroll_year,
                            current.cycle_number,
                            "payslip",
                            "previous-send",
                        )
                        .unwrap();
                }
                let zip_path = dir.path().join("later-documents.zip");
                let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
                let mut names = types
                    .iter()
                    .map(|kind| format!("Provider - {kind} Summary for {full_name}.pdf"))
                    .collect::<Vec<_>>();
                names.push(format!("P30 Employer's Payslip {full_name}.pdf"));
                for name in names {
                    zip.start_file(name, zip::write::SimpleFileOptions::default())
                        .unwrap();
                    zip.write_all(b"%PDF-1.4 document").unwrap();
                }
                zip.finish().unwrap();
                let imported = application
                    .import_payroll_documents(&zip_path, Some(&current))
                    .unwrap();
                assert_eq!(imported.supplements_imported, types.len());
                assert_eq!(imported.payslips_imported, 0);
                reconcile_test_supplements(&application);
                let mut app = DirectPaymentApp::new(application);

                app.operational_payroll_period.select(&current, None);
                app.preview_personal_assistant_id = Some(pa.id);
                app.load_email_preview(PayrollEmailKind::Payslip);
                let preview = app.email_preview.as_ref().expect(&app.status_message);
                let bundle = app.unsent_payslip_documents(&pa, &current).unwrap();
                assert_eq!(bundle.paths.len(), types.len());
                assert!(!bundle.paths.contains(&ordinary_path));
                assert_eq!(
                    preview.attachment_path,
                    bundle.paths[0].display().to_string()
                );
                assert_eq!(preview.additional_attachment_paths, bundle.paths[1..]);
                assert_eq!(preview.bcc.as_deref(), Some("employer@example.com"));
                assert_eq!(preview.cc, None);
                assert!(bundle
                    .email_types
                    .iter()
                    .all(|kind| matches!(*kind, "p60" | "p45")));
                let prior = app
                    .application
                    .payroll_timesheet_email_repository
                    .get_for_pa_and_cycle(
                        pa.id,
                        &current.payroll_year,
                        current.cycle_number,
                        "payslip",
                    )
                    .unwrap();
                if ordinary_sent {
                    assert_eq!(prior.unwrap().sent_at.as_deref(), Some("previous-send"));
                } else {
                    assert!(prior.is_none());
                }
                assert_eq!(
                    before,
                    format!(
                        "{:?}",
                        app.application
                            .personal_assistant_repository
                            .get_all()
                            .unwrap()
                    )
                );
            }
        }
    }

    #[test]
    fn combined_preview_selects_only_imported_pa_context_pdfs_and_preserves_employment() {
        use std::io::Write;
        for types in [vec!["P60"], vec!["P45"], vec!["P60", "P45"]] {
            let (dir, mut application, _, current) = employment_period_fixture();
            application.context.config.folders.payslip_folder = dir.path().join("payslips");
            application
                .context
                .config
                .folders
                .payroll_information_folder = dir.path().join("info");
            let db = crate::database::open(&application.context.environment.database_path).unwrap();
            db.execute_batch("UPDATE employers SET email='employer@example.com'; INSERT INTO payroll_provider(id, name, payroll_department_email) VALUES(1, 'Provider', 'payroll@example.com'); UPDATE personal_assistants SET email='pa@example.com' WHERE id=1;").unwrap();
            let before = format!(
                "{:?}",
                application.personal_assistant_repository.get_all().unwrap()
            );
            let pa = application
                .personal_assistant_repository
                .get_all()
                .unwrap()
                .into_iter()
                .find(|pa| pa.id == 1)
                .unwrap();
            let name = format!("{} {}", pa.first_name, pa.surname);
            let zip_path = dir.path().join("return.zip");
            let mut names = vec![
                format!("Payslip {name}.pdf"),
                format!("P30 Employer's Payslip {name}.pdf"),
            ];
            names.extend(
                types
                    .iter()
                    .map(|kind| format!("Provider - {kind} Summary for {name}.pdf")),
            );
            let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
            for name in names {
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(b"%PDF-1.4 document").unwrap();
            }
            zip.finish().unwrap();
            application
                .import_payroll_return(&zip_path, &current)
                .unwrap();
            reconcile_test_supplements(&application);
            let mut app = DirectPaymentApp::new(application);

            app.operational_payroll_period.select(&current, None);
            app.preview_personal_assistant_id = Some(1);
            app.load_email_preview(PayrollEmailKind::Payslip);
            let preview = app.email_preview.as_ref().expect(&app.status_message);
            assert!(preview.attachment_path.contains("Payslip for Week"));
            assert_eq!(preview.additional_attachment_paths.len(), types.len());
            for kind in &types {
                assert!(preview.additional_attachment_paths.iter().any(|path| path
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with(kind)));
                assert!(app
                    .application
                    .payroll_timesheet_email_repository
                    .get_for_pa_and_cycle(
                        1,
                        &current.payroll_year,
                        current.cycle_number,
                        &kind.to_lowercase()
                    )
                    .unwrap()
                    .is_none());
            }
            assert!(preview
                .additional_attachment_paths
                .iter()
                .all(|path| !path.to_string_lossy().contains("P30")));
            assert_eq!(preview.to, "pa@example.com");
            assert_eq!(preview.bcc.as_deref(), Some("employer@example.com"));
            assert_eq!(preview.cc, None);
            assert_eq!(
                before,
                format!(
                    "{:?}",
                    app.application
                        .personal_assistant_repository
                        .get_all()
                        .unwrap()
                )
            );
        }
    }

    #[test]
    fn changed_supplement_requires_replacement_and_identical_reimport_is_safe() {
        use std::io::Write;
        for marker in ["sent", "indeterminate:attempt"] {
            let (dir, mut application, _, current) = employment_period_fixture();
            application.context.config.folders.payslip_folder = dir.path().join("payslips");
            application
                .context
                .config
                .folders
                .payroll_information_folder = dir.path().join("info");
            let pa = application
                .personal_assistant_repository
                .get_all()
                .unwrap()
                .remove(0);
            let zip_path = dir.path().join("return.zip");
            let write_zip = |variant: &str| {
                let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
                zip.start_file(
                    format!("P60 {variant} for {} {}.pdf", pa.first_name, pa.surname),
                    zip::write::SimpleFileOptions::default(),
                )
                .unwrap();
                zip.write_all(format!("%PDF-1.4 {variant}").as_bytes())
                    .unwrap();
                zip.finish().unwrap();
            };
            write_zip("original");
            application
                .import_payroll_return(&zip_path, &current)
                .unwrap();
            let repository = &application.payroll_timesheet_email_repository;
            let id = repository.documents_for_pa(pa.id).unwrap()[0].id;
            repository
                .connection
                .execute(
                    "UPDATE imported_payroll_documents SET sent_at = ?1 WHERE id = ?2",
                    rusqlite::params![marker, id],
                )
                .unwrap();
            assert_eq!(
                application
                    .import_payroll_return(&zip_path, &current)
                    .unwrap()
                    .supplements_already_present,
                1
            );
            write_zip("additional");
            assert_eq!(
                application
                    .import_payroll_documents(&zip_path, None)
                    .unwrap()
                    .supplements_imported,
                0
            );
            let documents = repository.documents_for_pa(pa.id).unwrap();
            assert_eq!(documents.len(), 1);
            assert_eq!(documents[0].id, id);
            assert_ne!(
                documents[0].delivery_state,
                crate::payroll_timesheet_email_repository::EmailDeliveryState::Unsent
            );
        }
    }

    #[test]
    fn imported_p45_keeps_former_pa_access_without_changing_employment_or_timesheet_scope() {
        use std::io::Write;
        let (dir, mut application, _, current) = employment_period_fixture();
        application.context.config.folders.payslip_folder = dir.path().join("payslips");
        application
            .context
            .config
            .folders
            .payroll_information_folder = dir.path().join("info");
        let before = format!(
            "{:?}",
            application.personal_assistant_repository.get_all().unwrap()
        );
        let pa = application
            .personal_assistant_repository
            .get_all()
            .unwrap()
            .into_iter()
            .find(|pa| pa.id == 1)
            .unwrap();
        let zip_path = dir.path().join("return.zip");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zip_path).unwrap());
        for name in [
            format!("Provider - P45 for {} {}.pdf", pa.first_name, pa.surname),
            format!("P60 for {} {}.pdf", pa.first_name, pa.surname),
        ] {
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"%PDF-1.4 document").unwrap();
        }
        zip.finish().unwrap();
        application
            .import_payroll_return(&zip_path, &current)
            .unwrap();
        let mut app = DirectPaymentApp::new(application);

        app.operational_payroll_period.select(&current, None);
        assert!(!app
            .selected_period_assistants()
            .unwrap()
            .iter()
            .any(|pa| pa.id == 1));
        assert!(app
            .payslip_email_assistants()
            .unwrap()
            .iter()
            .any(|pa| pa.id == 1));
        app.begin_email_batch(PayrollEmailKind::Payslip);
        assert_eq!(
            app.pending_email_batch.as_ref().unwrap().stage,
            EmailBatchNoteStage::ReconcileSupplements
        );
        assert!(!app
            .pending_email_batch
            .as_ref()
            .unwrap()
            .selected_personal_assistant_ids
            .contains(&1));
        assert_eq!(app.unknown_supplements().unwrap().len(), 2);
        reconcile_test_supplements(&app.application);
        app.continue_after_reconciliation().unwrap();
        assert!(
            app.unsent_payslip_documents(&pa, &current)
                .unwrap()
                .paths
                .len()
                == 2
        );
        app.begin_email_batch(PayrollEmailKind::Timesheet);
        assert!(!app
            .pending_email_batch
            .as_ref()
            .unwrap()
            .selected_personal_assistant_ids
            .contains(&1));
        assert_eq!(
            before,
            format!(
                "{:?}",
                app.application
                    .personal_assistant_repository
                    .get_all()
                    .unwrap()
            )
        );
        assert!(app
            .application
            .payroll_timesheet_repository
            .get_all_for_cycle(&current.payroll_year, current.cycle_number)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn feature3_current_lists_hide_departed_but_retain_historical_timesheet_sending() {
        let (_dir, application, historical, _) = employment_period_fixture();
        application.payroll_timesheet_email_repository.connection.execute_batch(
            "UPDATE personal_assistants SET email='assistant@example.test'; UPDATE employers SET email='employer@example.test';").unwrap();
        let mut app = DirectPaymentApp::new(application);
        app.operational_payroll_period.select(&historical, None);
        app.payroll_timesheet_screen = load_period_for_eligibility_test(&app.application, &historical);
        assert_eq!(app.generate_payroll_timesheets().unwrap(), 4);
        let count = app.application.payroll_timesheet_repository.get_all_for_cycle(&historical.payroll_year, historical.cycle_number).unwrap().len();
        assert_eq!(app.email_assistants(PayrollEmailKind::Timesheet).unwrap().iter().map(|pa|pa.id).collect::<Vec<_>>(), vec![5]);
        app.begin_email_batch(PayrollEmailKind::Timesheet);
        assert_eq!(app.pending_email_batch.as_ref().unwrap().choices.iter().map(|c|c.id).collect::<Vec<_>>(), vec![5]);
        assert_eq!(app.pending_email_batch.as_ref().unwrap().selected_personal_assistant_ids, vec![5]);

        app.begin_retained_timesheet_batch();
        let batch = app.pending_email_batch.as_mut().unwrap();
        assert_eq!(batch.choices.iter().map(|c|c.id).collect::<Vec<_>>(), vec![1,3,5,8]);
        assert!(batch.choices.iter().all(|c|c.available && c.intent.is_some()));
        assert!(batch.selected_personal_assistant_ids.is_empty());
        // The employer can deliberately select a departed PA's retained PDF.
        batch.selected_personal_assistant_ids = vec![1];
        batch.confirm_selection();
        assert_eq!(batch.selected_personal_assistant_ids, vec![1]);
        let db = crate::payroll_evidence::open(&app.application).unwrap();
        assert_eq!(db.query_row("SELECT COUNT(*) FROM timesheet_delivery_attempts",[],|r|r.get::<_,i64>(0)).unwrap(),0);
        assert_eq!(db.query_row("SELECT COUNT(*) FROM payroll_submissions",[],|r|r.get::<_,i64>(0)).unwrap(),0);
        assert_eq!(app.application.payroll_timesheet_repository.get_all_for_cycle(&historical.payroll_year, historical.cycle_number).unwrap().len(), count);

        app.begin_email_batch(PayrollEmailKind::Timesheet);
        assert!(app.pending_email_batch.as_ref().unwrap().choices.iter().all(|c|c.id==5));
        // A status change after selection is rejected before a send attempt.
        db.execute("UPDATE personal_assistants SET employment_status='Inactive' WHERE id=5",[]).unwrap();
        let fresh = crate::personal_assistant_repository::PersonalAssistantRepository::get_by_id_on(&db,5).unwrap();
        let error = app.email_timesheet_intent(&historical,&fresh,app.pending_email_batch.as_ref().unwrap()).unwrap_err();
        assert!(error.to_string().contains("PA status changed"));
        assert_eq!(db.query_row("SELECT COUNT(*) FROM timesheet_delivery_attempts",[],|r|r.get::<_,i64>(0)).unwrap(),0);
    }

    #[test]
    fn feature3_final_p45_is_deliberate_and_does_not_restore_departed_recipients() {
        let (dir, mut application, _, _) = employment_period_fixture();
        application.context.config.folders.payroll_information_folder = dir.path().join("info");
        application.payroll_timesheet_email_repository.connection.execute_batch(
            "UPDATE personal_assistants SET email='assistant@example.test'; UPDATE employers SET email='employer@example.test';").unwrap();
        let pa = application.personal_assistant_repository.get_all().unwrap().remove(0);
        let path = dir.path().join(format!("P45 for {} {}.pdf",pa.first_name,pa.surname));
        std::fs::write(&path,b"%PDF-1.4 synthetic final document").unwrap();
        application.import_payroll_documents(&path,None).unwrap();
        let mut app = DirectPaymentApp::new(application);
        app.operational_payroll_period.selected = None;
        assert_eq!(app.payslip_email_assistants().unwrap().iter().map(|pa|pa.id).collect::<Vec<_>>(),vec![pa.id]);
        assert_eq!(app.unknown_supplements().unwrap().len(),1);

        assert_eq!(app.unknown_supplements().unwrap().len(),1);
        reconcile_test_supplements(&app.application);
        app.begin_email_batch(PayrollEmailKind::Payslip);
        assert!(app.pending_email_batch.as_ref().unwrap().selected_personal_assistant_ids.is_empty());
        assert!(app.pending_email_batch.as_ref().unwrap().choices.iter().any(|c|c.id==pa.id && c.available));
        let approval = app.payslip_approval(pa.id,None).unwrap();
        assert_eq!(approval.bundle.document_ids.len(),1);
        assert_eq!(approval.bundle.email_types,vec!["p45"]);
        assert_eq!(app.application.payroll_timesheet_email_repository.connection.query_row("SELECT COUNT(*) FROM payroll_bundle_attempts",[],|r|r.get::<_,i64>(0)).unwrap(),0);

        assert_eq!(app.payslip_email_assistants().unwrap().iter().map(|pa|pa.id).collect::<Vec<_>>(),vec![pa.id]);
        assert!(app.payslip_approval(pa.id,None).is_ok());
        assert_eq!(app.application.payroll_timesheet_email_repository.documents_for_pa(pa.id).unwrap().len(),1);
        assert_eq!(app.application.personal_assistant_repository.get_all().unwrap()[0].employment_status.as_deref(),Some("Inactive"));
        // Active status with an elapsed leaving date is still departed.
        let mut past_leaver = pa.clone();
        past_leaver.employment_status = Some("Active".into());
        past_leaver.leaving_date = Some("01/01/2000".into());
        assert!(!DirectPaymentApp::current_email_pa(&past_leaver));
        past_leaver.leaving_date = None;
        assert!(DirectPaymentApp::current_email_pa(&past_leaver));
        past_leaver.employment_status = None;
        assert!(!DirectPaymentApp::current_email_pa(&past_leaver));
    }

    #[test]
    fn dashboard_email_batches_and_generation_share_period_eligibility() {
        let (_dir, application, historical, current) = employment_period_fixture();
        application
            .payroll_timesheet_email_repository
            .connection
            .execute_batch("UPDATE personal_assistants SET email='pa@example.test'")
            .unwrap();
        let mut app = DirectPaymentApp::new(application);

        for (schedule, expected) in [(&historical, vec![1, 3, 5, 8]), (&current, vec![2, 4, 5])] {
            app.operational_payroll_period.select(schedule, None);
            let selected = app.selected_period_assistants().unwrap();
            assert_eq!(selected.iter().map(|p| p.id).collect::<Vec<_>>(), expected);
            assert_eq!(selected.len(), expected.len());
            // Selection/preview/counting must not create payroll records.
            assert!(app
                .application
                .payroll_timesheet_repository
                .get_all_for_cycle(&schedule.payroll_year, schedule.cycle_number)
                .unwrap()
                .is_empty());
            for kind in [PayrollEmailKind::Timesheet, PayrollEmailKind::Payslip] {
                app.begin_email_batch(kind);
                let pending = app.pending_email_batch.as_ref().unwrap();
                if matches!(kind, PayrollEmailKind::Timesheet) {
                    assert_eq!(
                        pending.choices.iter().map(|p| p.id).collect::<Vec<_>>(),
                        selected.iter().filter(|pa|pa.is_currently_active()).map(|pa|pa.id).collect::<Vec<_>>()
                    );
                    assert!(pending.selected_personal_assistant_ids.is_empty());
                    assert!(pending.choices.iter().all(|p| !p.available));
                } else {
                    assert_eq!(
                        pending.choices.iter().map(|p| p.id).collect::<Vec<_>>(),
                        selected.iter().filter(|pa|pa.is_currently_active()).map(|pa|pa.id).collect::<Vec<_>>()
                    );
                    // Employment eligibility alone is not a sendable document.
                    assert!(pending.selected_personal_assistant_ids.is_empty());
                    assert!(pending
                        .choices
                        .iter()
                        .all(|p| !p.available && p.detail == "No unsent documents available"));
                    assert_eq!(pending.stage, EmailBatchNoteStage::ChooseAdditionalNote);
                }
                app.clear_pending_email_batch();
            }
            app.payroll_timesheet_screen =
                load_period_for_eligibility_test(&app.application, schedule);
            assert_eq!(app.generate_payroll_timesheets().unwrap(), expected.len());
            app.begin_email_batch(PayrollEmailKind::Timesheet);
            assert_eq!(
                app.pending_email_batch
                    .as_ref()
                    .unwrap()
                    .selected_personal_assistant_ids,
                selected.iter().filter(|pa| DirectPaymentApp::current_email_pa(pa)).map(|pa| pa.id).collect::<Vec<_>>()
            );
            app.clear_pending_email_batch();
            let records = app
                .application
                .payroll_timesheet_repository
                .get_all_for_cycle(&schedule.payroll_year, schedule.cycle_number)
                .unwrap();
            assert_eq!(records.len(), expected.len());
            for record in records {
                assert!(expected.contains(&record.personal_assistant_id));
                assert_eq!(
                    app.application
                        .payroll_worked_item_repository
                        .snapshot_metadata(record.id)
                        .unwrap()
                        .unwrap()
                        .state,
                    SnapshotState::Candidate
                );
            }
        }
    }

    #[test]
    fn stored_out_of_overlap_payroll_remains_eligible_for_regeneration_without_changing_settlement()
    {
        let (_dir, application, historical, _) = employment_period_fixture();
        let mut app = DirectPaymentApp::new(application);

        app.operational_payroll_period.select(&historical, None);
        app.payroll_timesheet_screen =
            load_period_for_eligibility_test(&app.application, &historical);
        app.application
            .payroll_timesheet_email_repository
            .mark_sent(
                1,
                &historical.payroll_year,
                historical.cycle_number,
                "payslip",
                "2026-09-04T10:00:00Z",
            )
            .unwrap();
        let db = crate::database::open(&app.application.context.environment.database_path).unwrap();
        db.execute("UPDATE personal_assistants SET start_date='01/01/2027',leaving_date='01/02/2027' WHERE id=1", []).unwrap();
        let records_before = app
            .application
            .payroll_timesheet_repository
            .get_all_for_cycle(&historical.payroll_year, historical.cycle_number)
            .unwrap();
        assert_eq!(
            app.selected_period_assistants()
                .unwrap()
                .iter()
                .map(|p| p.id)
                .collect::<Vec<_>>(),
            vec![1, 3, 5, 8]
        );
        app.begin_retained_timesheet_batch();
        let pending = app.pending_email_batch.as_ref().unwrap();
        assert!(pending.choices.iter().any(|p| p.id == 1 && !p.available));
        assert!(!pending.selected_personal_assistant_ids.contains(&1));
        assert_eq!(app.generate_payroll_timesheets().unwrap(), 4);
        assert_eq!(
            app.application
                .payroll_timesheet_repository
                .get_all_for_cycle(&historical.payroll_year, historical.cycle_number)
                .unwrap()
                .iter()
                .map(|r| r.id)
                .collect::<Vec<_>>(),
            records_before.iter().map(|r| r.id).collect::<Vec<_>>()
        );
        let settled = records_before
            .iter()
            .find(|r| r.personal_assistant_id == 1)
            .unwrap();
        assert!(app
            .application
            .payroll_worked_item_repository
            .snapshot_metadata(settled.id)
            .unwrap()
            .is_some());
        assert_eq!(
            crate::payroll_evidence::lifecycle::stage(&db, settled).unwrap(),
            crate::payroll_evidence::lifecycle::Stage::Settled
        );
    }
}

include!("payroll_production_workflow.rs");

#[cfg(test)]
mod stage7_view_tests {
    use super::*;
    fn text(shape:&egui::Shape,out:&mut String){match shape{egui::Shape::Text(t)=>{out.push_str(&t.galley.job.text);out.push('\n');},egui::Shape::Vec(v)=>{for s in v{text(s,out)}},_=>{}}}
    #[test]
    fn stage7_raw_effective_view_renders_authoritative_duration_and_review_controls() {
        let(_dir,app)=crate::payroll_timesheet_screen::tests::test_application();
        app.repository.connection().execute("INSERT INTO personal_assistants(id,first_name,surname) VALUES(1,'Example','PA')",[]).unwrap();
        app.repository.insert(&TimesheetEntry{id:0,pa_name:"Example PA".into(),personal_assistant_id:Some(1),start_time:"2 April 2026 at 09:00".into(),end_time:"2 April 2026 at 10:00".into(),break_minutes:0,worked_minutes:60,hourly_rate:12.0,amount:12.0,notes:Some("original note".into())}).unwrap();
        let db=app.repository.connection();let snapshot=crate::imported_hours::snapshot(db,1).unwrap();
        let change=crate::imported_hours::Change::Edit(crate::repository::TimesheetCorrectionProposal{start_time:"2026-04-02T09:00".into(),end_time:"2026-04-02T11:00".into(),break_minutes:5,worked_minutes:97,notes:Some("effective note".into())});
        let review=crate::imported_hours::review(db,&snapshot,&change).unwrap();crate::imported_hours::apply(db,&snapshot,&change,"UI evidence",&review.signature,false).unwrap();
        let raw=app.get_timesheets().unwrap();let original=raw.clone();let context=egui::Context::default();let mut imported_ui=crate::imported_hours_ui::ImportedHoursUi::default();
        let mut labels=String::new();for _ in 0..2{let output=context.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(1900.0,900.0))),..Default::default()},|ctx|{egui::CentralPanel::default().show(ctx,|ui|{draw_timesheets(ui,&raw,&mut TimesheetSortState::default(),&mut None,&mut true,&Err("test scope".into()),&app,&mut imported_ui);});});labels.clear();for s in &output.shapes{text(&s.shape,&mut labels);}}
        assert!(labels.contains("Edit / review…"));
        // Narrow windows retain a reachable review action and horizontal scrolling.
        let output=context.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(900.0,900.0))),..Default::default()},|ctx|{egui::CentralPanel::default().show(ctx,|ui|{draw_timesheets(ui,&raw,&mut TimesheetSortState::default(),&mut None,&mut true,&Err("test scope".into()),&app,&mut imported_ui);});});
        let mut narrow=String::new();for s in &output.shapes{text(&s.shape,&mut narrow);}assert!(narrow.contains("Edit / review…"));
        assert!(labels.contains("1h 0m"));assert!(labels.contains("worked 97m"));assert!(labels.contains("break 5m"));assert!(labels.contains("Revert to original"));assert!(labels.contains("Exclude"));assert_eq!(app.get_timesheets().unwrap(),original);
    }
}

fn read_about_schema_version(path: &std::path::Path) -> String {
    crate::database::open_read_only(path)
        .and_then(|connection| {
            connection.query_row("SELECT version FROM schema_version LIMIT 1", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .map(|version| version.to_string())
        .unwrap_or_else(|_| "unavailable".into())
}

#[cfg(all(test, unix))]
mod about_database_tests {
    use super::read_about_schema_version;
    use crate::database::about_read_only_tests::fixture_dir;

    #[test]
    fn about_displays_existing_schema_without_migration() {
        let dir = fixture_dir();
        let path = dir.path().join("synthetic.sqlite");
        drop(crate::private_storage::create_new(&path).unwrap());
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE schema_version(version INTEGER); INSERT INTO schema_version VALUES(7);",
        )
        .unwrap();
        db.close().unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(read_about_schema_version(&path), "7");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn about_preserves_unavailable_on_open_and_query_failure() {
        let dir = fixture_dir();
        let path = dir.path().join("synthetic.sqlite");
        assert_eq!(read_about_schema_version(&path), "unavailable");
        assert!(!path.exists());
        drop(crate::private_storage::create_new(&path).unwrap());
        rusqlite::Connection::open(&path).unwrap().close().unwrap();
        // Prove the fallback is a query failure, not an admission refusal.
        let reader = crate::database::open_read_only(&path).unwrap();
        assert!(reader.prepare("SELECT version FROM schema_version").is_err());
        reader.close().unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(read_about_schema_version(&path), "unavailable");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

#[cfg(all(test, windows))]
mod about_windows_database_tests {
    use super::read_about_schema_version;

    #[test]
    fn about_windows_unavailable_preserves_missing_and_refused_database() {
        let root = crate::private_storage::tempdir().unwrap();
        let path = root.path().join("synthetic.sqlite");
        assert_eq!(read_about_schema_version(&path), "unavailable");
        assert!(!path.exists());
        crate::private_storage::write_new(&path, b"").unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TABLE schema_version(version INTEGER); INSERT INTO schema_version VALUES(7);",
        )
        .unwrap();
        db.close().unwrap();
        let before = std::fs::read(&path).unwrap();
        assert_eq!(read_about_schema_version(&path), "7");
        let link=root.path().join("controlled-junction");
        let output=std::process::Command::new("powershell.exe")
            .args(["-NoProfile","-NonInteractive","-Command","$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path $env:DPT_LINK -Target $env:DPT_TARGET | Out-Null"])
            .env("DPT_LINK",&link).env("DPT_TARGET",root.path()).output().unwrap();
        assert!(output.status.success(),"Synthetic junction creation failed");
        assert!(crate::database::open_read_only(&link.join("synthetic.sqlite")).is_err());
        assert_eq!(read_about_schema_version(&link.join("synthetic.sqlite")), "unavailable");
        std::fs::remove_dir(&link).unwrap(); // Remove only the synthetic link.
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }
}

fn email_body_editor(ui: &mut egui::Ui, heading: &str, id: &str, body: &mut String) -> egui::Response {
    if !heading.is_empty() {
        ui.heading(heading);
    }
    egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(130.0)
        .min_scrolled_height(130.0)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(body)
                    .desired_width(ui.available_width())
                    .desired_rows(6),
            )
        }).inner
}

fn email_config_fingerprint(config: &crate::config::AppConfig) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    // Store only a change-detection fingerprint, never a duplicate password string.
    serde_json::to_vec(&config.email)
        .unwrap_or_default()
        .hash(&mut hash);
    // Runtime-only dirty tracking: serialization intentionally excludes secrets.
    config.email.smtp_password.hash(&mut hash);
    config.payroll.email_subject_format.hash(&mut hash);
    config.payroll.timesheet_email_body.hash(&mut hash);
    config.payroll.payslip_email_body.hash(&mut hash);
    hash.finish()
}

// Keep server, port and username on one row. Only exceptionally narrow
// windows need horizontal scrolling; ordinary windows use their actual width.
fn email_settings_row(ui: &mut egui::Ui, id: &str, contents: impl FnOnce(&mut egui::Ui, f32)) {
    let width = ui.available_width().max(360.0);
    egui::ScrollArea::horizontal().id_salt(id).show(ui, |ui| {
        ui.set_width(width);
        ui.horizontal(|ui| contents(ui, width));
    });
}

fn unavailable_email_actions(ui: &mut egui::Ui, test: bool) {
    ui.add_enabled(false, egui::Button::new("Personal Assistant unavailable"));
    ui.horizontal_wrapped(|ui| {
        for label in if test { ["Test Timesheet Email","Test Payslip Email"] } else { ["Preview Timesheet Email","Preview Payslip Email"] } {
            ui.add_enabled(false,egui::Button::new(label)).on_disabled_hover_text("An eligible Personal Assistant and document are required; the standalone action above is independent.");
        }
    });
}

#[cfg(test)]
mod standalone_email_ui_tests {
    use super::*;
    #[test]
    fn changing_selection_removes_large_batch_acknowledgement() {
        let mut batch=PendingEmailBatch {
            kind:PayrollEmailKind::Payslip,stage:EmailBatchNoteStage::SelectRecipients,
            selected_personal_assistant_ids:(1..=12).collect(),choices:Vec::new(),retained_timesheets:false,employment:Default::default(),
            payroll_period:None,operational_selection_revision:0,
            approved:Default::default(),approved_selection:Vec::new(),approved_bundles:Default::default(),approved_settings:String::new(),approved_holidays:None,
            resend_acknowledged:true,volume_acknowledged:true,
        };
        batch.confirm_selection();assert!(!batch.volume_acknowledged);
        assert!(crate::email_send_policy::validate_batch(batch.selected_personal_assistant_ids.len(),batch.volume_acknowledged).is_err());
    }

    #[test]
    fn email_config_signature_and_department_save_colours_reset_on_success() {
        use crate::gui_controls::acceptance::{frame,click};
        let (_dir,application)=crate::payroll_timesheet_screen::tests::test_application();
        application.personal_assistant_repository.connection.execute("INSERT INTO employers(id,name) VALUES(1,'Synthetic employer')",[]).unwrap();
        application.personal_assistant_repository.connection.execute("INSERT OR IGNORE INTO payroll_provider(id,name) VALUES(1,'Synthetic provider')",[]).unwrap();
        let mut app=DirectPaymentApp::new(application);let ctx=egui::Context::default();
        assert!(!frame(&ctx,vec![],|ui|app.draw_save_email_settings_button(ui),"Save Email Settings").1);
        app.application.context.config.email.test_sender_address="synthetic@example.test".into();
        let(pos,blue)=frame(&ctx,vec![],|ui|app.draw_save_email_settings_button(ui),"Save Email Settings");assert!(blue);
        click(&ctx,pos,|ui|app.draw_save_email_settings_button(ui),"Save Email Settings");
        assert!(!frame(&ctx,vec![],|ui|app.draw_save_email_settings_button(ui),"Save Email Settings").1);
        app.email_settings_employer=app.application.employer_repository.get_all().unwrap().into_iter().next();
        app.email_signature_saved=app.email_settings_employer.as_ref().unwrap().email_signature.clone();
        assert!(!frame(&ctx,vec![],|ui|app.draw_email_signature_editor(ui),"Save Employer Email Signature").1);
        app.email_settings_employer.as_mut().unwrap().email_signature=Some("Synthetic signature".into());
        let(pos,blue)=frame(&ctx,vec![],|ui|app.draw_email_signature_editor(ui),"Save Employer Email Signature");assert!(blue);
        click(&ctx,pos,|ui|app.draw_email_signature_editor(ui),"Save Employer Email Signature");
        assert!(!frame(&ctx,vec![],|ui|app.draw_email_signature_editor(ui),"Save Employer Email Signature").1);
        app.email_settings_payroll_provider=app.application.payroll_provider_repository.get().unwrap();
        app.email_provider_saved=app.email_settings_payroll_provider.as_ref().unwrap().payroll_department_email.clone();
        assert!(!frame(&ctx,vec![],|ui|app.draw_email_options_tab(ui),"Save Payroll Department Email").1);
        app.email_settings_payroll_provider.as_mut().unwrap().payroll_department_email=Some("synthetic@example.test".into());
        let(pos,blue)=frame(&ctx,vec![],|ui|app.draw_email_options_tab(ui),"Save Payroll Department Email");assert!(blue);
        click(&ctx,pos,|ui|app.draw_email_options_tab(ui),"Save Payroll Department Email");
        assert!(!frame(&ctx,vec![],|ui|app.draw_email_options_tab(ui),"Save Payroll Department Email").1);
    }

    #[test]
    fn document_tests_default_to_synthetic_and_require_a_separate_review() {
        let (_dir,application)=crate::payroll_timesheet_screen::tests::test_application();
        let mut app=DirectPaymentApp::new(application);
        assert!(!app.real_document_tests && app.pending_document_test.is_none());
        let ctx=egui::Context::default();
        let output=ctx.run(Default::default(),|ctx|{egui::CentralPanel::default().show(ctx,|ui|app.draw_test_timesheet_email_action(ui));});
        let text=format!("{:?}",output.shapes);
        assert!(text.contains("Safe default"));
        assert!(!app.smtp_test.pending() && app.document_test_message.is_none());
    }

    #[test]
    fn smtp_feedback_lifecycle_startup_navigation_and_single_completion() {
        use eframe::App;
        let (_directory, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        let email = &mut app.application.context.config.email;
        email.smtp_transport = "SMTP Server".into();
        email.smtp_host = "smtp.example.invalid".into();
        email.smtp_port = 587;
        email.smtp_username = "synthetic@example.invalid".into();
        email.smtp_password = "synthetic password".into();
        email.payroll_test_email_address = "recipient@example.invalid".into();
        app.smtp_test.forbid_real_start_for_test();
        let ready = app.status_message.clone();
        assert!(ready.starts_with("Application ready."));
        assert!(!app.smtp_test.pending());
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        let draw = |app: &mut DirectPaymentApp, frame: &mut eframe::Frame, events| {
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(1100.0,1000.0))),
                events, ..Default::default()
            }, |ctx| app.update(ctx,frame));
            let mut labels = Vec::new();
            for shape in &output.shapes { positioned_text(&shape.shape,&mut labels); }
            labels
        };
        let mut labels = Vec::new();
        for _ in 0..3 { labels=draw(&mut app,&mut frame,vec![]); }
        // Exercise the real header click and update/render paths, not a direct
        // screen assignment. Any attempted SMTP start panics before networking.
        let pos = labels.iter().find(|(s,_)|s=="Email Settings").unwrap().1.center();
        for pressed in [true,false] {
            draw(&mut app,&mut frame,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton {
                pos,button:egui::PointerButton::Primary,pressed,modifiers:egui::Modifiers::default(),
            }]);
        }
        assert!(app.active_screen==ActiveScreen::EmailSettings);
        for _ in 0..5 { draw(&mut app,&mut frame,vec![]); }
        assert_eq!(app.status_message,ready);
        assert!(!app.smtp_test.pending());
        let (wake,completion)=std::sync::mpsc::channel();
        app.smtp_test.start_mock(||Ok(()),move || {wake.send(()).unwrap();}).unwrap();
        completion.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        draw(&mut app,&mut frame,vec![]);
        let accepted=app.status_message.clone();
        assert_eq!(accepted,"SMTP accepted the test email. Inbox receipt is not established.");
        assert!(!app.smtp_test.pending());
        // A completed result leaves feedback visible in the same process,
        // across navigation, without producing another completion or send.
        for screen in [ActiveScreen::Dashboard,ActiveScreen::EmailSettings] {
            app.active_screen=screen;
            for _ in 0..3 { draw(&mut app,&mut frame,vec![]); }
            assert_eq!(app.status_message,accepted);
            assert!(!app.smtp_test.pending());
        }
        app.status_message="Different feedback".into();
        app.poll_smtp_test();
        assert_eq!(app.status_message,"Different feedback");
        // A new GUI instance with the same application/profile does not inherit
        // the old GUI status or its completion channel.
        let mut fresh=DirectPaymentApp::new(app.application);
        fresh.smtp_test.forbid_real_start_for_test();
        assert!(fresh.status_message.starts_with("Application ready."));
        fresh.poll_smtp_test();
        assert!(!fresh.smtp_test.pending());
        assert!(!fresh.status_message.contains("SMTP accepted"));
    }

    #[test]
    fn advanced_smtp_is_collapsed_and_toggling_preserves_sender_without_saving() {
        let (_directory, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        app.application.context.config.email.test_sender_address = "saved-sender@example.invalid".into();
        let config_path = app.application.context.environment.data_dir.join("config.toml");
        app.application.save_config().unwrap(); // Synthetic profile only.
        let disk_before = std::fs::read(&config_path).unwrap();
        let fingerprint = email_config_fingerprint(&app.application.context.config);
        let before: i64 = app.application.payroll_timesheet_email_repository.connection
            .query_row("SELECT total_changes()", [], |r| r.get(0)).unwrap();
        app.email_settings_tab = crate::email_settings::EmailSettingsTab::Test;
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let size = egui::vec2(1100.0, 1200.0);
        let mut labels = Vec::new();
        for _ in 0..3 { labels = page_frame(&mut app,&ctx,size,vec![]); }
        assert!(!labels.iter().any(|(s,_)| s == "Explicit Test Sender"));
        for expanded in [true,false,true] {
            let pos = labels.iter().find(|(s,_)| s == "Advanced SMTP Options").unwrap().1.center();
            for pressed in [true,false] {
                page_frame(&mut app,&ctx,size,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton {
                    pos,button:egui::PointerButton::Primary,pressed,modifiers:egui::Modifiers::default(),
                }]);
            }
            for _ in 0..3 { labels = page_frame(&mut app,&ctx,size,vec![]); }
            assert_eq!(labels.iter().any(|(s,_)| s == "Explicit Test Sender"),expanded);
            assert_eq!(labels.iter().any(|(s,_)| s == "saved-sender@example.invalid"),expanded);
            assert_eq!(email_config_fingerprint(&app.application.context.config),fingerprint);
            assert_eq!(std::fs::read(&config_path).unwrap(),disk_before);
            assert!(!app.smtp_test.pending());
        }
        // The expanded editor remains editable without implicitly saving.
        let pos = labels.iter().find(|(s,_)| s == "saved-sender@example.invalid").unwrap().1.center();
        for pressed in [true,false] {
            page_frame(&mut app,&ctx,size,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton {
                pos,button:egui::PointerButton::Primary,pressed,modifiers:egui::Modifiers::default(),
            }]);
        }
        page_frame(&mut app,&ctx,size,vec![egui::Event::Text("x".into())]);
        assert_ne!(app.application.context.config.email.test_sender_address,"saved-sender@example.invalid");
        assert_eq!(std::fs::read(&config_path).unwrap(),disk_before);
        assert_eq!(before, app.application.payroll_timesheet_email_repository.connection
            .query_row::<i64,_,_>("SELECT total_changes()", [], |r| r.get(0)).unwrap());
    }

    #[test]
    fn configuration_test_uses_payroll_only_and_blocks_duplicates() {
        let (_directory, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        let email = &mut app.application.context.config.email;
        email.smtp_transport = "SMTP Server".into();
        email.smtp_host = "smtp.example.invalid".into();
        email.smtp_port = 587;
        email.smtp_username = "sender@example.invalid".into();
        email.smtp_password = "synthetic password".into();
        email.payroll_test_email_address = "payroll@example.invalid".into();
        email.pa_test_email_address = "pa@example.invalid".into();
        let before: i64 = app.application.payroll_timesheet_email_repository.connection
            .query_row("SELECT total_changes()", [], |r| r.get(0)).unwrap();
        let ctx = egui::Context::default();
        let frame = |app: &mut DirectPaymentApp, events| {
            let mut enabled = false;
            let output = ctx.run(egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(650.0,700.0))),
                events, ..Default::default()
            }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| {
                enabled = app.draw_standalone_test_email(ui).enabled();
            }); });
            let mut labels = Vec::new();
            for shape in &output.shapes { positioned_text(&shape.shape, &mut labels); }
            (labels,enabled)
        };
        let mut labels = Vec::new();
        for _ in 0..3 { let result=frame(&mut app,vec![]);labels=result.0;assert!(result.1); }
        let buttons: Vec<_>=labels.iter().filter(|(s,_)|s=="Send Test Email").collect();
        assert_eq!(buttons.len(),1);
        let payroll=buttons[0].1;
        let address=labels.iter().find(|(s,_)|s=="payroll@example.invalid").unwrap().1;
        assert!(address.top()>payroll.bottom());
        assert!(!labels.iter().any(|(s,_)|s=="Send Payroll Test Email" || s=="Send PA Test Email" || s=="pa@example.invalid"));
        assert!(!app.smtp_test.pending(),"Rendering a valid button must never send");
        app.application.context.config.email.pa_test_email_address="invalid".into();
        assert!(frame(&mut app,vec![]).1,"PA address is not a configuration-test prerequisite");
        app.application.context.config.email.pa_test_email_address="pa@example.invalid".into();
        app.application.context.config.email.payroll_test_email_address.clear();
        assert!(!frame(&mut app,vec![]).1);
        app.application.context.config.email.payroll_test_email_address="payroll@example.invalid".into();
        app.application.context.config.email.smtp_password.clear();
        assert!(!frame(&mut app,vec![]).1);
        app.application.context.config.email.smtp_password="synthetic password".into();
        let (release,wait)=std::sync::mpsc::channel();
        let (wake,completion)=std::sync::mpsc::channel();
        app.smtp_test.start_mock(move || {wait.recv().unwrap();Ok(())}, move || {wake.send(()).unwrap();}).unwrap();
        assert!(!frame(&mut app,vec![]).1);
        for pos in [payroll.center()] {
            for pressed in [true,false] {
                frame(&mut app,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton {
                    pos,button:egui::PointerButton::Primary,pressed,modifiers:egui::Modifiers::default(),
                }]);
            }
        }
        release.send(()).unwrap();completion.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
        app.poll_smtp_test();
        assert!(app.status_message.contains("SMTP accepted"));
        assert!(app.status_message.contains("Inbox receipt is not established"));
        assert!(frame(&mut app,vec![]).1);
        assert_eq!(app.application.context.config.email.pa_test_email_address,"pa@example.invalid");
        let after: i64 = app.application.payroll_timesheet_email_repository.connection
            .query_row("SELECT total_changes()", [], |r| r.get(0)).unwrap();
        assert_eq!(before,after);
    }
    fn page_frame(app: &mut DirectPaymentApp, ctx: &egui::Context, size: egui::Vec2, events: Vec<egui::Event>) -> Vec<(String, egui::Rect)> {
        let output = ctx.run(egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
            events, ..Default::default()
        }, |ctx| { egui::CentralPanel::default().show(ctx, |ui| { app.draw_email_settings_page(ui); }); });
        let mut labels = Vec::new();
        for shape in &output.shapes { positioned_text(&shape.shape, &mut labels); }
        labels
    }

    #[test]
    fn fixed_email_footer_saves_shared_drafts_from_every_tab_and_remains_visible() {
        use crate::email_settings::EmailSettingsTab;
        let (_directory, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        let ctx = egui::Context::default();
        let size = egui::vec2(1100.0, 900.0);
        for tab in EmailSettingsTab::ALL {
            app.email_settings_tab = tab;
            let body = format!("Saved from {}", tab.label());
            app.application.context.config.payroll.timesheet_email_body = body.clone();
            let labels = settled_page(&mut app, &ctx, size);
            let saves: Vec<_> = labels.iter().filter(|(s,_)| s == "Save Email Settings").collect();
            assert_eq!(saves.len(), 1);
            assert!(saves[0].1.top() > 650.0 && saves[0].1.bottom() < size.y);
            let pos = saves[0].1.center();
            click_page(&mut app, &ctx, size, pos);
            assert!(app.status_message.starts_with("Email settings and templates saved."));
            assert_eq!(app.email_saved_fingerprint, email_config_fingerprint(&app.application.context.config));
            let loaded = crate::config::AppConfig::load(&app.application.context.environment.data_dir.join("config.toml")).unwrap();
            assert_eq!(loaded.payroll.timesheet_email_body, body);
        }
        for size in [egui::vec2(1000.0,800.0),egui::vec2(600.0,500.0),egui::vec2(400.0,400.0)] {
            let mut save_y: Option<f32> = None;
            for tab in EmailSettingsTab::ALL {
                app.email_settings_tab = tab;
                let labels = settled_page(&mut app, &ctx, size);
                for name in [&app.status_message[..], "Save Email Settings", "Dashboard", "Personal Assistant Maintenance", "Exit"] {
                    let rect = labels.iter().find(|(s,_)| s == name).unwrap_or_else(||panic!("Missing {name} at {size:?}")).1;
                    assert!(rect.top() >= 0.0 && rect.bottom() <= size.y && rect.right() <= size.x, "Clipped {name} on {tab:?} at {size:?}: {rect:?}");
                    if name == "Save Email Settings" {
                        if let Some(y) = save_y { assert!((y - rect.top()).abs() < 2.0, "Footer moved when switching tabs"); }
                        save_y = Some(rect.top());
                    }
                }
                assert!(!app.smtp_test.pending());
            }
        }
    }

    fn settled_page(app: &mut DirectPaymentApp, ctx: &egui::Context, size: egui::Vec2) -> Vec<(String, egui::Rect)> {
        let mut labels = Vec::new();
        for _ in 0..3 { labels = page_frame(app, ctx, size, vec![]); }
        labels
    }
    fn click_page(app: &mut DirectPaymentApp, ctx: &egui::Context, size: egui::Vec2, pos: egui::Pos2) {
        for pressed in [true, false] {
            page_frame(app, ctx, size, vec![egui::Event::PointerMoved(pos), egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default(),
            }]);
        }
    }

    fn positioned_text(shape: &egui::Shape, out: &mut Vec<(String, egui::Rect)>) {
        match shape {
            egui::Shape::Text(text) => out.push((text.galley.job.text.clone(),
                egui::Rect::from_min_size(text.pos, text.galley.size()))),
            egui::Shape::Vec(shapes) => for shape in shapes { positioned_text(shape, out); },
            _ => (),
        }
    }

    #[test]
    fn compact_smtp_rows_and_independent_test_preview_fit_the_tabs() {
        use crate::email_settings::{EmailSettingsTab, ExamplePreviewKind};
        let (_directory, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        app.application.context.config.email.select_transport("SMTP Server".into());
        app.application.context.config.email.smtp_host.clear();
        app.smtp_test.forbid_real_start_for_test();
        let ctx = egui::Context::default();
        let before: i64 = app.application.payroll_timesheet_email_repository.connection
            .query_row("SELECT total_changes()", [], |r| r.get(0)).unwrap();
        for width in [600.0,1000.0,1360.0] {
            app.email_settings_tab = EmailSettingsTab::Smtp;
            let labels = settled_page(&mut app, &ctx, egui::vec2(width,800.0));
            let rects: Vec<_> = ["Host", "Port", "Username"].iter().map(|name| labels.iter().find(|(s,_)| s==name).unwrap().1).collect();
            for rect in &rects {
                assert!((rect.center().y-rects[0].center().y).abs()<1.0);
                assert!(rect.right() < width);
            }
            for pair in rects.windows(2) { assert!(pair[0].right()<pair[1].left()); }
            assert!(!labels.iter().any(|(s,_)| s=="Payroll Test Address" || s=="Timesheet Email Body"));
            if width >= 1000.0 {
                let transport = labels.iter().find(|(s,_)|s=="Transport").unwrap().1;
                let security = labels.iter().find(|(s,_)|s=="SMTP security").unwrap().1;
                assert!((transport.center().y-security.center().y).abs()<1.0);
            }
        }
        let size = egui::vec2(1000.0,800.0);
        app.email_settings_tab = EmailSettingsTab::Test;
        let labels = settled_page(&mut app,&ctx,size);
        let send: Vec<_> = labels.iter().filter(|(s,_)|s=="Send Test Email").collect();
        let preview: Vec<_> = labels.iter().filter(|(s,_)|s=="Preview Email").collect();
        assert_eq!(send.len(),1); assert_eq!(preview.len(),1);
        assert!((send[0].1.center().y-preview[0].1.center().y).abs()<1.0);
        assert!(!labels.iter().any(|(s,_)|s=="Personal Assistant unavailable"));
        click_page(&mut app,&ctx,size,preview[0].1.center());
        assert!(app.example_preview_kind == ExamplePreviewKind::SmtpTest);
        assert!(app.example_preview.as_ref().unwrap().contains("SMTP Test"));
        assert!(app.example_preview_open.load(std::sync::atomic::Ordering::Relaxed));
        assert!(!app.smtp_test.pending());
        assert_eq!(before,app.application.payroll_timesheet_email_repository.connection.query_row::<i64,_,_>("SELECT total_changes()",[],|r|r.get(0)).unwrap());
    }

    fn app_with_email_editors() -> (crate::private_storage::PrivateTempDir, DirectPaymentApp) {
        let (dir, application) = crate::payroll_timesheet_screen::tests::test_application();
        application.payroll_timesheet_email_repository.connection.execute_batch(
            "INSERT INTO employers(name,email,email_signature) VALUES('Example','employer@example.invalid','Saved signature');
             INSERT INTO payroll_provider(name,payroll_department_email) VALUES('Example','saved-payroll@example.invalid');").unwrap();
        let mut app = DirectPaymentApp::new(application);
        app.load_email_setting_editors();
        app.smtp_test.forbid_real_start_for_test();
        (dir, app)
    }

    #[test]
    fn tab_clicks_preserve_every_draft_and_do_not_save_or_expose_credentials() {
        use crate::email_settings::EmailSettingsTab;
        let (_dir, mut app) = app_with_email_editors();
        app.application.save_config().unwrap();
        let path = app.application.context.environment.data_dir.join("config.toml");
        let disk = std::fs::read(&path).unwrap();
        let email = &mut app.application.context.config.email;
        email.smtp_transport = "SMTP Server".into();
        email.smtp_authentication = crate::config::SmtpAuthentication::MicrosoftOAuth2;
        email.smtp_host = "smtp-mail.outlook.com".into(); email.smtp_port=587;
        email.smtp_security = Some(crate::config::SmtpSecurity::RequiredStarttls);
        email.smtp_username = "fictional-test-only-identity-001@example.org".into();
        email.smtp_password = "SYNTHETIC_PRIVATE_PASSWORD".into();
        email.microsoft_client_id = "12345678-1234-1234-1234-123456789abc".into();
        email.microsoft_credential_ref = Some("oauth-v1-0123456789abcdef0123456789abcdef".into());
        email.smtp_credential_ref = Some("v1-0123456789abcdef0123456789abcdef".into());
        email.payroll_test_email_address="draft-payroll@example.invalid".into();
        email.pa_test_email_address="draft-pa@example.invalid".into();
        email.test_sender_address="draft-sender@example.invalid".into(); email.timesheet_employer_cc=false;
        app.application.context.config.payroll.timesheet_email_body="Unsaved timesheet body".into();
        app.application.context.config.payroll.payslip_email_body="Unsaved payslip body".into();
        app.application.context.config.payroll.email_subject_format="Unsaved {Personal Assistant Name}".into();
        app.email_settings_employer.as_mut().unwrap().email_signature=Some("Unsaved signature".into());
        app.email_settings_payroll_provider.as_mut().unwrap().payroll_department_email=Some("unsaved-payroll@example.invalid".into());
        let config = serde_json::to_vec(&app.application.context.config).unwrap();
        let fingerprint=email_config_fingerprint(&app.application.context.config);
        let changes: i64=app.application.payroll_timesheet_email_repository.connection.query_row("SELECT total_changes()",[],|r|r.get(0)).unwrap();
        let ctx=egui::Context::default(); let size=egui::vec2(1100.0,900.0);
        for _ in 0..2 {
            for tab in EmailSettingsTab::ALL {
                let labels=settled_page(&mut app,&ctx,size);
                for t in EmailSettingsTab::ALL { assert_eq!(labels.iter().filter(|(s,_)|s==t.label()).count(),1); }
                let pos=labels.iter().find(|(s,_)|s==tab.label()).unwrap().1.center();
                click_page(&mut app,&ctx,size,pos); assert!(app.email_settings_tab==tab);
                let labels=settled_page(&mut app,&ctx,size);
                assert!(labels.iter().any(|(s,_)|s=="Unsaved signature (save separately)"));
                assert!(labels.iter().any(|(s,_)|s=="Unsaved payroll address (save separately)"));
                assert!(!labels.iter().any(|(s,_)|s.contains("SYNTHETIC_PRIVATE_PASSWORD")));
                if tab==EmailSettingsTab::Smtp {
                    for text in ["Microsoft public-client application ID", "Sign in / reconnect with Microsoft", "Disconnect Microsoft account"] {
                        assert!(labels.iter().any(|(s,_)|s==text),"Missing {text}");
                    }
                }
                assert_eq!(serde_json::to_vec(&app.application.context.config).unwrap(),config);
                assert_eq!(email_config_fingerprint(&app.application.context.config),fingerprint);
                assert_eq!(app.application.context.config.email.smtp_password,"SYNTHETIC_PRIVATE_PASSWORD");
                assert_eq!(app.email_settings_employer.as_ref().unwrap().email_signature.as_deref(),Some("Unsaved signature"));
                assert_eq!(app.email_settings_payroll_provider.as_ref().unwrap().payroll_department_email.as_deref(),Some("unsaved-payroll@example.invalid"));
                assert_eq!(std::fs::read(&path).unwrap(),disk);
                assert!(!app.smtp_test.pending() && !app.microsoft_sign_in.pending());
            }
        }
        assert_eq!(changes,app.application.payroll_timesheet_email_repository.connection.query_row::<i64,_,_>("SELECT total_changes()",[],|r|r.get(0)).unwrap());
    }

    #[test]
    fn recipient_selection_is_independent_of_pa_records_and_other_test_address() {
        use crate::email_settings::{EmailSettingsTab, TestRecipient};
        let (_directory, application)=crate::payroll_timesheet_screen::tests::test_application();
        let mut app=DirectPaymentApp::new(application); app.smtp_test.forbid_real_start_for_test();
        let email=&mut app.application.context.config.email;
        email.smtp_transport="SMTP Server".into(); email.smtp_host="smtp.example.invalid".into();
        email.smtp_username="sender@example.invalid".into(); email.smtp_password="SYNTHETIC".into();
        email.payroll_test_email_address="payroll@example.invalid".into(); email.pa_test_email_address="pa@example.invalid".into();
        app.email_settings_tab=EmailSettingsTab::Test;
        let ctx=egui::Context::default();let size=egui::vec2(1000.0,800.0);
        let labels=settled_page(&mut app,&ctx,size);
        click_page(&mut app,&ctx,size,labels.iter().find(|(s,_)|s=="PA").unwrap().1.center());
        assert!(app.smtp_test_recipient==TestRecipient::Pa);
        app.application.context.config.email.payroll_test_email_address.clear();
        assert!(crate::email_settings::validate_standalone_test(&app.application.context.config.email,Some(app.smtp_test_recipient)).is_ok());
        let preview=crate::email_settings::standalone_preview(&app.application.context.config.email,app.smtp_test_recipient);
        assert!(preview.contains("To: pa@example.invalid"));
        app.application.context.config.email.pa_test_email_address="invalid".into();
        assert!(crate::email_settings::validate_standalone_test(&app.application.context.config.email,Some(app.smtp_test_recipient)).is_err());
        assert!(app.test_personal_assistant_id.is_none() && app.operational_payroll_period.selected.is_none());
        assert!(!app.smtp_test.pending());
    }

    #[test]
    fn template_preview_opens_without_smtp_and_updates_drafts_in_embedded_window() {
        use crate::email_settings::{EmailSettingsTab,ExamplePreviewKind};
        let (_dir,mut app)=app_with_email_editors();
        app.email_settings_tab=EmailSettingsTab::Templates;
        app.application.context.config.email.smtp_transport="SMTP Server".into();
        app.application.context.config.email.smtp_host.clear();
        let ctx=egui::Context::default(); ctx.set_embed_viewports(true);
        let size=egui::vec2(1000.0,800.0);
        let labels=settled_page(&mut app,&ctx,size);
        let pos=labels.iter().find(|(s,_)|s=="Preview Email").unwrap().1.center();
        click_page(&mut app,&ctx,size,pos);
        assert!(app.example_preview_open.load(std::sync::atomic::Ordering::Relaxed));
        assert!(app.example_preview_kind==ExamplePreviewKind::Templates);
        for (body,signature) in [("Live draft body","Live signature"),("Updated draft body","")] {
            app.application.context.config.payroll.timesheet_email_body=body.into();
            app.email_settings_employer.as_mut().unwrap().email_signature=Some(signature.into());
            let mut output=None;
            for _ in 0..3 { output=Some(ctx.run(egui::RawInput {screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,size)),..Default::default()},|ctx|app.draw_example_preview(ctx))); }
            let mut labels=Vec::new();for shape in &output.unwrap().shapes {positioned_text(&shape.shape,&mut labels);}
            assert!(labels.iter().any(|(s,_)|s.contains(body)));
            let preview=app.example_preview.as_ref().unwrap();assert!(preview.contains(body));
            if !signature.is_empty() { assert!(preview.contains(signature)); }
            else { assert!(!preview.contains("Live signature") && !preview.contains("fictional signature")); }
            assert!(app.example_preview_open.load(std::sync::atomic::Ordering::Relaxed));
        }
        assert!(!app.smtp_test.pending());
    }

    #[test]
    fn signature_and_provider_drafts_survive_config_save_then_save_explicitly() {
        use crate::email_settings::EmailSettingsTab;
        let (_dir,mut app)=app_with_email_editors();
        app.email_settings_employer.as_mut().unwrap().email_signature=Some("New signature".into());
        app.email_settings_payroll_provider.as_mut().unwrap().payroll_department_email=Some("new-payroll@example.invalid".into());
        let ctx=egui::Context::default();let size=egui::vec2(1000.0,900.0);
        let labels=settled_page(&mut app,&ctx,size);
        click_page(&mut app,&ctx,size,labels.iter().find(|(s,_)|s=="Save Email Settings").unwrap().1.center());
        assert_eq!(app.email_settings_employer.as_ref().unwrap().email_signature.as_deref(),Some("New signature"));
        assert_eq!(app.email_settings_payroll_provider.as_ref().unwrap().payroll_department_email.as_deref(),Some("new-payroll@example.invalid"));
        assert_eq!(app.application.employer_repository.get_all().unwrap()[0].email_signature.as_deref(),Some("Saved signature"));
        app.email_settings_tab=EmailSettingsTab::Signature;
        let labels=settled_page(&mut app,&ctx,size);
        click_page(&mut app,&ctx,size,labels.iter().find(|(s,_)|s=="Save Employer Email Signature").unwrap().1.center());
        let labels=settled_page(&mut app,&ctx,size);
        click_page(&mut app,&ctx,size,labels.iter().find(|(s,_)|s=="Save Payroll Department Email").unwrap().1.center());
        assert_eq!(app.application.employer_repository.get_all().unwrap()[0].email_signature.as_deref(),Some("New signature"));
        assert_eq!(app.application.payroll_provider_repository.get().unwrap().unwrap().payroll_department_email.as_deref(),Some("new-payroll@example.invalid"));
    }


    #[test]
    fn tabs_are_keyboard_accessible_with_tab_and_space() {
        use crate::email_settings::EmailSettingsTab;
        let (_dir,application)=crate::payroll_timesheet_screen::tests::test_application();
        let mut app=DirectPaymentApp::new(application);let ctx=egui::Context::default();let size=egui::vec2(1000.0,800.0);
        let labels=settled_page(&mut app,&ctx,size);
        click_page(&mut app,&ctx,size,labels.iter().find(|(s,_)|s=="SMTP Config").unwrap().1.center());
        for key in [egui::Key::Tab,egui::Key::Space] {
            for pressed in [true,false] {
                page_frame(&mut app,&ctx,size,vec![egui::Event::Key {key,physical_key:None,pressed,repeat:false,modifiers:egui::Modifiers::default()}]);
            }
        }
        assert!(app.email_settings_tab==EmailSettingsTab::Test);
        assert!(!app.smtp_test.pending());
    }

    #[test]
    fn test_success_error_and_uncertainty_remain_visible_on_every_tab() {
        use crate::email_settings::EmailSettingsTab;
        use crate::email_service::ProductionSendError;
        let (_dir,application)=crate::payroll_timesheet_screen::tests::test_application();
        let mut app=DirectPaymentApp::new(application);let ctx=egui::Context::default();let size=egui::vec2(900.0,700.0);
        for outcome in [Ok(()),Err(ProductionSendError::NotSent("Synthetic authentication rejection".into())),Err(ProductionSendError::Uncertain("Synthetic acknowledgement lost".into()))] {
            let (tx,rx)=std::sync::mpsc::channel();
            app.smtp_test.start_mock(move ||outcome,move || {tx.send(()).unwrap();}).unwrap();
            rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
            app.poll_smtp_test(); let message=app.status_message.clone();
            assert!(message.starts_with("SMTP accepted") || message.starts_with("Test email not sent") || message.starts_with("Test delivery uncertain"));
            for tab in EmailSettingsTab::ALL {
                app.email_settings_tab=tab;
                let labels=settled_page(&mut app,&ctx,size);
                let rect=labels.iter().find(|(s,_)|s==&message).unwrap().1;
                assert!(rect.bottom()<=size.y);
                assert_eq!(app.status_message,message);assert!(!app.smtp_test.pending());
            }
        }
    }


    #[test]
    fn viewing_options_does_not_turn_absent_values_into_empty_settings() {
        use crate::email_settings::EmailSettingsTab;
        let (_dir,mut app)=app_with_email_editors();
        app.email_settings_employer.as_mut().unwrap().email_signature=None;
        app.email_settings_payroll_provider.as_mut().unwrap().payroll_department_email=None;
        app.email_signature_saved=None;app.email_provider_saved=None;
        let ctx=egui::Context::default();let size=egui::vec2(1000.0,900.0);
        for tab in crate::email_settings::EmailSettingsTab::ALL {
            app.email_settings_tab=tab;settled_page(&mut app,&ctx,size);
            assert!(app.email_settings_employer.as_ref().unwrap().email_signature.is_none());
            assert!(app.email_settings_payroll_provider.as_ref().unwrap().payroll_department_email.is_none());
        }
        app.email_settings_tab=EmailSettingsTab::Signature;
        // Editing both optional fields still updates the single retained draft.
        app.email_settings_employer.as_mut().unwrap().email_signature=Some("Editable signature".into());
        app.email_settings_payroll_provider.as_mut().unwrap().payroll_department_email=Some("editable@example.invalid".into());
        for (text,signature) in [("Editable signature",true),("editable@example.invalid",false)] {
            let labels=settled_page(&mut app,&ctx,size);
            click_page(&mut app,&ctx,size,labels.iter().find(|(s,_)|s==text).unwrap().1.center());
            page_frame(&mut app,&ctx,size,vec![egui::Event::Text("x".into())]);
            let draft=if signature { app.email_settings_employer.as_ref().unwrap().email_signature.as_deref() }
                else { app.email_settings_payroll_provider.as_ref().unwrap().payroll_department_email.as_deref() };
            assert_ne!(draft,Some(text));
        }
    }
    #[test]
    fn empty_database_screen_and_preview_need_no_payroll_context() {
        let (_directory, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        let db = &app
            .application
            .payroll_timesheet_email_repository
            .connection;
        let before: i64 = db
            .query_row("SELECT total_changes()", [], |r| r.get(0))
            .unwrap();
        let ctx = egui::Context::default();
        for width in [520.0, 1280.0] {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 800.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::TopBottomPanel::bottom("test_footer")
                        .show(ctx, |ui| app.draw_email_footer(ui));
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| app.draw_email_settings(ui));
                    });
                },
            );
        }
        let content = crate::email_settings::example_preview(&app.application.context.config, None);
        assert!(content.contains("fictional") && content.contains("example.invalid"));
        app.example_preview = Some(content);
        app.example_preview_open
            .store(true, std::sync::atomic::Ordering::Relaxed);
        ctx.set_embed_viewports(false);
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            app.draw_example_preview(ctx)
        });
        assert!(output
            .viewport_output
            .contains_key(&egui::ViewportId::from_hash_of("standalone_email_preview")));
        let db = &app
            .application
            .payroll_timesheet_email_repository
            .connection;
        let after: i64 = db
            .query_row("SELECT total_changes()", [], |r| r.get(0))
            .unwrap();
        assert_eq!(before, after);
        assert!(
            app.test_personal_assistant_id.is_none() && app.preview_personal_assistant_id.is_none()
        );
    }
    #[test]
    fn active_and_stalled_workers_block_close_then_termination_allows_it() {
        let (_dir, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        let (release, wait) = std::sync::mpsc::channel();
        let (wake, notification) = std::sync::mpsc::channel();
        app.smtp_test
            .start_mock(
                move || {
                    wait.recv().unwrap();
                    Ok(())
                },
                move || {
                    wake.send(()).unwrap();
                },
            )
            .unwrap();
        let ctx = egui::Context::default();
        for stalled in [false, true] {
            if stalled {
                assert!(matches!(
                    app.smtp_test.report_stall_for_test(),
                    Some(Err(crate::email_service::ProductionSendError::Uncertain(_)))
                ));
            }
            let mut close = true;
            let output = ctx.run(egui::RawInput::default(), |ctx| {
                app.guard_smtp_test_close(ctx, &mut close)
            });
            assert!(!close);
            assert!(output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose));
        }
        release.send(()).unwrap();
        notification
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        app.poll_smtp_test();
        assert!(app.status_message.contains("SMTP accepted"));
        let mut close = true;
        let output = ctx.run(egui::RawInput::default(), |ctx| {
            app.guard_smtp_test_close(ctx, &mut close)
        });
        assert!(close);
        assert!(!output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose));
    }

    #[test]
    fn populated_repaints_use_metadata_and_stale_actions_still_refuse() {
        let (directory, application, _, schedule) =
            crate::payroll_timesheet_screen::tests::employment_period_fixture();
        let db = &application.payroll_timesheet_email_repository.connection;
        db.execute_batch("UPDATE personal_assistants SET start_date='01/01/2020',leaving_date=NULL,employment_status='Active',email='pa@example.invalid'; UPDATE employers SET email='sender@example.invalid'; INSERT INTO payroll_provider(name,payroll_department_email) VALUES('Example','payroll@example.invalid');").unwrap();
        let timesheet = directory.path().join("candidate.pdf");
        let payslip = directory.path().join("supplement.pdf");
        std::fs::write(&timesheet, b"synthetic changed candidate").unwrap();
        std::fs::write(&payslip, b"synthetic invalid PDF").unwrap();
        db.execute("INSERT INTO payroll_timesheets(personal_assistant_id,payroll_year,cycle_number,previous_cycle_hours,created_at,updated_at) VALUES(2,?1,?2,NULL,'test','test')",rusqlite::params![schedule.payroll_year,schedule.cycle_number]).unwrap();
        let row: i64 = db
            .query_row(
                "SELECT id FROM payroll_timesheets WHERE personal_assistant_id=2",
                [],
                |r| r.get(0),
            )
            .unwrap();
        db.execute("INSERT INTO payroll_timesheet_snapshot_states(payroll_timesheet_id,state,pdf_path,pdf_sha256,generated_at) VALUES(?1,'candidate',?2,?3,'test')",rusqlite::params![row,timesheet.to_str().unwrap(),"0".repeat(64)]).unwrap();
        db.execute("INSERT INTO imported_payroll_documents(personal_assistant_id,document_type,stored_path,sha256,document_year,history_state) VALUES(2,'p60',?1,?2,'2025/26','needs_sending')",rusqlite::params![payslip.to_str().unwrap(),"0".repeat(64)]).unwrap();
        let mut app = DirectPaymentApp::new(application);
        app.operational_payroll_period.selected = Some(operational_period_key(&schedule));
        app.test_personal_assistant_id = Some(2);
        app.preview_personal_assistant_id = Some(2);
        app.application
            .context
            .config
            .email
            .payroll_test_email_address = "test@example.invalid".into();
        app.application.context.config.email.pa_test_email_address =
            "test-pa@example.invalid".into();
        // Watch the actual attachment inodes, not database files. Any open/read
        // during rendering produces an event even if the caller ignores errors.
        #[cfg(target_os = "linux")]
        let mut watch = {
            use std::os::fd::{FromRawFd, OwnedFd};
            let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
            assert!(fd >= 0);
            let owner = unsafe { OwnedFd::from_raw_fd(fd) };
            for path in [&timesheet, &payslip] {
                use std::os::unix::ffi::OsStrExt;
                let path = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
                assert!(
                    unsafe {
                        libc::inotify_add_watch(fd, path.as_ptr(), libc::IN_OPEN | libc::IN_ACCESS)
                    } >= 0
                );
            }
            std::fs::File::from(owner)
        };
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time=0.0);
        app.email_settings_tab=crate::email_settings::EmailSettingsTab::Test;
        app.smtp_test.forbid_real_start_for_test();
        let size=egui::vec2(1280.0,900.0);
        let labels=settled_page(&mut app,&ctx,size);
        click_page(&mut app,&ctx,size,labels.iter().find(|(s,_)|s=="Document email tests and previews").unwrap().1.center());
        let labels=settled_page(&mut app,&ctx,size);
        assert!(labels.iter().any(|(s,_)|s=="Document test sends"));
        for _ in 0..6 {
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 900.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| { app.draw_email_settings_page(ui); });
                },
            );
            for test in [true, false] {
                assert!(app
                    .email_document_prerequisite(PayrollEmailKind::Timesheet, Some(2), test)
                    .is_ok());
                assert!(app
                    .email_document_prerequisite(PayrollEmailKind::Payslip, Some(2), test)
                    .is_ok());
            }
        }
        #[cfg(target_os = "linux")]
        {
            use std::io::Read;
            let mut events = [0u8; 4096];
            assert_eq!(
                watch.read(&mut events).unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock,
                "rendering opened/read an attachment"
            );
        }
        // The lightweight hints cannot authorize delivery. Clicking still runs
        // exact candidate hashing and PDF validation before any SMTP connection.
        let error = app.prepare_document_test(false).unwrap_err().to_string();
        assert!(error.contains("changed since"), "{error}");
        assert!(app.prepare_document_test(true).is_err());
        #[cfg(target_os = "linux")]
        {
            use std::io::Read;
            let mut events = [0u8; 4096];
            assert!(
                watch.read(&mut events).unwrap() > 0,
                "attachment monitor must observe action-time integrity reads"
            );
        }
        assert!(app
            .application
            .payroll_timesheet_email_repository
            .get_for_pa_and_cycle(
                2,
                &schedule.payroll_year,
                schedule.cycle_number,
                "timesheet"
            )
            .unwrap()
            .is_none());
        assert!(app
            .application
            .payroll_timesheet_email_repository
            .get_for_pa_and_cycle(2, &schedule.payroll_year, schedule.cycle_number, "payslip")
            .unwrap()
            .is_none());
    }

    #[test]
    fn draft_change_fingerprint_tracks_sender_and_templates() {
        let mut config = crate::config::AppConfig::default();
        let before = email_config_fingerprint(&config);
        config.email.test_sender_address = "example@example.invalid".into();
        assert_ne!(before, email_config_fingerprint(&config));
        let before = email_config_fingerprint(&config);
        config.payroll.timesheet_email_body.push_str("draft");
        assert_ne!(before, email_config_fingerprint(&config));
    }
}

#[cfg(test)]
mod additional_note_database_error_tests {
    use super::*;

    fn draw(app: &mut DirectPaymentApp) -> String {
        let ctx = egui::Context::default();
        let output = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.draw_additional_note_prompt(ui));
        });
        format!("{:?}", output.shapes)
    }

    fn batch(kind: PayrollEmailKind, ids: Vec<i64>) -> PendingEmailBatch {
        PendingEmailBatch {
            kind, stage: EmailBatchNoteStage::EditAdditionalNotes,
            selected_personal_assistant_ids: ids, choices: vec![], retained_timesheets:false,employment:Default::default(),payroll_period: None,
            operational_selection_revision: 0, approved: Default::default(),
            approved_selection: vec![], approved_bundles: Default::default(),
            approved_settings: String::new(), approved_holidays: None, resend_acknowledged: false,
            volume_acknowledged: false,
        }
    }

    #[test]
    fn database_open_failure_blocks_notes_without_losing_drafts() {
        let (dir, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        // An existing directory cannot be opened as a SQLite database.
        app.application.context.environment.database_path = dir.path().to_path_buf();
        app.pending_email_batch = Some(batch(PayrollEmailKind::Timesheet, vec![1]));
        app.additional_notes_by_personal_assistant.insert(1, "Draft".into());
        let labels = draw(&mut app);
        assert!(app.status_message.starts_with("Could not load Personal Assistants"));
        assert!(labels.contains("Cancel"));
        assert!(!labels.contains("Continue"));
        assert_eq!(app.pending_email_batch.as_ref().unwrap().stage, EmailBatchNoteStage::EditAdditionalNotes);
        assert_eq!(app.additional_notes_by_personal_assistant[&1], "Draft");
    }

    #[test]
    fn failed_selected_assistant_does_not_render_a_partial_list() {
        let (_dir, application, _, _) = crate::payroll_timesheet_screen::tests::employment_period_fixture();
        let id = application.personal_assistant_repository.get_all().unwrap()[0].id;
        let mut app = DirectPaymentApp::new(application);
        app.pending_email_batch = Some(batch(PayrollEmailKind::Timesheet, vec![id]));
        let status = app.status_message.clone();
        let labels = draw(&mut app);
        assert!(labels.contains("Add note"));
        assert!(labels.contains("Continue"));
        assert_eq!(app.status_message, status);
        app.pending_email_batch.as_mut().unwrap().selected_personal_assistant_ids.push(i64::MAX);
        let labels = draw(&mut app);
        assert!(app.status_message.starts_with("Could not load Personal Assistants"));
        assert!(!labels.contains("Continue"));
        assert!(!labels.contains("Add note"));
    }

    #[test]
    fn legitimate_empty_notes_list_remains_successful() {
        let (_dir, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        app.pending_email_batch = Some(batch(PayrollEmailKind::Timesheet, vec![]));
        let status = app.status_message.clone();
        let labels = draw(&mut app);
        assert_eq!(app.status_message, status);
        assert!(labels.contains("Continue"));
    }

    #[test]
    fn payslip_database_failure_is_reported_in_notes_editor() {
        let (_dir, application) = crate::payroll_timesheet_screen::tests::test_application();
        let mut app = DirectPaymentApp::new(application);
        // Only the disposable fixture database is changed.
        app.application.personal_assistant_repository.connection.execute_batch(
            "ALTER TABLE personal_assistants RENAME TO unavailable_personal_assistants"
        ).unwrap();
        app.pending_email_batch = Some(batch(PayrollEmailKind::Payslip, vec![]));
        let labels = draw(&mut app);
        assert!(app.status_message.starts_with("Could not load Personal Assistants"));
        assert!(!labels.contains("Continue"));
    }
}

#[cfg(test)]
#[path = "gui_shutdown_tests.rs"]
mod shutdown_tests;

#[cfg(test)]
mod clipboard_hours_ui_tests {
    use super::*;
    fn fixture() -> (crate::private_storage::PrivateTempDir, DirectPaymentApp) {
        let (dir, app) = crate::payroll_timesheet_screen::tests::test_application();
        crate::private_storage::ensure_private_dir(&app.context.config.folders.csv_import).unwrap();
        app.repository.connection().execute_batch("INSERT INTO personal_assistants(id,first_name,surname,employment_status) VALUES
            (1,'First','Example','Active'),(2,'Second','Example','Active'),(3,'Dormant','Example','Inactive');").unwrap();
        (dir, DirectPaymentApp::new(app))
    }
    fn csv(pa: &str) -> String {
        format!("Fictional export\nPA,Start,End,Break,Worked,Rate,Amount,Note\n{pa},27/07/2026 at 09:00,27/07/2026 at 10:00,0h 00m,1h 00m,12,12,\n")
    }
    pub(super) fn draw(ctx: &egui::Context, app: &mut DirectPaymentApp, events: Vec<egui::Event>) -> String {
        let out=ctx.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(1600.,4000.))),events,..Default::default()},|ctx|app.draw_clipboard_import(ctx));
        assert!(out.viewport_output.values().all(|v| !v.commands.iter().any(|c| matches!(c, egui::ViewportCommand::RequestPaste))), "opening the editor must never read the system clipboard");
        format!("{:?}",out.shapes)
    }
    pub(super) fn click(ctx: &egui::Context, app: &mut DirectPaymentApp, label: &str) {
        let (pos,_)=crate::gui_controls::acceptance::frame(ctx,vec![],|ui|app.draw_clipboard_import(ui.ctx()),label);
        for pressed in [true,false] {
            draw(ctx,app,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton{pos,button:egui::PointerButton::Primary,pressed,modifiers:Default::default()}]);
        }
    }
    #[test]
    fn mixed_folder_import_requires_explicit_import_then_finishes_with_summary() {
        let (_dir,mut app)=fixture();
        crate::private_storage::write_new(&app.application.context.config.folders.csv_import.join("folder.csv"),csv("First Example").as_bytes()).unwrap();
        app.begin_hours_csv_import();
        assert_eq!(app.application.get_timesheets().unwrap().len(),1);
        assert_eq!(app.clipboard_import.as_ref().unwrap().outstanding.iter().map(|p|p.id).collect::<Vec<_>>(),vec![2]);
        let ctx=egui::Context::default();ctx.style_mut(|s|s.animation_time=0.);
        for _ in 0..2 { draw(&ctx,&mut app,vec![]); }
        let labels=draw(&ctx,&mut app,vec![]);assert!(labels.contains("Second Example") && labels.contains("Yes") && labels.contains("No"));assert!(!labels.contains("Dormant Example"));
        click(&ctx,&mut app,"Yes");assert!(app.clipboard_import.as_ref().unwrap().accepting);
        click(&ctx,&mut app,"Import from Clipboard");
        assert_eq!(app.clipboard_import.as_ref().unwrap().paste_text.as_deref(),Some(""));
        draw(&ctx,&mut app,vec![]);
        draw(&ctx,&mut app,vec![egui::Event::Paste(csv("Second Example"))]);
        assert_eq!(app.clipboard_import.as_ref().unwrap().paste_text.as_deref(),Some(csv("Second Example").as_str()));
        assert_eq!(app.application.get_timesheets().unwrap().len(),1,"pasting is editing, not importing");
        click(&ctx,&mut app,"Import");
        assert!(app.clipboard_import.is_none());assert_eq!(app.last_import.as_ref().unwrap().files_succeeded,2);
        assert_eq!(app.application.get_timesheets().unwrap().len(),2);
        assert!(app.status_message.contains("2 file(s) succeeded"));
        let saved=app.application.context.config.folders.csv_import.join("27-07-2026 to 27-07-2026 - Second Example - Clipboard.csv");
        assert_eq!(std::fs::read_to_string(saved).unwrap(),csv("Second Example"));
        app.begin_hours_csv_import();
        assert!(app.clipboard_import.is_none());
        assert_eq!(app.last_import.as_ref().unwrap().files_already_imported,2);
        assert_eq!(app.application.get_timesheets().unwrap().len(),2);
    }
    #[test]
    fn no_closes_prompt_without_changing_folder_import_or_touching_clipboard() {
        let (_dir,mut app)=fixture();app.begin_hours_csv_import();
        let ctx=egui::Context::default();click(&ctx,&mut app,"No");
        assert!(app.clipboard_import.is_none());assert_eq!(app.last_import.as_ref().unwrap().files_discovered,0);
        assert!(app.application.get_timesheets().unwrap().is_empty());
    }
    #[test]
    fn malformed_paste_stays_open_and_cancel_keeps_the_existing_summary() {
        let (_dir,mut app)=fixture();app.begin_hours_csv_import();let ctx=egui::Context::default();
        click(&ctx,&mut app,"Yes");click(&ctx,&mut app,"Import from Clipboard");
        draw(&ctx,&mut app,vec![]);
        draw(&ctx,&mut app,vec![egui::Event::Paste("malformed".into())]);
        click(&ctx,&mut app,"Import");
        let session=app.clipboard_import.as_ref().unwrap();assert_eq!(session.outstanding.len(),2);assert!(!session.error.is_empty());
        assert_eq!(session.paste_text.as_deref(),Some("malformed"));assert!(session.paths.is_empty());
        assert!(app.application.get_timesheets().unwrap().is_empty());
        click(&ctx,&mut app,"Cancel");
        assert!(app.clipboard_import.as_ref().unwrap().paste_text.is_none());
        assert_eq!(app.clipboard_import.as_ref().unwrap().outstanding.len(),2);
        click(&ctx,&mut app,"Cancel remaining — import saved CSVs");assert!(app.clipboard_import.is_none());
        assert_eq!(app.last_import.as_ref().unwrap().files_succeeded,0);
    }
    #[test]
    fn parent_ignores_paste_and_editor_cancel_discards_only_unsaved_text() {
        let (_dir,mut app)=fixture();app.begin_hours_csv_import();let ctx=egui::Context::default();
        click(&ctx,&mut app,"Yes");
        draw(&ctx,&mut app,vec![egui::Event::Paste(csv("First Example"))]);
        assert!(app.application.get_timesheets().unwrap().is_empty());
        assert!(app.clipboard_import.as_ref().unwrap().paste_text.is_none());
        click(&ctx,&mut app,"Import from Clipboard");draw(&ctx,&mut app,vec![]);
        draw(&ctx,&mut app,vec![egui::Event::Paste(csv("First Example"))]);
        click(&ctx,&mut app,"Cancel");
        let session=app.clipboard_import.as_ref().unwrap();
        assert_eq!(session.outstanding.len(),2);assert!(session.paths.is_empty());assert!(session.paste_text.is_none());
        assert!(app.application.get_timesheets().unwrap().is_empty());
        click(&ctx,&mut app,"Import from Clipboard");
        assert_eq!(app.clipboard_import.as_ref().unwrap().paste_text.as_deref(),Some(""));
    }

    #[test]
    fn editable_error_can_be_corrected_and_first_pa_imports_before_remaining_cancel() {
        use crate::csv_import::{CsvImportConfig, HoursMethod};
        let custom = |hours_method, introductory_rows| {
            let mut config = CsvImportConfig {
                hours_method,
                introductory_rows,
                ..Default::default()
            };
            for (field, name) in [(0, "Staff"), (1, "Begin"), (2, "Finish"), (4, "Paid")] {
                config.headings[field] = vec![name.into()];
            }
            config
        };
        let cases = [
            (CsvImportConfig::default(), csv("First Example"), 60),
            (custom(HoursMethod::WorkedHours,0), "Extra,Staff,Finish,Paid,Begin\nignored,First Example,27/07/2026 at 09:34,0h 17m,27/07/2026 at 09:00\n".into(), 17),
            (custom(HoursMethod::EndMinusStart,2), "Intro one\nIntro two\nFinish,Staff,Break,Begin,Extra\n27/07/2026 at 09:34,First Example,0h 10m,27/07/2026 at 09:00,ignored\n".into(), 34),
        ];
        for (config, corrected, expected_minutes) in cases {
            let (_dir, mut app) = fixture();
            app.application.context.config.csv_import = config.clone();
            app.begin_hours_csv_import();
            let ctx = egui::Context::default();
            click(&ctx, &mut app, "Yes");
            click(&ctx, &mut app, "Import from Clipboard");
            draw(&ctx, &mut app, vec![]);
            let malformed = format!(
                "{}unmapped heading\n",
                "Intro\n".repeat(config.introductory_rows)
            );
            draw(&ctx, &mut app, vec![egui::Event::Paste(malformed.clone())]);
            click(&ctx, &mut app, "Import");
            let session = app.clipboard_import.as_ref().unwrap();
            assert!(
                session.error.contains("missing required field"),
                "{}",
                session.error
            );
            assert_eq!(session.paste_text.as_deref(), Some(malformed.as_str()));
            assert!(session.paths.is_empty());
            assert_eq!(session.outstanding.len(), 2);
            assert!(app.application.get_timesheets().unwrap().is_empty());
            ctx.memory_mut(|m| m.request_focus(egui::Id::new("clipboard_csv_text")));
            draw(
                &ctx,
                &mut app,
                vec![
                    egui::Event::Key {
                        key: egui::Key::A,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers {
                            ctrl: true,
                            command: true,
                            ..Default::default()
                        },
                    },
                    egui::Event::Paste(corrected.clone()),
                ],
            );
            assert_eq!(
                app.clipboard_import.as_ref().unwrap().paste_text.as_deref(),
                Some(corrected.as_str())
            );
            click(&ctx, &mut app, "Import");
            let session = app.clipboard_import.as_ref().unwrap();
            assert_eq!(
                session
                    .outstanding
                    .iter()
                    .map(|pa| pa.id)
                    .collect::<Vec<_>>(),
                vec![2]
            );
            assert!(session.paste_text.is_none());
            assert!(session.paths.is_empty());
            let raw = app.application.get_timesheets().unwrap();
            assert_eq!(raw.len(), 1);
            assert_eq!(raw[0].worked_minutes, expected_minutes);
            let summary = app.last_import.as_ref().unwrap();
            assert_eq!(summary.files_succeeded, 1);
            assert_eq!(
                std::fs::read(&summary.archived_paths[0]).unwrap(),
                corrected.as_bytes()
            );
            click(&ctx, &mut app, "Cancel remaining — import saved CSVs");
            assert!(app.clipboard_import.is_none());
            assert_eq!(
                app.last_import.as_ref().unwrap().files_succeeded,
                1,
                "cancel must not import/count a successful CSV twice"
            );
            assert_eq!(app.application.get_timesheets().unwrap().len(), 1);
            app.begin_hours_csv_import();
            assert_eq!(app.last_import.as_ref().unwrap().files_already_imported, 1);
            assert_eq!(
                app.application.get_timesheets().unwrap()[0].worked_minutes,
                expected_minutes
            );
        }
    }

    #[test]
    fn clipboard_guidance_describes_current_mappings_skip_count_and_method() {
        use crate::csv_import::{CsvImportConfig, HoursMethod};
        for method in HoursMethod::ALL {
            let mut config = CsvImportConfig {
                introductory_rows: 2,
                hours_method: method,
                ..Default::default()
            };
            config.headings[0] = vec!["Employee".into()];
            config.headings[1] = vec!["Clock in".into()];
            config.headings[2] = vec!["Clock out".into()];
            config.headings[4] = vec!["Paid duration".into()];
            let guidance = clipboard_csv_guidance(&config).join("\n");
            assert!(guidance.contains("Skip 2 introductory line(s)"));
            assert!(guidance.contains("PA [Employee], Start [Clock in], End [Clock out]"));
            assert!(
                guidance.contains("any order") && guidance.contains("unmapped columns are ignored")
            );
            assert!(guidance.contains("These may be omitted or blank"));
            if method.deducts_break() { assert!(guidance.contains("Break [Break Time | Break]")); assert!(guidance.contains("every shift")); }
            assert!(!guidance.contains("eight-column") && !guidance.contains("description line"));
            if method.uses_worked_hours() {
                assert!(guidance.contains("Worked Hours [Paid duration]"));
                if !method.deducts_break() { assert!(guidance.contains("supplied worked duration is authoritative")); }
            } else {
                assert!(!guidance.contains("Worked Hours [Paid duration]"));
                assert!(guidance.contains("Worked Hours is not required"));
                if !method.deducts_break() { assert!(guidance.contains("without break deduction")); }
            }
            let (_dir, mut app) = fixture();
            app.application.context.config.csv_import = config;
            app.begin_hours_csv_import();
            let ctx = egui::Context::default();
            ctx.style_mut(|style| style.animation_time = 0.0);
            click(&ctx, &mut app, "Yes");
            click(&ctx, &mut app, "Import from Clipboard");
            for _ in 0..2 {
                draw(&ctx, &mut app, vec![]);
            }
            let rendered = draw(&ctx, &mut app, vec![]);
            assert!(
                rendered.contains("Clock in") && rendered.contains("Skip 2 introductory"),
                "{rendered}"
            );
        }
    }

    #[test]
    fn importer_failure_keeps_editor_text_and_outstanding_pa_with_saved_csv() {
        let (dir,mut app)=fixture();
        let blocked=dir.path().join("blocked-archive");std::fs::write(&blocked,b"synthetic obstruction").unwrap();
        app.application.context.environment.archive_dir=blocked;
        app.begin_hours_csv_import();let ctx=egui::Context::default();
        click(&ctx,&mut app,"Yes");click(&ctx,&mut app,"Import from Clipboard");draw(&ctx,&mut app,vec![]);
        draw(&ctx,&mut app,vec![egui::Event::Paste(csv("First Example"))]);click(&ctx,&mut app,"Import");
        let session=app.clipboard_import.as_ref().unwrap();
        assert_eq!(session.outstanding.len(),2);assert_eq!(session.selected,1);
        assert_eq!(session.paste_text.as_deref(),Some(csv("First Example").as_str()));
        assert!(session.error.contains("import failed"));assert!(app.last_import.as_ref().unwrap().has_failures());
        assert!(app.application.get_timesheets().unwrap().is_empty());
        assert!(app.application.context.config.folders.csv_import.join("27-07-2026 to 27-07-2026 - First Example - Clipboard.csv").exists());
    }

}

#[cfg(test)]
mod dashboard_hover_tests {
    use super::*;
    #[test]
    fn nine_buttons_keep_single_line_labels_and_hover_reverts_in_the_next_frame() {
        fn scan(shape:&egui::Shape,labels:&mut Vec<(String,egui::Rect,egui::Color32)>,blue:&mut usize) {
            match shape {
                egui::Shape::Text(t)=>{assert_eq!(t.galley.rows.len(),1);labels.push((t.galley.job.text.clone(),t.galley.rect.translate(t.pos.to_vec2()),t.override_text_color.unwrap_or(t.fallback_color)));},
                egui::Shape::Rect(r)=>{if r.fill==egui::Color32::from_rgb(185,222,250){*blue+=1;assert!((r.rect.height()-25.0).abs()<1.0);}},
                egui::Shape::Vec(v)=>for s in v{scan(s,labels,blue);},_=>{}
            }
        }
        for width in [1000.0,600.0] {
            let ctx=egui::Context::default();let mut first=egui::Pos2::ZERO;
            for step in 0..5 {
                let events=if step==3 {vec![egui::Event::PointerMoved(first)]}else if step==4{vec![egui::Event::PointerMoved(egui::pos2(width+50.0,850.0))]}else{vec![]};
                let output=ctx.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(width,800.0))),events,..Default::default()},|ctx|{egui::CentralPanel::default().show(ctx,|ui|{draw_dashboard_workflow_actions(ui, Default::default());});});
                let mut labels=vec![];let mut blue=0;for shape in output.shapes{scan(&shape.shape,&mut labels,&mut blue);}
                assert_eq!(labels.len(),9);
                let item=labels.iter().find(|(t,_,_)|t=="Enter Hours/Shifts").unwrap();first=item.1.center();
                if step==3 {assert_eq!(blue,1);assert_eq!(item.2,egui::Color32::from_rgb(15,40,60));}
                if step==4 {assert_eq!(blue,0,"Hover must revert immediately");}
            }
        }
    }
}

#[cfg(test)]
mod dashboard_sizing_tests {
    use super::*;
    #[test]
    fn dashboard_sizing_extremes_keep_nine_single_line_readable_labels() {
        fn collect(shape:&egui::Shape, labels:&mut Vec<(String,egui::Rect)>) {
            match shape {
                egui::Shape::Text(t)=>{
                    assert_eq!(t.galley.rows.len(),1);
                    labels.push((t.galley.job.text.clone(),t.galley.rect.translate(t.pos.to_vec2())));
                },
                egui::Shape::Vec(v)=>for s in v {collect(s,labels)}, _=>{}
            }
        }
        for height in [24.0,25.0,52.0] {
            for font_size in [11.0,13.0,18.0] {
                for width in [600.0,1000.0] {
                    let settings=crate::config::DashboardButtons{height,font_size};
                    let ctx=egui::Context::default();let mut labels=vec![];
                    for _ in 0..3 {
                        let output=ctx.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(width,800.0))),..Default::default()},|ctx|{
                            egui::CentralPanel::default().show(ctx,|ui|{
                                let columns=dashboard_column_widths(ui,settings);
                                if width==1000.0 {assert_eq!(dashboard_workflow_layout_for_columns(ui.available_width(),ui.spacing().item_spacing.x,columns),DashboardWorkflowLayout::AlignedColumns);}
                                draw_dashboard_workflow_actions(ui,settings);
                            });
                        });
                        labels.clear();for shape in output.shapes {collect(&shape.shape,&mut labels);}
                    }
                    assert_eq!(labels.len(),9);
                    for row in labels.chunks(3) {
                        assert!(row[0].1.right()<row[1].1.left());
                        assert!(row[1].1.right()<row[2].1.left());
                        if width==1000.0 {assert!(row[2].1.right()<width);}
                    }
                    for rows in labels.chunks(3).collect::<Vec<_>>().windows(2) {
                        assert!(rows[0][0].1.bottom()<rows[1][0].1.top());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod acceptance_gui_note_style_tests {
    use super::*;
    #[test]
    fn acceptance_gui_note_choices_are_blue_contrasting_and_fit_normal_and_narrow_widths() {
        fn scan(s:&egui::Shape,labels:&mut Vec<egui::Rect>,blue:&mut usize) {
            match s {
                egui::Shape::Text(t)=>{
                    assert_eq!(t.galley.rows.len(),1);
                    assert_eq!(t.override_text_color.unwrap_or(t.fallback_color),egui::Color32::from_rgb(15,40,60));
                    labels.push(t.galley.rect.translate(t.pos.to_vec2()));
                },
                egui::Shape::Rect(r) if r.fill==egui::Color32::from_rgb(185,222,250)=>{*blue+=1;assert!(r.rect.height()>=32.0);},
                egui::Shape::Vec(v)=>for s in v{scan(s,labels,blue)},_=>{}
            }
        }
        for width in [1000.0,600.0,360.0] {
            let ctx=egui::Context::default();
            for step in 0..3 {
                let out=ctx.run(egui::RawInput{screen_rect:Some(egui::Rect::from_min_size(egui::Pos2::ZERO,egui::vec2(width,500.0))),..Default::default()},|ctx|{
                    egui::CentralPanel::default().show(ctx,|ui|{ui.horizontal_wrapped(|ui|{
                        additional_note_choice(ui,190.0,"Add Additional Note");
                        additional_note_choice(ui,180.0,"No Additional Note");
                        additional_note_choice(ui,100.0,"Cancel");
                    });});
                });
                let mut labels=vec![];let mut blue=0;for s in out.shapes{scan(&s.shape,&mut labels,&mut blue);}
                if step<2 {continue;}
                assert_eq!(labels.len(),3);assert_eq!(blue,3);
                for r in labels {assert!(r.left()>=0.0 && r.right()<=width);}
            }
        }
    }
}
