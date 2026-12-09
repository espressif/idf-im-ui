use std::path::PathBuf;

use crate::gui::{app_state::get_settings_non_blocking, ui::send_message};
use log::{error, warn};
use rust_i18n::t;
use serde_json::json;
use tauri::{AppHandle, Emitter};

/// Runs the system prerequisites check unless `skip_prerequisites_check` is set
/// (e.g. `eim gui --skip-prerequisites-check true`), in which case all
/// prerequisites are reported as satisfied — mirroring the CLI wizard.
pub fn check_prerequisites_respecting_skip(
    app_handle: &AppHandle,
) -> Result<idf_im_lib::system_dependencies::PrerequisitesCheckResult, String> {
    let skip = get_settings_non_blocking(app_handle)
        .ok()
        .and_then(|s| s.skip_prerequisites_check)
        .unwrap_or(false);
    if skip {
        log::info!("Skipping prerequisites check (skip_prerequisites_check is set)");
        return Ok(
            idf_im_lib::system_dependencies::PrerequisitesCheckResult::new(vec![], true, false),
        );
    }
    idf_im_lib::system_dependencies::check_prerequisites_with_result()
}

/// Gets the list of prerequisites for ESP-IDF
#[tauri::command]
pub fn get_prerequisites() -> Vec<&'static str> {
    idf_im_lib::system_dependencies::get_prerequisites()
        .into_iter()
        .chain(
            idf_im_lib::system_dependencies::get_general_prerequisites_based_on_package_manager(),
        )
        .collect()
}

/// Checks which prerequisites are missing
#[tauri::command]
pub fn check_prerequisites(app_handle: AppHandle) -> Vec<String> {
    match check_prerequisites_respecting_skip(&app_handle) {
        Ok(result) => {
            if result.shell_failed {
                let warning_msg =
                    t!("gui.system_dependencies.shell_verification_failed").to_string();
                send_message(&app_handle, warning_msg.clone(), "warning".to_string());
                warn!("{}", warning_msg);
                vec![]
            } else if result.missing.is_empty() {
                vec![]
            } else {
                result.missing.into_iter().map(|p| p.to_string()).collect()
            }
        }
        Err(err) => {
            let warning_msg = t!(
                "gui.system_dependencies.verification_error",
                error = err.to_string()
            )
            .to_string();
            send_message(&app_handle, warning_msg.clone(), "warning".to_string());
            warn!("{}", warning_msg);
            vec![]
        }
    }
}

#[tauri::command]
pub fn check_prerequisites_detailed(app_handle: AppHandle) -> serde_json::Value {
    match check_prerequisites_respecting_skip(&app_handle) {
        Ok(result) => {
            if result.shell_failed {
                // Shell execution failed - can't verify, user can skip
                let warning_msg =
                    t!("gui.system_dependencies.shell_verification_failed").to_string();
                send_message(&app_handle, warning_msg.clone(), "warning".to_string());
                warn!("{}", warning_msg);
                json!({
                    "all_ok": false,
                    "missing": [],
                    "can_verify": false,
                    "shell_failed": true
                })
            } else if result.missing.is_empty() {
                // All prerequisites satisfied
                json!({
                    "all_ok": true,
                    "missing": [],
                    "can_verify": true,
                    "shell_failed": false
                })
            } else {
                // Some prerequisites missing - normal flow
                json!({
                    "all_ok": false,
                    "missing": result.missing.into_iter().map(|p| p.to_string()).collect::<Vec<_>>(),
                    "can_verify": true,
                    "shell_failed": false
                })
            }
        }
        Err(err) => {
            // Error during checking (e.g., unsupported package manager) - can't verify, user can skip
            let error_msg = t!(
                "gui.system_dependencies.verification_error",
                error = err.to_string()
            )
            .to_string();
            send_message(&app_handle, error_msg.clone(), "warning".to_string());
            warn!("{}", error_msg);
            json!({
                "all_ok": false,
                "missing": [],
                "can_verify": false,
                "shell_failed": false
            })
        }
    }
}

/// Installs missing prerequisites (non-blocking - runs in tokio background task)
#[tauri::command]
pub fn install_prerequisites(app_handle: AppHandle) -> bool {
    let unsatisfied_prerequisites = match check_prerequisites_respecting_skip(&app_handle) {
        Ok(result) => {
            if result.shell_failed {
                let error_msg = t!("gui.system_dependencies.shell_verification_failed").to_string();
                send_message(&app_handle, error_msg.clone(), "error".to_string());
                error!("{}", error_msg);
                return false;
            }
            result.missing.into_iter().map(|p| p.to_string()).collect()
        }
        Err(err) => {
            let error_msg = t!(
                "gui.system_dependencies.verification_error",
                error = err.to_string()
            )
            .to_string();
            send_message(&app_handle, error_msg.clone(), "error".to_string());
            error!("{}", error_msg);
            return false;
        }
    };

    // Spawn tokio task to avoid blocking the UI
    let app_handle_clone = app_handle.clone();
    let settings = match get_settings_non_blocking(&app_handle) {
        Ok(settings) => settings,
        Err(err) => {
            let error_msg = t!(
                "gui.system_dependencies.error_getting_settings",
                error = err.to_string()
            )
            .to_string();
            send_message(&app_handle, error_msg.clone(), "error".to_string());
            error!("{}", error_msg);
            return false;
        }
    };
    let tool_install_directory = PathBuf::from(
        settings
            .tool_install_folder_name
            .clone()
            .expect("Tools install folder not defined"),
    );
    tokio::spawn(async move {
        match idf_im_lib::system_dependencies::install_prerequisites(
            unsatisfied_prerequisites,
            tool_install_directory,
        )
        .await
        {
            Ok(_) => {
                // Emit event to notify frontend that installation is complete
                let _ = app_handle_clone.emit(
                    "prerequisites-install-complete",
                    json!({
                        "success": true
                    }),
                );
            }
            Err(err) => {
                let error_msg = t!(
                    "gui.system_dependencies.error_installing_prerequisites",
                    error = err.to_string()
                )
                .to_string();
                send_message(&app_handle_clone, error_msg.clone(), "error".to_string());
                error!("{}", error_msg);
                // Emit failure event
                let _ = app_handle_clone.emit(
                    "prerequisites-install-complete",
                    json!({
                        "success": false,
                        "error": err.to_string()
                    }),
                );
            }
        }
    });

    // Return immediately - installation runs in background
    true
}

