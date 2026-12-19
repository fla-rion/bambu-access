# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Bambu Access is an accessible (screen reader and keyboard first), bilingual German/English front end for Bambu Studio, written in Rust with native wxWidgets controls (`wxdragon`). It does not slice itself: it drives the command line of the installed Bambu Studio. Supported on Windows and macOS.

## Commands

### Windows

Needs Rust with `x86_64-pc-windows-msvc` (the only Windows toolchain; `build.rs` refuses GNU), the Visual Studio Build Tools (C++) and CMake in the `PATH`.

```powershell
powershell -ExecutionPolicy Bypass -File scripts\setup.ps1     # once: fetches libclang into tools\libclang
cargo build --release
cargo test --release                                           # everything
cargo test --release --lib values_are_checked                  # one unit test
cargo test --release --test studio filament_change_at_height   # one integration test
cargo clippy --release --all-targets
```

### macOS

Needs Xcode Command Line Tools, Homebrew, and Rust via rustup.

```bash
bash scripts/setup-macos.sh                     # once: installs cmake, llvm, adds Rust targets
export LIBCLANG_PATH="$(brew --prefix llvm)/lib"
export PATH="$(brew --prefix llvm)/bin:$PATH"
cargo build --release --target aarch64-apple-darwin   # Apple Silicon
cargo build --release --target x86_64-apple-darwin    # Intel
cargo test --release --lib
```

- Always use `--release`. wxWidgets is compiled separately per profile, so a debug build costs many extra minutes.
- Do not run `cargo fmt`: the code is hand-formatted with long lines and there is no rustfmt config, so it would rewrite every file. Clippy's remaining warnings are known and stylistic.
- `tests/studio.rs` slices with the installed Bambu Studio and silently skips if it is missing (look for `skipped:` with `--nocapture`). It leaves folders `%TEMP%\bambu-access-test-*` (Windows) or `/tmp/bambu-access-test-*` (macOS) behind.
- Set `BAMBU_ACCESS_DATA` to a scratch folder when running the app for a test. Otherwise it reads and writes `%APPDATA%\BambuAccess` (Windows) or `~/Library/Application Support/BambuAccess` (macOS).
- Files passed as arguments to the exe are opened at start.
- `dist\` (git-ignored) holds the hand-copied exe and README for users.

## Architecture

`src/engine` works without a window and is what the tests cover; `src/ui` is the wxWidgets layer on top. Keep logic in `engine`.

**From project to G-code:** `project::Project` (models, printer, profiles, changed settings; also the save format and, without models, part of the config) → `job::settings` (complete profiles) → `job::prepare` (writes JSON files to a job folder and returns the arguments) → `studio::run` → `report::read` (describes the G-code in words, in place of a 3D preview). Errors for the user are a `studio::Problem` (title plus text on what to do); `studio::explain` translates exit results of Bambu Studio.

**Quirks of the Bambu Studio command line** that the code works around:
- Profile files are read literally: `inherits` and `include` are ignored and gaps silently become factory defaults. `presets::Store::flatten` therefore assembles every profile completely.
- `different_settings_to_system` must list the changes, or Bambu Studio resets them when it opens the exported file.
- Height ranges and model-level settings of grouped parts are dropped unless passed in `assembled_params` (`job::group_params`).
- STEP files are refused. `step.rs` calls the exported C++ functions of the OpenCASCADE 7.6 DLLs next to `bambu-studio.exe` with hand-written struct layouts. It runs in a second process (`bambu-access.exe --read-step`, handled first in `main.rs`) so that a crash stays harmless.
- `printer_model_id` in `slice_info.config` is read only from `resources/profiles/BBL/machine_full` of the installation, which normal installations lack, so it stays empty. Bambu Cloud refuses such files (error -25); `cloud::fill_model_id` writes the code from `profiles/<vendor>/machine/<printer_model>.json` after every slice and before printing.

**Printing on the printer** (Windows only, `engine/cloud.rs`, `engine/cloud_agent.rs`, `ui/print.rs`, `shim/`), ported from bambuprint (UI-Hater/bambuprint):
- It goes through Bambu Cloud with `bambu_networking.dll`, the network plugin Bambu Studio installs in `%APPDATA%\BambuStudio\plugins`, and with the sign-in Bambu Studio keeps there (config dir = the data folder of Bambu Studio). Without a sign-in the user is told to sign in once in Bambu Studio.
- The plugin passes MSVC C++ objects (`std::string`, `std::function`, `std::map`) by value. `shim/shim.cpp` loads it and offers `extern "C"` `bp_*` functions; every callback only queues an event for `bp_poll_event`. `shim/bambu_abi.hpp` must match `bambu_networking.hpp` of the installed Studio; `cloud::PLUGIN_LINE` names the plugin version it was checked against (first three parts), and other versions are refused with an explanation.
- The plugin runs in a second process (`bambu-access.exe --bambu-cloud`, handled first in `main.rs`) that reads `cloud::Setup` and `Command` lines on stdin and writes `Reply` lines on stdout, and ends with `TerminateProcess` because the plugin crashes in its own clean-up. `cloud::Client` is the window side.
- `cloud::setup` reads only `app.region` and `app.slicer_uuid` from `BambuStudio.conf`.
- Print jobs are signed by the plugin. Like Bambu Studio, the helper calls `update_cert` after the sign-in (it returns at once and works in the background) and `install_device_cert` when the plugin reports a printer as connected, on its `wait_info` message and right before `start_print`. Without that, sending ends with -26 (`BAMBU_NETWORK_SIGNED_ERROR`).
- `ui/session.rs` owns the one connection (second process) for the whole run, shared by printing and the printer tab; commands go through its queue one at a time. Starting it costs about 6 s (loading the plugin alone takes 3–4 s), so `session::prepare` starts it in the background at program start and after slicing, but only once `Config::last_printer` shows that Bambu Cloud printing is in use. The helper calls `connect_server` right after sign-in.
- `ui/monitor.rs` is the tab "Printer status" (last tab, Ctrl+0, Windows only). While it is shown it reads the state every 5 s and sends pause, resume, stop, speed and calibration as `cloud::Action` (JSON as in `DeviceManager.cpp` of Bambu Studio). The second process keeps the merged report of every subscribed printer (`Agent::remember`), so a status request is answered from it while reports keep coming. `Action::allowed` refuses commands that do not fit the state before anything is sent.
- Never start a real print to test this: use the printer list or a status request. The same goes for commands: never send one to a real printer to test.

**Settings table:** `assets/options.json` is generated by `scripts/generate-options.ps1` from the Bambu Studio sources (labels, German translations, limits, page layout). Fix problems in the generator, not in the JSON. `options.rs` loads it, and `ui/settings.rs` is the one editor for all of it, used for profiles, single models and height ranges via `Target`.

**UI:** `App` (`ui/mod.rs`) is a leaked `&'static` reached through `app()`, with its state in `RefCell`s. Release borrows before opening a dialog or calling anything that may fire events, because handlers borrow again. Each tab implements `Page::show()`, which refills it from the project on tab change and on `app().refresh()`; call `app().touch()` after changing the project. Background work goes through `app().spawn(work, tick, done)`, polled by a 100 ms timer; `done` runs on the UI thread. Changing the language rebuilds the window.

