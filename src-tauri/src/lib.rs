//! The SftpUploader desktop app: Tauri 2 with the engine in-process.
//!
//! The IPC contract is the set of commands below; their TypeScript bindings
//! are generated from these Rust types (tauri-specta) into
//! `gui/src/ipc/bindings.ts` (see [`export_bindings`]). A Run streams over
//! two Channels: `events` (lossless) and `progress` (latest snapshot).

pub mod history;
pub mod hub;
pub mod settings;
pub mod view;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use sftpuploader_core::config::{ConfigInputs, Problem, Theme};
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::logging::{
    LogHandle, LogSetup, Redactor, Surface, install_panic_hook, panic_masker,
};
use sftpuploader_engine::secrets::{LayeredSecrets, Secret};
use sftpuploader_engine::sftp::SftpRemote;
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{EngineDeps, ProgressSnapshot, RunEvent, RunId};
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};

use sftpuploader_core::plan_summary::PlanSummary;
use sftpuploader_core::restore::{RestoreEvent, RestoreReport, RestoreRequest};

use crate::history::{RunFileRow, RunSummary};
use crate::hub::{AppError, AppErrorCode, AttachedRun, ConnectionTest, RunHub, RunSink, StartRun};
use crate::settings::{
    DiagnosticsPreview, PatternCheck, ProfileFolder, ProfileView, SaveOutcome, SecretView,
    Settings, SettingsEdit, SettingsView,
};
use crate::view::{AppInfo, UploadView};

/// The event the window gets when the backend hit an internal error (a
/// panic); it shows the internal-error dialog offering a diagnostics export.
pub const INTERNAL_ERROR_EVENT: &str = "internal-error";

/// The payload of [`INTERNAL_ERROR_EVENT`]: a masked one-line message.
#[derive(Debug, Clone, serde::Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct InternalError {
    pub message: String,
}

static APP: OnceLock<AppHandle> = OnceLock::new();

/// The command-line flag of the launch smoke test: the app exits 0 as soon
/// as the front end has rendered and called `app_ready`.
pub const SMOKE_TEST_FLAG: &str = "--smoke-test";
/// How long the smoke test waits for the front end before exiting 1.
const SMOKE_TEST_TIMEOUT: Duration = Duration::from_secs(60);

struct SmokeTest(AtomicBool);

/// Forwards a Run to the window's two Channels.
struct ChannelSink {
    events: Channel<RunEvent>,
    progress: Channel<ProgressSnapshot>,
}

impl RunSink for ChannelSink {
    fn event(&self, event: &RunEvent) -> bool {
        self.events.send(event.clone()).is_ok()
    }

    fn progress(&self, snapshot: &ProgressSnapshot) -> bool {
        self.progress.send(snapshot.clone()).is_ok()
    }
}

/// Starts a Run (Upload now or Dry Run) over the checked Sources.
#[tauri::command]
async fn start_run(
    hub: State<'_, RunHub>,
    request: StartRun,
    events: Channel<RunEvent>,
    progress: Channel<ProgressSnapshot>,
) -> Result<RunId, AppError> {
    hub.start(request, Arc::new(ChannelSink { events, progress }))
}

/// Re-attaches a (reloaded) window to the current or last Run: its events
/// so far are sent again on `events`, then the live ones.
#[tauri::command]
async fn active_run(
    hub: State<'_, RunHub>,
    events: Channel<RunEvent>,
    progress: Channel<ProgressSnapshot>,
) -> Result<Option<AttachedRun>, AppError> {
    Ok(hub.attach(Arc::new(ChannelSink { events, progress })))
}

#[tauri::command]
async fn cancel_run(hub: State<'_, RunHub>, run_id: RunId) -> Result<(), AppError> {
    hub.cancel(run_id)
}

#[tauri::command]
async fn upload_view(hub: State<'_, RunHub>) -> Result<UploadView, AppError> {
    Ok(view::upload_view(hub.inputs()))
}

/// The Plan Summary of the latest Dry Run since the app launched.
#[tauri::command]
async fn latest_plan_summary(hub: State<'_, RunHub>) -> Result<Option<PlanSummary>, AppError> {
    Ok(hub.latest_plan_summary())
}

#[tauri::command]
async fn app_info(hub: State<'_, RunHub>) -> Result<AppInfo, AppError> {
    Ok(view::app_info(hub.inputs()))
}

