//! The SftpUploader desktop app: Tauri 2 with the engine in-process.
//!
//! The IPC contract is the set of commands below; their TypeScript bindings
//! are generated from these Rust types (tauri-specta) into
//! `gui/src/ipc/bindings.ts` (see [`export_bindings`]). A Run streams over
//! two Channels: `events` (lossless) and `progress` (latest snapshot).

pub mod hub;
pub mod view;

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use sftpuploader_core::config::{ConfigInputs, Theme};
use sftpuploader_engine::clock::SystemClock;
use sftpuploader_engine::secrets::LayeredSecrets;
use sftpuploader_engine::sftp::SftpRemote;
use sftpuploader_engine::source::DefaultSourceFactory;
use sftpuploader_engine::{EngineDeps, ProgressSnapshot, RunEvent, RunId};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State};

use crate::hub::{AppError, AttachedRun, RunHub, RunSink, StartRun};
use crate::view::{AppInfo, UploadView};
use sftpuploader_core::plan_summary::PlanSummary;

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
            app_ready,
        ])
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
    let hub = RunHub::new(production_deps(), ConfigInputs::from_process(None, None));
    tauri::Builder::default()
        .manage(hub)
        .manage(SmokeTest(AtomicBool::new(smoke_test)))
        .invoke_handler(builder.invoke_handler())
        .setup(move |app| {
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