## Rules for the UI

- Every user-visible text is written in both languages at the place of use: `tr("Modelle", "Models")`, or `trf!` with placeholders. German texts say "du", "Strg" and "Umschalt"; menu accelerators must stay `Ctrl`/`Shift` for the wxWidgets parser.
- Create controls only through `widgets::Form`, which demands a label and sets the accessible name. Use `relabel` when a label changes later, and `Form::reading` (a read-only text field reachable with Tab) for longer text.
- Use `widgets::dialog` for own dialogs. It pushes its own status line, which `announce()` needs: NVDA (Windows) only accepts live region events from the foreground window. On macOS, `platform::announce_live_region` is a stub pending a VoiceOver NSAccessibility implementation.
- Windows keeps Enter away from list boxes, so it is caught with `on_char_hook`. That hook reacts only to real key presses, not to posted messages.
- Changing tabs must speak only the name of the tab: give every `Notebook` `widgets::focus_tabs_on_change`, and fill list boxes only through `set_list` and `set_line`. Windows reports the focus for selected list entries even when the list does not have it.
- Controls that are of no use in the current state are hidden, not disabled, so that nobody has to walk past them: put them in a `Form::group` and call `layout` on the page afterwards. Disable only what comes and goes with the selection. Show the new control and move the focus before hiding one that may have it; `App::refresh` catches the rest with `platform::focus_is_lost`.
- Wrong numbers are explained and replaced by the last valid value when the field is left (`Number`, `SettingsView::take_text`). Numbers accept comma and point (`i18n::parse_num`).
- For an automated check of names use MSAA or native UIA. The managed .NET `AutomationElement` API makes names of empty fields appear to be missing.