/// Saves the theme as the user's `ui.theme`.
#[tauri::command]
async fn set_theme(hub: State<'_, RunHub>, theme: Theme) -> Result<(), AppError> {
    view::set_theme(hub.inputs(), theme)
}

/// History's "Retry N failed": a new Run limited to the files that failed
/// in Run `run_id`, streamed like `start_run`.
#[tauri::command]
async fn retry_failed(
    hub: State<'_, RunHub>,
    run_id: RunId,
    events: Channel<RunEvent>,
    progress: Channel<ProgressSnapshot>,
) -> Result<RunId, AppError> {
    hub.retry_failed(run_id, Arc::new(ChannelSink { events, progress }))
}

/// Answers a `hostKeyPrompt` event: accepting saves the key and the Run
/// connects; rejecting ends it with exit code 3.
#[tauri::command]
async fn confirm_host_key(
    hub: State<'_, RunHub>,
    run_id: RunId,
    accept: bool,
) -> Result<(), AppError> {
    hub.confirm_host_key(run_id, accept)
}

/// The Run History, newest first (every account's Runs on this Data
/// Directory).
#[tauri::command]
async fn list_runs(hub: State<'_, RunHub>) -> Result<Vec<RunSummary>, AppError> {
    let hub = hub.inner().clone();
    blocking(move || hub.list_runs()).await
}

/// The local per-file Report of one past Run (real paths; stays local).
#[tauri::command]
async fn list_run_files(
    hub: State<'_, RunHub>,
    run_id: RunId,
) -> Result<Vec<RunFileRow>, AppError> {
    let hub = hub.inner().clone();
    blocking(move || hub.list_run_files(run_id)).await
}

/// The files a running Run is uploading now (History polls it while a
/// running Run's Report is open).
#[tauri::command]

async fn list_file_progress(
    hub: State<'_, RunHub>,
    run_id: RunId,
) -> Result<Vec<RunFileRow>, AppError> {
    let hub = hub.inner().clone();
    blocking(move || hub.list_file_progress(run_id)).await
}

/// Asks a running Run to cancel, this window's or another process's.
/// False when it is not running.
#[tauri::command]
async fn request_cancel(hub: State<'_, RunHub>, run_id: RunId) -> Result<bool, AppError> {
    hub.request_cancel(run_id).await
}

/// Settings' Test connection: one connection to the saved Destination.
#[tauri::command]
async fn test_connection(hub: State<'_, RunHub>) -> Result<ConnectionTest, AppError> {
    hub.test_connection().await
}

/// Writes the latest Dry Run's Plan Summary (masked JSON) to `path`.
#[tauri::command]
async fn export_plan_summary(hub: State<'_, RunHub>, path: String) -> Result<(), AppError> {
    hub.export_plan_summary(Path::new(&path))
}

/// Restores a Source from downloaded objects and their Manifest (local
/// only), one event per file on `events`.
#[tauri::command]
async fn restore(
    request: RestoreRequest,
    events: Channel<RestoreEvent>,
) -> Result<RestoreReport, AppError> {
    blocking(move || {
        Ok(sftpuploader_core::restore::restore(&request, &mut |e| {
            let _ = events.send(e.clone());
        }))
    })
    .await
}

/// Opens the project's releases page (Help) in the default browser. Only
/// this fixed address: the window cannot open arbitrary URLs.
#[tauri::command]
async fn open_releases_page() -> Result<(), AppError> {
    let url = view::RELEASES_URL;
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut c = std::process::Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    };
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = std::process::Command::new("xdg-open");
    command
        .arg(url)
        .spawn()
        .map(|_| ())
        .map_err(|e| AppError::new(AppErrorCode::Io, format!("cannot open {url}: {e}")))
}

// ---- Settings ---------------------------------------------------------

/// Every setting with its layer, lock and machine value; the Sources; the
/// problems of the saved configuration.
#[tauri::command]
async fn settings_view(settings: State<'_, Arc<Settings>>) -> Result<SettingsView, AppError> {
    let settings = settings.inner().clone();
    blocking(move || Ok(settings.view())).await
}

/// The problems the batch would leave, without saving.
#[tauri::command]
async fn validate_settings(
    settings: State<'_, Arc<Settings>>,
    edits: Vec<SettingsEdit>,
) -> Result<Vec<Problem>, AppError> {
    let settings = settings.inner().clone();
    blocking(move || settings.validate(edits)).await
}

