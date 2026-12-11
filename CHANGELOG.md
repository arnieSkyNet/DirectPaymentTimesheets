# Changelog

## v1.0.8 · Unreleased

- **Historical Worked hours.** Reconcile eligible dated actuals across earlier payroll periods for each PA. Compare them with accepted actuals and estimates, confirm complete evidence before carrying aggregate shortfalls, and explicitly confirm weeks with no actual work. Apply the full outstanding signed difference in Week 1. The PDF's **Info only** line repeats the amount already included in Worked.
- **Historical Public Holiday hours.** Review qualifying shifts by PA and date, including explicit zero actuals. The application compares them with accepted dated holiday hours and applies the signed outstanding difference to Week 1 Public Holiday. Current dated entries and Worked hours stay separate. Earlier adjustments appear in an Info only PDF appendix. Christmas Day, actual Boxing Day and published substitutes remain separate dates.
- **Evidence and duplicate prevention.** Valid CSVs can include earlier and current shifts in the same file. Shift dates determine payroll attribution. Revised evidence can require a new choice or confirmation before sending. Once an adjustment is accepted, later revisions apply only the remaining difference. Replays and draft regeneration do not consume the same balance twice.
- **Dashboard and preparation.** Import Summary shows the latest recorded CSV file result, retains the last success after a later failure, and labels session-only activity. Empty panels point to their load actions. Payslip Delivery Status uses the selected-period payslip roster. Editable drafts offer missing holiday dates as unsaved zero-hour suggestions.

SQLite schema 42 is retained. For preparation steps and remaining limitations, see the [setup guide](docs/FIRST-TIME-SETUP.md#8-prepare-generate-and-send-timesheets) and [README](README.md#current-limitations).

## v1.0.7

The published installers, changes and compatibility notes are recorded in the [v1.0.7 release notes](https://github.com/arnieSkyNet/DirectPaymentTimesheets/releases/tag/v1.0.7).
