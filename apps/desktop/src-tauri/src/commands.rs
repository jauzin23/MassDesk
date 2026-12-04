use crate::catalog::{refresh_catalog as fetch_and_parse_catalog, CatalogSnapshot};
use crate::contracts::{
    ActivationTarget, ArtifactProvenance, CatalogView, DiagnosticObservation, DownloadJob,
    InstallArchitecture, InstallConflict, Inventory, Observation, Operation, ProcessOutcome,
    ReconciliationSummary, UserPreferences,
};
use crate::downloads::manager::{DownloadManager, TauriJobSink};
use crate::events::{
    unix_timestamp_secs, EventBus, EVENT_INVENTORY_CHANGED, EVENT_OPERATION_CHANGED,
    EVENT_SOURCE_CHANGED,
};
pub use crate::install::inventory::correlate_inventory;
use crate::install::runner::{InstallManager, TauriInstallSink, WindowsToastNotifier};
use crate::lifecycle::RunMode;
use crate::storage::db::RefreshUpdate;
use crate::storage::{
    cleanup_download_files as remove_owned_downloads, AppPaths, CleanupSummary, Database,
    DownloadFile,
};
use crate::upstream::manifest::ArtifactManifest;
use crate::upstream::runner::{ActivationRunResult, UpstreamManager};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, State};

pub struct AppState {
    pub mode: RunMode,
    pub paths: AppPaths,
    pub db: Arc<Mutex<Database>>,
    pub events: Arc<EventBus>,
    pub downloads: Arc<DownloadManager>,
    pub install: Arc<InstallManager>,
    pub upstream: Arc<UpstreamManager>,
}

impl AppState {
    pub fn new(
        app: &AppHandle,
        mode: RunMode,
        paths: AppPaths,
        db: Database,
        manifest: ArtifactManifest,
    ) -> Self {
        let db = Arc::new(Mutex::new(db));
        let events = Arc::new(EventBus::default());
        let job_sink = Arc::new(TauriJobSink::new(app.clone(), Arc::clone(&events)));
        let install_sink = Arc::new(TauriInstallSink::new(app.clone(), Arc::clone(&events)));
        let downloads = Arc::new(DownloadManager::new(
            Arc::clone(&db),
            paths.downloads_dir.clone(),
            job_sink,
        ));
        let install = Arc::new(InstallManager::new(
            Arc::clone(&db),
            paths.downloads_dir.clone(),
            install_sink,
        ));
        let upstream = Arc::new(UpstreamManager::new(
            Arc::clone(&db),
            paths.data_dir.clone(),
            manifest,
        ));
        Self {
            mode,
            paths,
            db,
            events,
            downloads,
            install,
            upstream,
        }
    }
}

pub fn run_catalog_refresh(
    app: &AppHandle,
    db: &Arc<Mutex<Database>>,
    events: &Arc<EventBus>,
) -> Result<CatalogView, String> {
    let previous: Option<CatalogSnapshot> = {
        let guard = db.lock().map_err(|_| "database lock poisoned".to_owned())?;
        guard.catalog().map_err(|error| error.to_string())?.snapshot
    };

    let update: RefreshUpdate = {
        let result = fetch_and_parse_catalog(previous.as_ref());
        result.into()
    };

    let timestamp = unix_timestamp_secs();
    let view = {
        let mut guard = db.lock().map_err(|_| "database lock poisoned".to_owned())?;
        guard
            .save_refresh(update, timestamp)
            .map_err(|error| error.to_string())?;
        guard.catalog().map_err(|error| error.to_string())?
    };

    events.emit_main(app, EVENT_SOURCE_CHANGED, view.source.clone());
    Ok(view)
}