## Updater

- `ship-shape` (crates.io, wxDragon updater) does the work: GitHub Releases, minisign check, replacing the program, restart. `engine/update.rs` holds what it needs to know about the build; `ui/update.rs` starts checks (at start if `Config::check_updates`, and from Help and the Options tab) and quits for the install.
- `build.rs` passes `BAMBU_ACCESS_CHANNEL` (stable/dev, default dev), `BAMBU_ACCESS_VERSION` (tag of a stable build, otherwise `CARGO_PKG_VERSION`), `BAMBU_ACCESS_COMMIT` (`GITHUB_SHA` or `git rev-parse HEAD`), `BAMBU_ACCESS_REPO` (`GITHUB_REPOSITORY`, default `UI-Hater/bambu-access`) and `BAMBU_ACCESS_PUBKEY` (repository variable `MINISIGN_PUBLIC_KEY`, or the key line of `assets/minisign.pub`). An empty key builds without updates.
- Stable compares the version with the newest published release tag; dev compares the commit with the first line (`- 1a2b3c4 message`) of the notes of the pre-release `latest`, which `dev.yml` rewrites on every push to `master`. Asset names are fixed: `bambu-access.zip`, `bambu-access.dmg`, each with `.minisig`. The zip has the files at its top level, because it is unpacked over the program folder.
- ship-shape ends the process 15 seconds after asking it to quit, so `quit_for_update` does not ask about saving: it writes unsaved work to `nach-update.bambuaccess` in the data folder, and `restore_after_update` opens it at the next start.
- The dialogs of ship-shape are English source texts translated with gettext (patois). `po/de.po` holds the German texts; after changing it, rebuild `locale/de/LC_MESSAGES/bambu-access.mo` (`msgfmt --check -o locale/de/LC_MESSAGES/bambu-access.mo po/de.po`). Both are committed, so the build needs no gettext. `i18n::set_lang` also switches the patois locale. After a ship-shape upgrade, look for new `t("…")` strings in its sources.
- A check keeps a pointer to the frame it started from. Changing the language rebuilds the window, so a check that is still running at that moment shows its dialog on a window that no longer exists.

## Build details

- CI and releases build Windows with `x86_64-pc-windows-msvc`: with GNU, wxdragon-sys does not find `wxmsw33u_adv` on the GitHub runners. `.cargo/config.toml` sets `+crt-static` for MSVC, so the exe needs no Visual C++ Redistributable; check with `dumpbin /dependents` that it does not import `vcruntime140.dll`.
- `build.rs` embeds the Windows manifest (common controls v6, DPI) and compiles `shim/shim.cpp` with `cc` (MSVC, static CRT like the rest).
- Platform-specific code lives in `src/platform/`: `windows.rs` and `macos.rs` each implement `system_lang`, `fatal_error`, `announce_live_region`, `mark_tab`, `focus_is_lost`, `is_foreground`, `studio_candidates`, `studio_data_dir`, `app_data_dir`, `documents_dir`, `downloads_dir`, `spawn_error_detail`, `shell_open`, `open_with`, `protect_secret`, `reveal_secret`, `forget_secret`.
- On macOS the program file is `BambuStudio.app/Contents/MacOS/BambuStudio` and the profiles are in `Contents/Resources/profiles`; `studio::detect` also accepts the `.app` bundle itself.
- STEP file support (`src/engine/step.rs`) and printing on the printer are Windows-only; STEP uses the OpenCASCADE DLLs shipped with Bambu Studio.
- `%APPDATA%\BambuStudio\BambuStudio.conf` (Windows) or `~/Library/Application Support/BambuStudio/BambuStudio.conf` (macOS) contains the printer's access code. `config::from_studio` reads only its `presets` part; keep it that way and never print the file.
- The Thingiverse token is never written in plain text: `Config::save` stores it with `platform::protect_secret` (DPAPI on Windows, the keychain on macOS) in `thingiverse_token_protected`. Read and set it only through `Config::thingiverse_token` and `set_thingiverse_token`.
- License is AGPL-3.0-only because setting names and descriptions come from Bambu Studio.