/// GUI presentation DTO serialized to the Vue frontend.
///
/// Not a duplicate of [`GenericCheckResult<T>`](idf_im_lib::utils::GenericCheckResult):
/// that struct carries the raw enum variant + raw command output and lives in the
/// i18n-free library, whereas this struct carries translated strings ready for display.
#[derive(serde::Serialize)]
pub struct CheckResultItem {
    pub display_name: String,
    pub passed: bool,
    pub hint: Option<String>,
}

/// Performs a sanity check and returns structured results for the GUI.
/// Raw command output is logged only; user sees display_name + hint per failure.
#[tauri::command]
pub fn python_sanity_check(app_handle: AppHandle, python: Option<&str>) -> Vec<CheckResultItem> {
    let results = idf_im_lib::python_utils::python_sanity_check(python, false);

    results
        .iter()
        .map(|r| {
            let display_name = t!(r.check.display_key()).to_string();
            let hint = t!(r.check.hint_key_for_os(std::env::consts::OS)).to_string();
            if !r.passed {
                warn!("[FAIL] {}: {}", display_name, r.message);
                send_message(
                    &app_handle,
                    format!("{} — {}", display_name, hint),
                    "warning".to_string(),
                );
            }
            CheckResultItem {
                display_name,
                passed: r.passed,
                hint: if r.passed { None } else { Some(hint) },
            }
        })
        .collect()
}

/// Resolves the tools directory and the Python package name to install.
fn python_install_params(app_handle: &AppHandle) -> Option<(PathBuf, String)> {
    let settings = match get_settings_non_blocking(app_handle) {
        Ok(settings) => settings,
        Err(err) => {
            let error_msg = t!(
                "gui.system_dependencies.error_getting_settings",
                error = err.to_string()
            )
            .to_string();
            send_message(app_handle, error_msg.clone(), "error".to_string());
            error!("{}", error_msg);
            return None;
        }
    };
    let tool_install_directory = PathBuf::from(
        settings
            .tool_install_folder_name
            .clone()
            .expect("Tools install folder not defined"),
    );
    let python_version = settings
        .python_version_override
        .clone()
        .unwrap_or_else(|| idf_im_lib::system_dependencies::PYTHON_NAME_TO_INSTALL.to_string());
    Some((tool_install_directory, python_version))
}

/// Installs Python and waits for the installation to finish, emitting
/// `python-install-complete` when done.
///
/// Returns the path of the installed interpreter (`<tools>/python/python.exe`)
/// on success. Callers that need to verify the new interpreter must use this
/// path explicitly: it is not on `PATH`, so a `PATH`-based lookup would not see
/// it (and could still select an older, unsuitable Python that is).
async fn run_python_install(
    app_handle: &AppHandle,
    tool_install_directory: PathBuf,
    python_version: String,
) -> Option<String> {
    match idf_im_lib::system_dependencies::install_prerequisites(
        vec![python_version],
        tool_install_directory.clone(),
    )
    .await
    {
        Ok(_) => {
            let _ = app_handle.emit(
                "python-install-complete",
                json!({
                    "success": true
                }),
            );
            Some(
                tool_install_directory
                    .join("python")
                    .join("python.exe")
                    .to_string_lossy()
                    .to_string(),
            )
        }
        Err(err) => {
            let error_msg = t!(
                "gui.system_dependencies.error_installing_python",
                error = err.to_string()
            )
            .to_string();
            send_message(app_handle, error_msg.clone(), "error".to_string());
            error!("{}", error_msg);
            let _ = app_handle.emit(
                "python-install-complete",
                json!({
                    "success": false,
                    "error": err.to_string()
                }),
            );
            None
        }
    }
}

/// Installs Python and waits until it is finished (Windows).
///
/// Returns the path of the installed interpreter, or `None` if the install
/// failed. Unlike [`python_install`], this does not return before the install
/// has completed.
pub async fn python_install_and_wait(app_handle: &AppHandle) -> Option<String> {
    let (tool_install_directory, python_version) = python_install_params(app_handle)?;
    run_python_install(app_handle, tool_install_directory, python_version).await
}

/// Installs Python (non-blocking - runs in tokio background task)
#[tauri::command]
pub fn python_install(app_handle: AppHandle) -> bool {
    let Some((tool_install_directory, python_version)) = python_install_params(&app_handle) else {
        return false;
    };

    tokio::spawn(async move {
        run_python_install(&app_handle, tool_install_directory, python_version).await;
    });

    // Return immediately - installation runs in background
    true
}