#[tauri::command]
pub fn get_catalog(state: State<'_, AppState>) -> Result<CatalogView, String> {
    let guard = state
        .db
        .lock()
        .map_err(|_| "database lock poisoned".to_owned())?;
    guard.catalog().map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn refresh_catalog(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<CatalogView, String> {
    let db = Arc::clone(&state.db);
    let events = Arc::clone(&state.events);
    tauri::async_runtime::spawn_blocking(move || run_catalog_refresh(&app, &db, &events))
        .await
        .map_err(|error| format!("catalog refresh task failed: {error}"))?
}

#[tauri::command]
pub fn list_downloads(state: State<'_, AppState>) -> Result<Vec<DownloadJob>, String> {
    state
        .downloads
        .list_jobs()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn start_download(
    state: State<'_, AppState>,
    variant_id: String,
    install_architecture: InstallArchitecture,
) -> Result<DownloadJob, String> {
    state
        .downloads
        .start_download(&variant_id, install_architecture)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn pause_download(state: State<'_, AppState>, job_id: String) -> Result<DownloadJob, String> {
    state
        .downloads
        .pause_download(&job_id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn resume_download(state: State<'_, AppState>, job_id: String) -> Result<DownloadJob, String> {
    state
        .downloads
        .resume_download(&job_id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn restart_download(state: State<'_, AppState>, job_id: String) -> Result<DownloadJob, String> {
    state
        .downloads
        .restart_download(&job_id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn cancel_download(
    state: State<'_, AppState>,
    job_id: String,
    delete_files: bool,
) -> Result<DownloadJob, String> {
    state
        .downloads
        .cancel_download(&job_id, delete_files)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn get_inventory(state: State<'_, AppState>) -> Result<Inventory, String> {
    if state.mode.is_smoke() {
        return Ok(Inventory::default());
    }
    let inv = state
        .install
        .scan_inventory()
        .map_err(|error| error.to_string())?;
    let diag = state
        .upstream
        .latest_diagnostic()
        .map_err(|error| error.to_string())?;
    Ok(correlate_inventory(inv, diag.as_ref()))
}

#[tauri::command]
pub fn check_install_conflict(
    state: State<'_, AppState>,
    job_id: String,
) -> Result<Option<InstallConflict>, String> {
    if state.mode.is_smoke() {
        return Ok(None);
    }
    state
        .install
        .check_conflict(&job_id)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn check_selection_conflict(
    state: State<'_, AppState>,
    edition_id: String,
    install_architecture: InstallArchitecture,
) -> Result<Option<InstallConflict>, String> {
    if state.mode.is_smoke() {
        return Ok(None);
    }
    state
        .install
        .check_selection_conflict(&edition_id, install_architecture)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn install(
    state: State<'_, AppState>,
    job_id: String,
    acknowledge_conflict: bool,
) -> Result<Operation, String> {
    state
        .mode
        .require_external_operation()
        .map_err(|error| error.to_string())?;
    state
        .install
        .install(&job_id, acknowledge_conflict)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn list_operations(state: State<'_, AppState>) -> Result<Vec<Operation>, String> {
    state
        .install
        .list_operations()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn reconcile_operations(state: State<'_, AppState>) -> Result<ReconciliationSummary, String> {
    if state.mode.is_smoke() {
        return Ok(ReconciliationSummary::default());
    }
    state
        .install
        .reconcile_operations()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn get_artifact_provenance(
    state: State<'_, AppState>,
) -> Result<Vec<ArtifactProvenance>, String> {
    Ok(state.upstream.provenance())
}

#[tauri::command]
pub fn get_latest_diagnostic(
    state: State<'_, AppState>,
) -> Result<Option<DiagnosticObservation>, String> {
    state
        .upstream
        .latest_diagnostic()
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn diagnose(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<DiagnosticObservation, String> {
    state
        .mode
        .require_external_operation()
        .map_err(|error| error.to_string())?;
    let upstream = Arc::clone(&state.upstream);
    let install = Arc::clone(&state.install);
    let events = Arc::clone(&state.events);
    tauri::async_runtime::spawn_blocking(move || {
        let diag = upstream.diagnose().map_err(|error| error.to_string())?;
        if let Ok(inv) = install.scan_inventory() {
            let correlated = correlate_inventory(inv, Some(&diag));
            events.emit_main(&app, EVENT_INVENTORY_CHANGED, correlated);
        }
        Ok(diag)
    })
    .await
    .map_err(|error| format!("diagnostic task failed: {error}"))?
}

#[tauri::command]
pub async fn activate_office(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Operation, String> {
    run_activation_command(app, state, ActivationTarget::Office).await
}

#[tauri::command]
pub async fn activate_windows(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<Operation, String> {
    run_activation_command(app, state, ActivationTarget::Windows).await
}

fn activation_succeeded(target: ActivationTarget, res: &ActivationRunResult) -> bool {
    if res.operation.process_outcome != ProcessOutcome::Exited
        || res.operation.exit_code != Some(0)
        || res.operation.error.is_some()
    {
        return false;
    }
    let Some(diag) = res.diagnosis.as_ref() else {
        return false;
    };
    match target {
        ActivationTarget::Office => diag.office_license == Observation::Confirmed,
        ActivationTarget::Windows => diag.windows_license == Observation::Confirmed,
    }
}

fn activation_success_notification(target: ActivationTarget) -> (&'static str, &'static str) {
    match target {
        ActivationTarget::Office => (
            "Ativação do Office concluída",
            "O Microsoft Office foi ativado com sucesso.",
        ),
        ActivationTarget::Windows => (
            "Ativação do Windows concluída",
            "O Windows foi ativado com sucesso.",
        ),
    }
}

async fn run_activation_command(
    app: AppHandle,
    state: State<'_, AppState>,
    target: ActivationTarget,
) -> Result<Operation, String> {
    state
        .mode
        .require_external_operation()
        .map_err(|error| error.to_string())?;
    let upstream = Arc::clone(&state.upstream);
    let install = Arc::clone(&state.install);
    let events = Arc::clone(&state.events);
    tauri::async_runtime::spawn_blocking(move || {
        let res = upstream
            .run_activation(target)
            .map_err(|error| error.to_string())?;
        events.emit_main(&app, EVENT_OPERATION_CHANGED, res.operation.clone());
        if let Ok(inv) = install.scan_inventory() {
            let correlated = correlate_inventory(inv, res.diagnosis.as_ref());
            events.emit_main(&app, EVENT_INVENTORY_CHANGED, correlated);
        }
        if activation_succeeded(target, &res) {
            let (title, body) = activation_success_notification(target);
            WindowsToastNotifier.notify(title, body);
        }
        Ok(res.operation)
    })
    .await
    .map_err(|error| format!("activation task failed: {error}"))?
}

#[tauri::command]
pub fn export_redacted_report(
    state: State<'_, AppState>,
    report_ref: String,
) -> Result<String, String> {
    state
        .upstream
        .export_redacted_report(&report_ref)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn cleanup_download_files(state: State<'_, AppState>) -> Result<CleanupSummary, String> {
    state.downloads.pause_all_and_wait();
    let mounted_jobs = state
        .install
        .mounted_job_ids()
        .map_err(|error| error.to_string())?;
    let protected_dirs: std::collections::HashSet<String> = state
        .downloads
        .list_jobs()
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|job| mounted_jobs.contains(&job.id))
        .map(|job| job.job_dir)
        .collect();

    let downloads_dir = &state.paths.downloads_dir;
    let registered: Vec<DownloadFile> = {
        let guard = state
            .db
            .lock()
            .map_err(|_| "database lock poisoned".to_owned())?;
        guard
            .downloads(downloads_dir)
            .map_err(|error| error.to_string())?
            .into_iter()
            .filter(|file| !protected_dirs.contains(file.components().0))
            .collect()
    };
    if registered.is_empty() {
        return Ok(CleanupSummary::default());
    }
    let summary =
        remove_owned_downloads(downloads_dir, &registered).map_err(|error| error.to_string())?;
    {
        let guard = state
            .db
            .lock()
            .map_err(|_| "database lock poisoned".to_owned())?;
        for file in &registered {
            guard
                .remove_download_file(downloads_dir, file)
                .map_err(|error| error.to_string())?;
        }
        guard.flush().map_err(|error| error.to_string())?;
    }
    state
        .downloads
        .mark_cleaned_except(downloads_dir, &mounted_jobs)
        .map_err(|error| error.to_string())?;
    Ok(summary)
}

#[tauri::command]
pub fn get_preferences(state: State<'_, AppState>) -> Result<UserPreferences, String> {
    let guard = state
        .db
        .lock()
        .map_err(|_| "database lock poisoned".to_owned())?;
    let theme = guard
        .get_setting("theme")
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| "dark".to_owned());
    let language = guard
        .get_setting("language")
        .map_err(|e| e.to_string())?
        .unwrap_or_else(|| "pt-PT".to_owned());
    let custom = guard
        .get_setting("downloads_override")
        .map_err(|e| e.to_string())?;
    Ok(UserPreferences {
        theme,
        language,
        downloads_dir: custom
            .clone()
            .unwrap_or_else(|| state.paths.downloads_dir.to_string_lossy().into_owned()),
        custom_downloads_override: custom.is_some() || state.paths.custom_downloads_override,
    })
}

#[tauri::command]
pub fn set_preferences(
    state: State<'_, AppState>,
    theme: String,
    language: String,
) -> Result<UserPreferences, String> {
    if !matches!(theme.as_str(), "light" | "dark" | "system") {
        return Err("tema inválido".to_owned());
    }
    if !matches!(language.as_str(), "pt-PT" | "en") {
        return Err("idioma inválido".to_owned());
    }
    {
        let guard = state
            .db
            .lock()
            .map_err(|_| "database lock poisoned".to_owned())?;
        guard
            .set_setting("theme", &theme)
            .map_err(|e| e.to_string())?;
        guard
            .set_setting("language", &language)
            .map_err(|e| e.to_string())?;
        guard.flush().map_err(|e| e.to_string())?;
    }
    get_preferences(state)
}

#[tauri::command]
pub async fn choose_downloads_folder(
    state: State<'_, AppState>,
) -> Result<Option<UserPreferences>, String> {
    state
        .mode
        .require_external_operation()
        .map_err(|e| e.to_string())?;
    let language = state
        .db
        .lock()
        .map_err(|_| "database lock poisoned".to_owned())?
        .get_setting("language")
        .map_err(|error| error.to_string())?;
    let dialog_title = crate::localization::messages_for(language.as_deref())
        .downloads_folder_title
        .clone();
    let picked = tauri::async_runtime::spawn_blocking(move || {
        rfd::FileDialog::new()
            .set_title(&dialog_title)
            .pick_folder()
    })
    .await
    .map_err(|e| e.to_string())?;

    let Some(folder) = picked else {
        return Ok(None);
    };
    crate::storage::DirectoryGuard::open(&folder, true).map_err(|e| e.to_string())?;
    let folder_str = folder.to_string_lossy().into_owned();
    {
        let guard = state
            .db
            .lock()
            .map_err(|_| "database lock poisoned".to_owned())?;
        guard
            .set_setting("downloads_override", &folder_str)
            .map_err(|e| e.to_string())?;
        guard.flush().map_err(|e| e.to_string())?;
    }
    get_preferences(state).map(Some)
}

#[tauri::command]
pub fn reset_downloads_folder(state: State<'_, AppState>) -> Result<UserPreferences, String> {
    {
        let guard = state
            .db
            .lock()
            .map_err(|_| "database lock poisoned".to_owned())?;
        guard
            .delete_setting("downloads_override")
            .map_err(|e| e.to_string())?;
        guard.flush().map_err(|e| e.to_string())?;
    }
    get_preferences(state)
}

const ALLOWED_EXTERNAL_URLS: &[&str] = &[
    "https://github.com/jauzin23",
    "https://massgrave.dev/office_c2r_links",
    "https://github.com/massgravel/Microsoft-Activation-Scripts",
    "https://github.com/gravesoft/CAS",
];

pub fn validate_external_url(raw: &str) -> Result<&'static str, String> {
    let trimmed = raw.trim();
    ALLOWED_EXTERNAL_URLS
        .iter()
        .copied()
        .find(|allowed| *allowed == trimmed)
        .ok_or_else(|| format!("URL externo não autorizado: {trimmed}"))
}

#[tauri::command]
pub fn open_external_url(state: State<'_, AppState>, url: String) -> Result<(), String> {
    state
        .mode
        .require_external_operation()
        .map_err(|error| error.to_string())?;
    let safe_url = validate_external_url(&url)?;
    shell_open_target(safe_url, "não foi possível abrir a ligação externa")
}

#[tauri::command]
pub fn open_windows_apps_settings(state: State<'_, AppState>) -> Result<(), String> {
    state
        .mode
        .require_external_operation()
        .map_err(|error| error.to_string())?;
    shell_open_target(
        "ms-settings:appsfeatures",
        "não foi possível abrir as Aplicações do Windows",
    )
}

#[cfg(windows)]
fn shell_open_target(target: &str, error_message: &str) -> Result<(), String> {
    use std::ptr::null;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let verb: Vec<u16> = "open\0".encode_utf16().collect();
    let target_wide: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            target_wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if (result as isize) <= 32 {
        return Err(error_message.to_owned());
    }
    Ok(())
}

#[cfg(not(windows))]
fn shell_open_target(_target: &str, error_message: &str) -> Result<(), String> {
    Err(error_message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{DiagnosticMethodEvidence, OperationKind};

    fn sample_operation(
        kind: OperationKind,
        process_outcome: ProcessOutcome,
        exit_code: Option<i32>,
        error: Option<&str>,
    ) -> Operation {
        Operation {
            id: "act-1".to_owned(),
            kind,
            job_id: None,
            edition_id: None,
            install_architecture: None,
            process_outcome,
            exit_code,
            installation_confirmed: false,
            awaiting_inventory: false,
            mount_image_path: None,
            mount_letter: None,
            error: error.map(str::to_owned),
            started_at: 1,
            completed_at: Some(2),
        }
    }

    fn sample_diag(windows_license: Observation, office_license: Observation) -> DiagnosticObservation {
        DiagnosticObservation {
            id: "diag-1".to_owned(),
            artifact_id: "mas-aio".to_owned(),
            commit: "abc".to_owned(),
            adapter_version: 1,
            process_outcome: ProcessOutcome::Exited,
            exit_code: Some(0),
            overall_license: Observation::Unknown,
            windows_license,
            office_license,
            method_evidence: DiagnosticMethodEvidence::default(),
            installations: Vec::new(),
            warnings: Vec::new(),
            observed_at: 2,
            report_ref: "rep".to_owned(),
            raw_excerpt: None,
        }
    }

    #[test]
    fn activation_succeeded_requires_clean_exit_and_confirmed_target_license() {
        let ok_office = ActivationRunResult {
            operation: sample_operation(OperationKind::OfficeOhook, ProcessOutcome::Exited, Some(0), None),
            diagnosis: Some(sample_diag(Observation::Absent, Observation::Confirmed)),
        };
        assert!(activation_succeeded(ActivationTarget::Office, &ok_office));
        assert!(!activation_succeeded(ActivationTarget::Windows, &ok_office));

        let ok_windows = ActivationRunResult {
            operation: sample_operation(OperationKind::WindowsHwid, ProcessOutcome::Exited, Some(0), None),
            diagnosis: Some(sample_diag(Observation::Confirmed, Observation::Absent)),
        };
        assert!(activation_succeeded(ActivationTarget::Windows, &ok_windows));

        let non_zero = ActivationRunResult {
            operation: sample_operation(OperationKind::WindowsHwid, ProcessOutcome::Exited, Some(1), None),
            diagnosis: Some(sample_diag(Observation::Confirmed, Observation::Absent)),
        };
        assert!(!activation_succeeded(ActivationTarget::Windows, &non_zero));

        let with_error = ActivationRunResult {
            operation: sample_operation(
                OperationKind::OfficeOhook,
                ProcessOutcome::Exited,
                Some(0),
                Some("stderr"),
            ),
            diagnosis: Some(sample_diag(Observation::Absent, Observation::Confirmed)),
        };
        assert!(!activation_succeeded(ActivationTarget::Office, &with_error));

        let cancelled = ActivationRunResult {
            operation: sample_operation(OperationKind::WindowsHwid, ProcessOutcome::Cancelled, None, None),
            diagnosis: None,
        };
        assert!(!activation_succeeded(ActivationTarget::Windows, &cancelled));
    }
}