/// The one Save: validates the whole batch, writes it only without errors.
#[tauri::command]
async fn save_settings(
    settings: State<'_, Arc<Settings>>,
    edits: Vec<SettingsEdit>,
) -> Result<SaveOutcome, AppError> {
    let settings = settings.inner().clone();
    blocking(move || settings.save(edits)).await
}

/// The rule editor's live pattern check: counts only, never file names.
#[tauri::command]
async fn test_pattern(
    settings: State<'_, Arc<Settings>>,
    source: Option<String>,
    key: Option<String>,
    pattern: String,
) -> Result<PatternCheck, AppError> {
    let settings = settings.inner().clone();
    blocking(move || Ok(settings.test_pattern(source.as_deref(), key.as_deref(), &pattern))).await
}

#[tauri::command]
async fn list_profiles(settings: State<'_, Arc<Settings>>) -> Result<Vec<ProfileView>, AppError> {
    settings.list_profiles()
}

/// Copies a profile into the user's own folder under a new name.
#[tauri::command]
async fn duplicate_profile(
    settings: State<'_, Arc<Settings>>,
    name: String,
    new_name: String,
) -> Result<(), AppError> {
    settings.duplicate_profile(&name, &new_name)
}

/// Imports a profile file into the user's own folder (validated first);
/// returns its name.
#[tauri::command]
async fn import_profile(
    settings: State<'_, Arc<Settings>>,
    path: String,
    replace: bool,
) -> Result<String, AppError> {
    settings.import_profile(Path::new(&path), replace)
}

#[tauri::command]
async fn export_profile(
    settings: State<'_, Arc<Settings>>,
    name: String,
    folder: ProfileFolder,
    path: String,
) -> Result<(), AppError> {
    settings.export_profile(&name, folder, Path::new(&path))
}

#[tauri::command]
async fn delete_profile(
    settings: State<'_, Arc<Settings>>,
    name: String,
    folder: ProfileFolder,
) -> Result<(), AppError> {
    settings.delete_profile(&name, folder)
}

/// Secret names and states; values never leave the backend.
#[tauri::command]
async fn list_secrets(settings: State<'_, Arc<Settings>>) -> Result<Vec<SecretView>, AppError> {
    Ok(settings.list_secrets())
}

/// Stores a Secret (write-only).
#[tauri::command]
async fn set_secret(
    settings: State<'_, Arc<Settings>>,
    name: String,
    value: String,
) -> Result<(), AppError> {
    settings.set_secret(&name, Secret::new(value))
}

#[tauri::command]
async fn clear_secret(settings: State<'_, Arc<Settings>>, name: String) -> Result<(), AppError> {
    settings.clear_secret(&name)
}

/// Opens the log folder in the file manager.
#[tauri::command]
async fn open_log_folder(settings: State<'_, Arc<Settings>>) -> Result<(), AppError> {
    let dir = settings
        .log_dir()
        .map(Path::to_path_buf)
        .ok_or_else(|| AppError::new(AppErrorCode::NotFound, "there is no log folder"))?;
    std::fs::create_dir_all(&dir).map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?;
    open_in_desktop(dir.as_os_str())
}

/// Collects the Diagnostics Bundle and shows what it holds.
#[tauri::command]
async fn diagnostics_preview(
    settings: State<'_, Arc<Settings>>,
) -> Result<DiagnosticsPreview, AppError> {
    let settings = settings.inner().clone();
    blocking(move || Ok(settings.diagnostics_preview())).await
}

/// Saves the previewed Diagnostics Bundle to `path`.
#[tauri::command]
async fn export_diagnostics(
    settings: State<'_, Arc<Settings>>,
    path: String,
) -> Result<(), AppError> {
    settings.export_diagnostics(Path::new(&path))
}

/// Opens a folder or a fixed URL with the desktop's default handler.
fn open_in_desktop(target: &std::ffi::OsStr) -> Result<(), AppError> {
    #[cfg(target_os = "macos")]
    let mut command = std::process::Command::new("open");
    #[cfg(target_os = "windows")]
    let mut command = std::process::Command::new("explorer");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let mut command = std::process::Command::new("xdg-open");
    command.arg(target).spawn().map(|_| ()).map_err(|e| {
        AppError::new(
            AppErrorCode::Io,
            format!("cannot open {}: {e}", target.to_string_lossy()),
        )
    })
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| AppError::new(AppErrorCode::Io, e.to_string()))?
}

