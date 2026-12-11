# Release builds and artifact-only packaging rehearsals

Current checkout descends from clean baseline
`995c3c8cf179dd522d595c20bbacce40a9b29304` (v1.0.7/schema42). The local
`DPTS-v1.0.7-Clean-Build` archive contains all ten baseline packages from run
`43763642406`; their SHA-256 hashes match the complete manifest and individual
sidecars. See [retained inventory](CLEAN-BASELINE-PACKAGES.json).

The 16 November 2026 working-tree remediation changed dependencies and source.
The baseline packages did not include those changes. That checkpoint called for a
reviewed commit and package set with applicable native checks. See
[security remediation](SECURITY-REMEDIATION.md). No native gates were activated.

Current source is v1.0.8, schema 42. Its Debian amd64 synthetic payroll acceptance does not establish native installer acceptance. The published installers remain v1.0.7. See the [changelog](../CHANGELOG.md) for the v1.0.8 source changes.

Historical v1.0.7 publication on 10 November 2026 is recorded in the inherited
README against `2ae393f`; that source is not the fresh repository baseline.
The following 7 November inventory is retained as an earlier checkpoint, not a
claim that v1.0.6 is currently the latest release:

> Current source is **unreleased v1.0.7/schema42** on
> `security/v1.0.7-phase1`. The latest published release is **v1.0.6** for all
> supported targets. A read-only GitHub release inventory check on 7 November 2026
> found its ten package assets plus `SHA256SUMS`, and no v1.0.7 release.
> See [published inventory](https://github.com/arnieSkyNet/DirectPaymentTimesheets/releases/tag/v1.0.6).
> This verifies publication metadata, not package contents, installation, hardware
> compatibility or current-source acceptance. No workflow was dispatched.

The older release inventories and test-run/source references below are historical
records. They retain their original versions and do not certify the current HEAD.

[v1.0.4](https://github.com/arnieSkyNet/DirectPaymentTimesheets/releases/tag/v1.0.4)
was published on 01 October 2026 from source commit
`20e84a54274e659a854af8959e7e23c99d13e676`. GitHub Actions rehearsal run
`36786057831` completed successfully for that exact commit. Its validated ten-package
inventory is:

- `direct-payment-timesheets_1.0.4_amd64.deb`
- `DirectPaymentTimesheets-1.0.4-linux-x86_64.AppImage`
- `direct-payment-timesheets_1.0.4_armhf.deb`
- `DirectPaymentTimesheets-1.0.4-linux-armhf.AppImage`
- `direct-payment-timesheets_1.0.4_arm64.deb`
- `DirectPaymentTimesheets-1.0.4-linux-aarch64.AppImage`
- `DirectPaymentTimesheets-1.0.4-windows-x86_64-setup.exe`
- `DirectPaymentTimesheets-1.0.4-windows-arm64-setup.exe`
- `DirectPaymentTimesheets-1.0.4-macos-arm64.dmg`
- `DirectPaymentTimesheets-1.0.4-macos-x86_64.dmg`

[v1.0.3](https://github.com/arnieSkyNet/DirectPaymentTimesheets/releases/tag/v1.0.3)
was published on 25 September 2026 from commit
`7415778d4cde1482b70102289e5ece2a33f2a235` and used schema 32. Package versions
come from Cargo.toml; references to 1.0.2 below describe earlier rehearsals and
hardware tests.

The packaging workflows remain artifact-only: they build and validate candidates,
but do not publish GitHub releases. Publication is a separate authorised action.

## Entry point and source identity

For a future candidate, after changes are reviewed, committed and pushed
**by an authorised operator**,
run `.github/workflows/package-rehearsal.yml` (Multi-platform package rehearsal).
Its `target` input accepts `all`, `linux-x86_64`, `linux-armv7`, `linux-aarch64`,
`windows-x86_64`, `windows-arm64`, `macos-arm64` or `macos-x86_64`. Start with `linux-armv7` to prove
the highest-risk path, then run `all` from the same reviewed revision.

The preparation job captures checkout HEAD and Cargo's package version. Every
reusable workflow checks out that exact SHA with persisted credentials disabled.
All workflows use `contents: read`, only manual/reusable triggers, and have **no
release publisher or tag/push trigger**. No GitHub Release can be created by these
jobs. The three platform workflows also accept independent manual dispatches for
diagnosis, but only the `all` orchestrator verifies a complete ten-package set.

Each package carries adjacent `.json` provenance and `.sha256` files. They record
source SHA, version, target, installation kind, tool pins and package digest.
An all-target run checks the exact package inventory, rejects duplicate/missing
packages, mixed revisions/versions and digest mismatches, flattens the packages,
and writes `rehearsal-manifest.json` and `SHA256SUMS`. Actions artifacts are retained
for 30 days. These workflows do not upload release assets. A failed platform prevents
the complete artifact; successful independent jobs can still be inspected.

## Targets

| Workflow target | Runner | Rust target | Packages (VERSION from Cargo) |
|---|---|---|---|
| linux-x86_64 | ubuntu-24.04 | x86_64-unknown-linux-gnu | direct-payment-timesheets_VERSION_amd64.deb; DirectPaymentTimesheets-VERSION-linux-x86_64.AppImage |
| linux-armv7 | ubuntu-24.04, cross compiler + QEMU | armv7-unknown-linux-gnueabihf | direct-payment-timesheets_VERSION_armhf.deb; DirectPaymentTimesheets-VERSION-linux-armhf.AppImage |
| linux-aarch64 | ubuntu-24.04-arm | aarch64-unknown-linux-gnu | direct-payment-timesheets_VERSION_arm64.deb; DirectPaymentTimesheets-VERSION-linux-aarch64.AppImage |
| windows-x86_64 | windows-2022 | x86_64-pc-windows-msvc | DirectPaymentTimesheets-VERSION-windows-x86_64-setup.exe |
| windows-arm64 | windows-2022, MSVC cross compiler | aarch64-pc-windows-msvc | DirectPaymentTimesheets-VERSION-windows-arm64-setup.exe |
| macos-arm64 | macos-15 | aarch64-apple-darwin | DirectPaymentTimesheets-VERSION-macos-arm64.dmg |
| macos-x86_64 | macos-15-intel | x86_64-apple-darwin | DirectPaymentTimesheets-VERSION-macos-x86_64.dmg |

## Linux and ARM32 execution

Linux builds use Rust 1.98.1 in a digest-pinned Debian 12 Bookworm container. Target
packaging uses a separately digest-pinned Bookworm container. Tool versions and
image digests are inventoried in `packaging/toolchain.json`; workflow references
are checked by packaging tests. Debian apt repositories receive security updates:
these are source-consistent builds, not a promise of bit-for-bit reproducibility.

`TARGET` is required. The mapping in `packaging/linux/common.sh` specifies Debian
and AppImage architecture and strip tool. `SOURCE_BINARY`, `STRIP` and
`OUTPUT_DIRECTORY` can override paths/tools. `SKIP_BUILD=1` requires an existing
binary plus its `.build.json` handoff metadata, validated against source, version,
target, installation kind and hash. Otherwise builds use `cargo build --release
--locked --target ...`. Output roots are isolated under
`target/packages/TARGET/{deb,appimage,tests}`. Do not reuse a deb-marked executable
for an AppImage; About/update guidance consumes this compile-time marker.

ARMv7 compilation runs on amd64, using `arm-linux-gnueabihf-gcc/g++/ar`, Rust's
ARMv7 hard-float target and `libssl-dev:armhf`. Target pkg-config paths exclude host
libraries. SQLite/compression dependencies compile with the target C toolchain.
Tests are compiled with `--no-run --message-format=json` and their exact executable
paths are captured. Both containers mount the repository at `/workspace` so those
paths and fixture references remain valid.

A pinned QEMU/binfmt image enables an ARMv7 Bookworm userspace on the x86 runner.
Inside that target container the workflow runs the compiled Rust tests, target
`dpkg-shlibdeps`, and ARMHF linuxdeploy/appimagetool. There is no architecture
inference from the host's uname. `dpkg --print-architecture` is used only to assert
that the selected packaging userspace matches the explicit target. ARM64 uses the
same scripts natively on the GitHub ARM64 runner.

ELF checks reject wrong class/machine, non-ARMv7/soft-float ARM32 and GLIBC symbol
requirements above 2.36. Debian dependencies are computed from the target binary,
with additional X11/Wayland/OpenGL/portal runtime dependencies for dynamically
loaded components. Packages include icons, desktop entries and the complete
checked-in licence/font/native notice tree.

AppImage tools are version- and SHA256-pinned in `packaging/linux/tools.json`:
linuxdeploy 1-alpha-20251107-1, appimagetool 1.9.1 and runtime 20251108. Tools are
extracted as data using Bookworm's `squashfs-tools` before execution; building
requires no FUSE device or mount. `appimage.py` checks the explicit target ELF
architecture (including ARM EABI5 hard-float), locates SquashFS from ELF section
bounds and invokes `unsquashfs`. It never executes the wrapper, including during
final package verification. This matters under QEMU: the AppImage `AI\x02`
identifier at ELF bytes 8–10 does not match the ARM binfmt rule's zero bytes,
even though the pinned ARMHF runtime and payload are the correct architecture.
Downloads retain their existing SHA256 pins and also receive ELF checks. AppDir
creation and AppImage assembly are separate, passing the pinned runtime explicitly
instead of allowing output-plugin runtime downloads. The runtime licence is also checksum-pinned and included. Copied distribution
libraries include their package copyright notices. The resulting image is extracted and
checked for executable architecture, desktop entry, notices and unresolved ELF
dependencies without starting the GUI. System graphics drivers and desktop portal
services remain host responsibilities.

ARMHF here means **ARMv7 hard-float**, not ARMv6 support for original Pi/Zero.
Choose by installed OS bitness, not just CPU capability. Bookworm is the Linux
baseline; AppImage does not remove the application's glibc requirements. QEMU
can validate CPU code/packaging, not Raspberry Pi graphics drivers or physical
hardware compatibility. Test the candidate on actual ARM32/ARM64 Raspberry Pi OS
before claiming those platforms supported.

## macOS

Each architecture builds natively and separately with Rust 1.98.1,
`DPT_INSTALLATION_KIND=macos`. The deployment minimums in
`packaging/toolchain.json` are **11.4 for Intel (`x86_64-apple-darwin`)** and
**12.0 for Apple Silicon (`aarch64-apple-darwin`)**. The packaging script selects
and exports `MACOSX_DEPLOYMENT_TARGET` before both Cargo test and release build,
so Rust and native dependencies use the same architecture-specific minimum.
The bundle has the matching `LSMinimumSystemVersion`, stable identifier
`io.github.arnieskynet.DirectPaymentTimesheets`, Cargo-derived versions, an icns
icon generated from the existing PNG and licence resources. UI/PDF fallback fonts
are already embedded; no database, user config or payroll files enter the bundle.

Native tools validate Info.plist, single architecture, the Mach-O deployment target
and system-only library links. Shared packaging validation requires Info.plist's
minimum and the executable's `vtool`-reported `minos` to match the selected target
(11.4 for Intel, 12.0 for arm64), both before signing and in the mounted DMG.
Artifact metadata also records the selected minimum. A final **ad-hoc** signature seals the completed
bundle; there is no Developer ID certificate, timestamp service, notarisation or
Universal binary. Ad-hoc signing satisfies executable integrity requirements but
does not establish publisher identity. `hdiutil` creates and verifies a compressed
UDZO DMG with an Applications shortcut, then mounts it read-only to inspect the
actual distributed bundle without launching it.

Intel macOS 11.4 and Apple Silicon macOS 12.0 acceptance testing remains pending.
The macOS 15 runner alone cannot establish backwards compatibility. Test a rebuilt
Intel artifact on an Intel Mac running exactly macOS 11.4, including first launch,
rendering, file dialogs, accessibility, database/backup and PDF operations.
Validate required STARTTLS and implicit TLS against platform trust stores, and
explicitly review any plaintext relay configuration.
Browser-downloaded unsigned/
unnotarised builds may need System Settings > Privacy & Security > Open Anyway
after the first attempted launch; do not disable Gatekeeper globally. Test that
flow on real Macs, including the minimum OS, before declaring release acceptance.
The [README installation guide](../README.md#macos) describes the intended GUI
procedure; its instructions do not imply that hardware acceptance is complete.

## Windows

The unsigned NSIS 3.12 per-user installer now has separate x86-64 and ARM64
payloads. `windows-arm64` uses `aarch64-pc-windows-msvc` (not ARM64EC or an
emulated x64 application), cross-compiled on windows-2022 with the ARM64 Visual
Studio C++ component and pinned Rust 1.98.1. ARM64 application and tests are checked with
`cargo check --locked --target aarch64-pc-windows-msvc --bins --tests`, without
linking test executables; x86-64 tests still execute. The ARM64 release build
still links the distributable executable. Both build with static CRT and Windows SDK
version/icon resources. Rust's [MSVC target documentation](https://doc.rust-lang.org/rustc/platform-support/windows-msvc.html)
specifies Windows 10 or later and supports architectural cross-compilation.

The builder verifies the binary handoff `.build.json` against checkout SHA,
version, target, installation kind and SHA256 before packaging. It then checks
PE machine (0x8664 for x64, 0xAA64 for ARM64), PE32+, GUI subsystem and embedded
version resources. This validates the application payload, not the standard x86
NSIS bootstrap, which runs under Windows ARM's x86 emulation. Artifact names,
output directories and provenance targets remain architecture-specific.

NSIS uses `AtLeastWin10` and `IsNativeARM64` from x64.nsh. The ARM64 installer
rejects non-ARM64 systems; the x64 installer directs ARM64 users to the native
installer before writing any files. The supported-OS manifest remains enabled.
Both use the same fixed LOCALAPPDATA program directory, shortcuts and 64-bit HKCU
uninstall key: upgrades replace the application, including an existing emulated
x64 installation on ARM64, without creating a parallel install. No payroll-data
paths are installed or removed. Uninstall retains its exact file list and only
removes empty directories; never recursive user-folder deletion. Close the app
before upgrading. No downgrade prevention or automatic update installation is added.

CI must verify cross-linking, resource inspection, pinned NSIS compilation and
both architecture branches. On actual Windows 10 ARM64 and Windows 11 ARM64,
build and run the tests natively and check fresh install, GUI startup/file dialogs/PDFs,
upgrade from an older per-user install (including x64 on ARM where applicable),
locked executable behaviour, and uninstall preserving disposable payroll data.
Check wrong-architecture rejection on x64 hardware. No ARM64 runtime compatibility
claim follows from compiling on an x64 Windows Server runner.
The earlier 1.0.2 x64 candidate was tested on Windows 10; that does not validate
the later published 1.0.3/1.0.4 ARM64 or rebuilt x64 packages.

## Validation and future rehearsal runs

Local checks: `cargo fmt`, `cargo fmt --check`, `cargo check --locked`,
`cargo test --locked`, `git diff --check`, `bash -n` for every shell script,
`python3 -B -m unittest discover -s packaging/tests -v`, actionlint, shellcheck,
and desktop-file validation. Packaging tests cover architecture/ABI rejection,
licence staging, binary handoff isolation, all-ten aggregation, digest/source
mismatches and artifact-only workflow constraints. On an x86 Linux host with
packaging tools, a disposable C executable also exercises real Debian packaging;
it is never executed or retained as an application package.

The historical local audit environment could not run Docker/QEMU or native macOS/Windows tools.
Full rehearsal 35541897015 at source
`15bd2620a45459bce3330453c4eb8a3b8bba1eb9` produced all nine 1.0.2 packages.
Those 1.0.2 Windows 10 and ARMHF packages received real-hardware testing. A later
startup-sizing change superseded those binaries. These are historical rehearsal
results, not the current download inventory: v1.0.6 is now published with all ten
packages. Publication alone does not establish completion of the remaining
hardware and minimum-OS checks documented here.

For future releases, the reviewed revision should complete these checks:

1. `package-rehearsal.yml`, target `linux-armv7`: prove cross-link, full tests under
   QEMU, ARMHF dependency discovery and both packages.
2. Same workflow, target `all`: prove all seven platform/architecture combinations, ten packages and
   final source/version/checksum aggregation. Use individual target inputs to
   diagnose a failing architecture, then repeat `all` at the final reviewed SHA.
3. Install/run only with disposable data on Debian 12/13, suitable Ubuntu/Mint,
   Raspberry Pi OS ARMv7/ARM64, Windows 10/11 and both Mac architectures including
   the proposed minimum. Validate file dialogs, PDF fonts, package upgrades and
   unsigned first-launch behaviour. No production email is needed.

Future workflow runs still require operator authorisation.

## Publication and future automation

The published v1.0.3 release corresponds to Cargo version 1.0.3 at the commit
above. Schema versioning remains separate. For future releases, require tag
`vVERSION` to match the tested manifest version and publish the verified package
set from that same revision.

Automated release publication is not enabled. A future tag workflow could call
these reusable builders with one captured commit and add a publishing job after
all ten artifacts verify. Builders must retain read-only permissions; only an
explicitly authorised publisher would gain release-write permission. No current
workflow creates, uploads to or publishes a GitHub Release.

### ARM Linux runtime validation

Packaged `arm` and `aarch64` executables (`deb`/`appimage` installation markers)
default `LIBGL_ALWAYS_SOFTWARE` to `1` at the beginning of `main`, before threads
or graphics initialisation. An explicit environment value is preserved. This
covers desktop, AppImage and direct executable launches without machine-specific
launcher edits. Source builds, x86-64 Linux, Windows and macOS keep their defaults.
The policy also applies to ARM64 packages, but ARM64 hardware validation remains
outstanding; it is not evidence that all ARM GPUs require software rendering.

On the tested ARMv7 Pi 3B+ / Bookworm / X11 / LXDE-pi, both 1.0.2 package
formats render correctly with the automatic software default, without manual
environment changes. The separate initial-window problem was observed as an
actual 1x1 X11 window despite a 1000x800 size hint. The startup-sizing guard now
rejects unusable monitor geometry and preserves a sensible default, without
forcing maximisation. Final rebuilt ARMHF packages still need a normal launch
confirming visible window dimensions without manual Maximise. No machine-specific
LXDE menu configuration is part of the package.

## Public downloads and future publication checks

The README links all ten v1.0.6 packages: six Linux packages, two Windows
installers and two macOS DMGs, plus the release checksum list. Older v1.0.4/v1.0.5
inventories above retain their historical provenance. No download link should
point to development v1.0.7 until matching assets are actually published.
The macOS bundle name is `Direct Payments Timesheets.app`; current packaging
configuration targets Intel 11.4 and Apple Silicon 12.0 with ad-hoc signing,
not Developer ID/notarisation. Configuration does not prove minimum-OS acceptance.

For future publication, verify all ten assets, same-source provenance and checksums
at a single reviewed revision. Record ARM32 window/graphics, ARM64 hardware,
Windows upgrade/uninstall and Mac first-launch/minimum-OS results. Neither this
documentation audit nor earlier successful native tests creates current-HEAD
platform sign-off. No publication or acceptance campaign is authorized by edits.

### Release-readiness checklist for development 1.0.7/schema42

These are checks for an authorised future release, not completed acceptance claims.
Published v1.0.6 packages remain the downloads until matching new assets are actually published.

- Verify Cargo/version, source SHA and manifest identity at one reviewed revision
  across all seven platform/architecture combinations and ten packages. Validate
  package digests, adjacent provenance/checksum files and the complete manifest;
  do not mix successful artifacts from different revisions.
- Verify every public asset name, download URL and checksum after authorised
  publication. Update badges only to assets that exist. Keep historical releases
  and macOS minimums clearly distinguished from current development.
- With disposable databases and separately isolated business folders, verify
  populated schema35-to-42 upgrades including committed WAL, verified original
  backups, failed/interrupted migration rollback and restart. Exercise reviewed
  legacy restore, stale approval, uncertainty blocking, transactional installation,
  post-commit configuration failure and retained recovery evidence. Never use an
  older executable as a recovery tool on upgraded data.
- Run Stage 1–8 payroll and delivery regressions: immutable resend acknowledgement,
  sickness corrections, signatures, source-change approvals, startup diagnostics,
  incomplete filing recovery, imported-hours corrections and audited uncertainty.
  Include default-enabled/disabled employer CC for first/corrected/resend timesheets,
  unchanged PA document routing, exact recipients/bytes, ambiguous SMTP errors,
  rejection, accepted transport with failed finalisation, interrupted claims,
  partial success and concurrent-instance locks. Preserve original PDFs, attempts,
  supplements, historical settlement and correction applications.
- Validate required STARTTLS and implicit TLS on each platform, including trusted,
  untrusted and wrong-host certificates, unavailable STARTTLS, authentication
  failure and no plaintext fallback. Verify legacy plaintext warnings, credential
  and diagnostic redaction, Unix restored-config permissions and Windows parent
  ACLs. Confirm ambiguous submission and lost acknowledgements retain their blocks.
  Review relay onward security and actual platform certificate stores; dependency
  features or successful email alone do not establish secure deployment.
- Record actual hardware acceptance for each claimed platform: ARM32 window and
  graphics behaviour, ARM64 Linux/Windows, Windows upgrade/uninstall, and both Mac
  architectures including Intel 11.4/ARM64 12.0 and browser-download first launch.
  Compilation, QEMU and modern CI runners do not establish those hardware results.
- Review documentation, fixtures, logs, package contents and provenance for private
  data, credentials and identifying local paths. Keep production databases/config,
  payroll files and real signatures out of packages and repository history.

See [SMTP settings](DOMAIN.md#smtp-configuration-and-security),
[delivery review](DOMAIN.md#reviewing-uncertain-delivery) and
[recovery safeguards](DATABASE-SCHEMA.md#verified-startup-upgrades-and-legacy-restore).


## Historical acceptance boundary — 7 November 2026

Superseded for source identity by the 16 November remediation status. The source
selections and pending tests below describe that historical checkpoint. The
reconciled legacy SMTP/native workflows are now explicitly disabled, not approved
selectors of their old project commits.

The pinned macOS SMTP workflow still selects application source `d3006b7c526042a7ea5a2ab5f108a2f0d393d5dd`,
not current v1.0.7 OAuth/amendment/settings code. Historical successful native
Keychain migration/restart evidence at that source is retained in the local
`macos-smtp-resumed-review-v107-20261020-1/REVIEW.md`; earlier failed attempts in
[the preparation record](MACOS-SMTP-KEYCHAIN-VERIFICATION.md) are not its final outcome.
Windows x64 password-migration evidence and the native macOS SQLite run also have
bounded historical source identities; see [credentials](SMTP-CREDENTIAL-STORAGE.md),
[ownership](SQLITE-CONNECTION-OWNERSHIP.md) and [email acceptance](EMAIL-SECURITY-ACCEPTANCE.md).
None certifies later changes or a same-HEAD package set.

Remaining sign-off includes live Microsoft authorization/refresh and provider
SMTP compatibility, applicable current-source native credential failure/migration
checks, Windows process-cleanup/SQLite/interactive scope, packaged GOV.UK HTTPS
retrieval, all-target packaging, supported hardware and minimum-OS/GUI acceptance.
The existing ignored tests require explicit scoped invocation; experimental native
SQLite terminal machinery is not a prerequisite and remains inactive. Do not
rerun completed historical campaigns or dispatch workflows merely to update prose.

## Corresponding source and clean packaging

Packaging now refuses dirty/untracked source. Run the notice checks and prepare
the exact source bundle and distribution-native annex described in
[corresponding source](CORRESPONDING-SOURCE.md) before binary distribution.
No existing build is relabelled or replaced by these changes.

## Packaging verification boundary

Linux and macOS packaging build a private candidate, snapshots it read-only, extracts and
checks that snapshot, then promotes it with its original SHA-256. Provenance
requires that verified digest; recording rejects changed bytes. Output promotion
uses an exclusive per-artifact lock. A stale lock aborts; assess an interrupted
build before removing its lock manually.

Windows builds use unique workspaces, committed NSIS controls, verified executable
copies, hashed generated includes and a hash-bound build manifest. Compiler input
files, NSIS resources and ancestor paths remain locked through compilation and
payload verification. Native `7z.exe` is required; missing tooling aborts without
downloading it. Extraction must exactly match approved notices, application/icon,
System plug-in and the generated uninstaller digest captured synchronously from
NSIS's uninstaller hook. The complete installer digest is captured by a
synchronous finalizer before the output is snapshotted; later candidate replacement
is rejected. Unknown extraction entries abort; do not waive them to
make a build pass. Native NSIS/7-Zip layout, sharing locks and uninstaller matching
still need acceptance evidence. Synthetic tests do not establish that evidence.

Destination notice/provenance paths are checked before writing; exclusive
same-directory temporary files and atomic replacement avoid following destination
links. Approval schema, lock binding, required notices and source hashes are
validated centrally for staging and compiler entry points. These safeguards assume
a trusted build account/toolchain; read-only snapshots do not constrain root or a
fully compromised build account. No native acceptance is claimed by these edits.

The final independent Linux review observed that the installed 7-Zip 25.01 lists
the existing NSIS baseline as `NSIS-3 Unicode BadCmd=13` and omits its generated
uninstaller. That extractor is not qualified for the new Windows gate. A native
Windows run must select an extractor that lists/extracts the generated uninstaller
and matches the captured digest. Do not remove the uninstaller check or assume a
particular newer version is accepted without testing it.