/// The front end has rendered. Ends the launch smoke test.
#[tauri::command]
fn app_ready(app: AppHandle, smoke: State<'_, SmokeTest>) {
    if smoke.0.load(Ordering::Relaxed) {
        app.exit(0);
    }
}

/// The command set and its types, for the invoke handler and the bindings.
pub fn specta_builder() -> tauri_specta::Builder<tauri::Wry> {
    tauri_specta::Builder::<tauri::Wry>::new()
        .commands(tauri_specta::collect_commands![
            start_run,
            active_run,
            cancel_run,
            upload_view,
            latest_plan_summary,
            app_info,
            set_theme,
            retry_failed,
            confirm_host_key,
            list_runs,
            list_run_files,
            list_file_progress,
            request_cancel,
            export_plan_summary,
            restore,
            open_releases_page,
            settings_view,
            validate_settings,
            save_settings,
            test_pattern,
            test_connection,
            list_profiles,
            duplicate_profile,
            import_profile,
            export_profile,
            delete_profile,
            list_secrets,
            set_secret,
            clear_secret,
            open_log_folder,
            diagnostics_preview,
            export_diagnostics,
            app_ready,
        ])
        .typ::<InternalError>()
        // Byte and file counts stay far below 2^53.
        .dangerously_cast_bigints_to_number()
}

/// Writes the TypeScript bindings of [`specta_builder`] to `path`.
pub fn export_bindings(path: &Path) -> Result<(), String> {
    specta_builder()
        .export(
            specta_typescript::Typescript::default().header(
                "// Generated from Rust by tauri-specta. Do not edit; run `npm run bindings`.\n",
            ),
            path,
        )
        .map_err(|e| e.to_string())
}

/// Installs the GUI's logging (file in the log folder, window level
/// `ui.log_level`, Secret values redacted) and the panic hook that logs a
/// masked backtrace and tells the window. Once per process.
fn install_logging(
    inputs: &ConfigInputs,
    secrets: &LayeredSecrets,
) -> (Option<LogHandle>, Option<PathBuf>) {
    let env = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
    let loaded = sftpuploader_core::config::load(inputs);
    let config = loaded.config().cloned().unwrap_or_default();
    let setup = LogSetup::from_config(Surface::Gui, &config, &env)
        .redactor(Redactor::for_secrets(secrets, loaded.config()));
    let log_dir = setup.log_dir().map(Path::to_path_buf);
    let handle = setup.build().ok().and_then(|l| l.install_global().ok());
    install_panic_hook(panic_masker(&env));
    let logged = std::panic::take_hook();
    let masker = panic_masker(&env);
    std::panic::set_hook(Box::new(move |info| {
        logged(info);
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "(no message)".to_owned());
        if let Some(app) = APP.get() {
            let _ = app.emit(
                INTERNAL_ERROR_EVENT,
                InternalError {
                    message: masker.mask(&message),
                },
            );
        }
    }));
    (handle, log_dir)
}

/// The production adapters behind the engine's seams.
fn production_deps() -> EngineDeps {
    EngineDeps {
        remote: Arc::new(SftpRemote::new()),
        sources: Arc::new(DefaultSourceFactory),
        clock: Arc::new(SystemClock),
        secrets: Arc::new(LayeredSecrets::from_process().0),
    }
}

/// Runs the app until its window closes.
pub fn run() {
    let smoke_test = std::env::args().any(|a| a == SMOKE_TEST_FLAG);
    let builder = specta_builder();
    let inputs = ConfigInputs::from_process(None, None);
    let (secrets, _) = LayeredSecrets::from_process();
    let (logs, log_dir) = install_logging(&inputs, &secrets);
    let settings = Arc::new(Settings::new(inputs.clone(), secrets, logs, log_dir));
    let hub = RunHub::new(production_deps(), inputs);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(hub)
        .manage(settings)
        .manage(SmokeTest(AtomicBool::new(smoke_test)))
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
            let _ = APP.set(app.handle().clone());
            if smoke_test {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(SMOKE_TEST_TIMEOUT);
                    eprintln!("smoke test: the front end did not report ready");
                    handle.exit(1);
                });
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title("SftpUploader");
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("the Tauri app runs");
}
