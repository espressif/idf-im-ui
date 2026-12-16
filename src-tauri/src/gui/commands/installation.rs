use crate::gui::{
    app_state::{self, update_settings},
    commands::idf_tools::setup_tools,
    get_installed_versions,
    ui::{
        emit_installation_event, emit_log_message, InstallationProgress, InstallationStage,
        MessageLevel,
    },
    utils::{
        compare_versions, format_bytes, get_file_name, get_mirror_to_use,
        get_offline_archive_cache_dir, is_path_empty_or_nonexistent, is_stable_version,
        swap_windows_drive, MirrorType,
    },
};
use std::{
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
};
use tauri::{AppHandle, Emitter, Manager};
use tempfile::TempDir;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

// Used only by the `#[cfg(target_os = "windows")]` `start_installation` below, so
// these carry the same gate. Ungated they read as unused on macOS/Linux (and a
// macOS-only `cargo clippy --fix` will delete them again); the non-Windows
// `start_installation` must not need them.
#[cfg(target_os = "windows")]
use std::{
    io::{BufRead, BufReader},
    process::{Command, Stdio},
};

use crate::gui::telemetry_session;
use anyhow::Result;
use idf_im_lib::telemetry::{self, ErrorKind, FailureClass, FailureStage, InstallMode};
use idf_im_lib::{
    ensure_path,
    git_tools::ProgressMessage,
    idf_config::IDF_CONFIG_FILE_NAME,
    offline_installer::{
        copy_idf_from_offline_archive, install_prerequisites_offline, use_offline_archive,
    },
    utils::copy_dir_contents,
    version_manager::prepare_settings_for_fix_idf_installation,
};
use log::{debug, error, info, warn};

use crate::gui::{
    app_state::{get_locked_settings, get_settings_non_blocking, set_installation_status},
    ui::{send_message, ProgressBar},
};
use idf_im_lib::settings::Settings;
use idf_im_lib::system_dependencies;

use super::{
    prerequisites::{install_prerequisites, python_install_and_wait, python_sanity_check},
    settings,
};

/// Offline package as presented to the GUI (one build for the current platform).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OfflineArchive {
    pub version: String,
    pub platform: String,
    pub filename: String,
    pub size: u64,
    pub url: String,
}

const OFFLINE_MANIFEST_URL: &str = "https://dl.espressif.com/dl/eim/offline_archives.json";
const OFFLINE_ARCHIVE_BASE_URL: &str = "https://dl.espressif.com/dl/eim/";

#[derive(Debug, Clone, serde::Serialize)]
pub struct InstallationPlan {
    pub total_versions: usize,
    pub versions: Vec<String>,
    pub current_version_index: Option<usize>,
}

pub fn emit_installation_plan(app_handle: &AppHandle, plan: InstallationPlan) {
    let _ = app_handle.emit("installation-plan", plan);
}

/// Telemetry environment for the `eim install` child process on Windows.
///
/// The child is what runs the install, so it is the only process that knows
/// why one failed. Handing it this session makes it report as the same GUI
/// install the user started, instead of as an unrelated CLI install - which
/// is how the Windows wizard previously got counted twice.
///
/// When the session is `None` the user has opted out, and the child is told so
/// explicitly: it would otherwise default to tracking enabled, because the
/// opt-out lives in the GUI's store and not in the child's arguments.
#[cfg(target_os = "windows")]
fn telemetry_env_for_child(
    ctx: Option<&idf_im_lib::telemetry::InstallationContext>,
) -> Vec<(&'static str, String)> {
    match ctx {
        Some(ctx) => vec![
            ("EIM_TELEMETRY_SESSION", ctx.session_id.clone()),
            ("EIM_TELEMETRY_INTERFACE", "gui".to_string()),
            (
                "EIM_TELEMETRY_MODE",
                match ctx.mode {
                    InstallMode::Simple => "simple",
                    InstallMode::Offline => "offline",
                    InstallMode::Fix => "fix",
                    _ => "wizard",
                }
                .to_string(),
            ),
        ],
        None => vec![("EIM_DO_NOT_TRACK", "true".to_string())],
    }
}

// Checks if an installation is currently in progress
#[tauri::command]
pub fn is_installing(app_handle: AppHandle) -> bool {
    app_state::is_installation_in_progress(&app_handle)
}

/// Spawns a progress monitor thread for installation
pub fn spawn_progress_monitor(
    app_handle: AppHandle,
    version: String,
    rx: mpsc::Receiver<ProgressMessage>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let progress = ProgressBar::new(
            app_handle.clone(),
            &format!(
                "{} {}",
                rust_i18n::t!("gui.installation.progress.installing_idf"),
                version
            ),
        );

        while let Ok(message) = rx.recv() {
            match message {
                ProgressMessage::Finish => {
                    progress.update(100, None);
                }
                ProgressMessage::Update(value) => {
                    progress.update(
                        value,
                        Some(&format!(
                            "{} {}...",
                            rust_i18n::t!("gui.installation.progress.downloading_idf"),
                            version
                        )),
                    );
                }
                ProgressMessage::SubmoduleUpdate((name, value)) => {
                    progress.update(
                        value,
                        Some(&format!(
                            "{} {}... {}%",
                            rust_i18n::t!("gui.installation.progress.submodules"),
                            name,
                            value
                        )),
                    );
                }
                ProgressMessage::SubmoduleFinish(_name) => {
                    progress.update(100, None);
                }
            }
        }
    })
}

/// Downloads the ESP-IDF for a specific version without the detailed progress reporting
/// sadly the new gix library used in idf_im_lib for git operations does not provide progress
/// updates when used in an async context like Tauri GUI app.
async fn download_idf(
    app_handle: &AppHandle,
    settings: &Settings,
    version: &str,
    idf_path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let (tx, _rx) = mpsc::channel();
    idf_im_lib::ensure_path(idf_path.to_str().unwrap())?;

    emit_installation_event(
        app_handle,
        InstallationProgress {
            stage: InstallationStage::Download,
            percentage: 0,
            message: rust_i18n::t!("gui.installation.download_starting", version = version)
                .to_string(),
            detail: Some(rust_i18n::t!("gui.installation.download_preparing").to_string()),
            version: Some(version.to_string()),
        },
    );

    let is_simple_installation = app_state::is_simple_installation(app_handle);
    let mirror_to_use = get_mirror_to_use(
        app_handle,
        MirrorType::IDF,
        settings,
        is_simple_installation,
    )
    .await;

    emit_log_message(
        app_handle,
        MessageLevel::Info,
        rust_i18n::t!(
            "gui.installation.cloning_from_mirror",
            version = version,
            mirror = mirror_to_use.as_str()
        )
        .to_string(),
    );

    // Clone values needed for the blocking task
    let idf_path_str = idf_path.to_str().unwrap().to_string();
    let repo_stub = settings.repo_stub.clone();
    let version_owned = version.to_string();
    let recurse_submodules = settings.recurse_submodules.unwrap_or_default();

    let result = match std::thread::spawn(move || {
        idf_im_lib::git_tools::get_esp_idf(
            &idf_path_str,
            repo_stub.as_deref(),
            &version_owned,
            Some(&mirror_to_use),
            recurse_submodules,
            tx,
        )
    })
    .join()
    {
        Ok(res) => res,
        Err(e) => Err(
            rust_i18n::t!("gui.installation.thread_panic", error = format!("{:?}", e)).to_string(),
        ),
    };

    match result {
        Ok(_) => {
            emit_installation_event(
                app_handle,
                InstallationProgress {
                    stage: InstallationStage::Extract,
                    percentage: 70,
                    message: rust_i18n::t!("gui.installation.ready_for_tools", version = version)
                        .to_string(),
                    detail: Some(
                        rust_i18n::t!(
                            "gui.installation.location",
                            path = idf_path.display().to_string()
                        )
                        .to_string(),
                    ),
                    version: Some(version.to_string()),
                },
            );

            emit_log_message(
                app_handle,
                MessageLevel::Success,
                rust_i18n::t!(
                    "gui.installation.downloaded_successfully",
                    version = version,
                    path = idf_path.display().to_string()
                )
                .to_string(),
            );
            Ok(())
        }
        Err(e) => {
            // Cloning ESP-IDF: almost always the network or the mirror, but a
            // full disk surfaces here too.
            let kind = match ErrorKind::from_message(&e) {
                k @ (ErrorKind::DiskSpace | ErrorKind::Permission) => k,
                _ => ErrorKind::Network,
            };
            emit_installation_event(
                app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.installation.download_failed", version = version)
                        .to_string(),
                    detail: Some(e.to_string()),
                    version: Some(version.to_string()),
                },
            );
            telemetry::note_failure_kind(kind, Some(FailureStage::Download), e.clone());
            Err(e.into())
        }
    }
}

/// Installs a single ESP-IDF version
pub async fn install_single_version(
    app_handle: AppHandle,
    settings: &Settings,
    version: String,
) -> Result<(), Box<dyn std::error::Error>> {
    idf_im_lib::telemetry::clear_pending_failure();
    info!("Installing IDF version: {}", version);

    let paths = settings.get_version_paths(&version).map_err(|err| {
        error!("Failed to get version paths: {}", err);
        err.to_string()
    })?;

    if paths.using_existing_idf {
        info!("Using existing IDF directory: {}", paths.idf_path.display());
        send_message(
            &app_handle,
            rust_i18n::t!(
                "gui.installation.using_existing",
                path = paths.idf_path.display().to_string()
            )
            .to_string(),
            "info".to_string(),
        );

        debug!("Using IDF version: {}", paths.actual_version);
    } else {
        download_idf(&app_handle, settings, &version, &paths.idf_path).await?;
    }

    let (export_paths, export_vars) = setup_tools(
        &app_handle,
        settings,
        &paths.idf_path,
        &paths.actual_version,
        None,
    )
    .await?;

    let skip_component_installation = settings.skip_components_download == Some(true);

    idf_im_lib::single_version_post_install(
        paths.activation_script_path.to_string_lossy().as_ref(),
        paths.idf_path.to_string_lossy().as_ref(),
        &paths.actual_version,
        paths.tool_install_directory.to_string_lossy().as_ref(),
        export_paths,
        paths.python_venv_path.to_str(),
        Some(export_vars), // env_vars
        paths.python_path.to_string_lossy().as_ref(),
        false, // create_cmd_bat
        skip_component_installation,
        true, // is_gui
    );

    Ok(())
}

/// Windows installs run in a child `eim install` process, which reports its
/// own classified outcome under the session this command hands it. So the
/// session is created here but handed over, not finished here: see
/// `telemetry_env_for_child`.
#[cfg(target_os = "windows")]
#[tauri::command]
pub async fn start_installation(app_handle: AppHandle) -> Result<(), String> {
    telemetry_session::reclaim_leaked_session(&app_handle);
    let ctx = telemetry_session::begin(&app_handle, InstallMode::Wizard);

    let result = run_installation(app_handle.clone(), ctx.as_ref()).await;

    match &result {
        // The subprocess started and carries this session id, so it reports
        // the outcome. Returning Ok here only means it launched.
        Ok(_) => telemetry_session::hand_off_to_subprocess(&app_handle),
        // We failed before the child could run, so nothing else will report.
        Err(_) => telemetry_session::finish(&app_handle, ctx, &result),
    }
    result
}

#[cfg(target_os = "windows")]
async fn run_installation(
    app_handle: AppHandle,
    telemetry_ctx: Option<&idf_im_lib::telemetry::InstallationContext>,
) -> Result<(), String> {
    let app_state = app_handle.state::<crate::gui::app_state::AppState>();

    // Set installation flag
    if let Err(e) = set_installation_status(&app_handle, true) {
        return Err(e);
    }

    // Get the settings and save to a temporary config file
    let settings = get_locked_settings(&app_handle)?;
    let temp_dir = std::env::temp_dir();
    let config_path = temp_dir.join(format!("eim_config_{}.toml", std::process::id()));

    // Make sure settings has proper values
    let mut settings_clone = settings.clone();
    settings_clone.config_file_save_path = Some(config_path.clone());
    settings_clone.non_interactive = Some(true);
    settings_clone.install_all_prerequisites = Some(true);

    // Validate installation path
    if !is_path_empty_or_nonexistent(
        settings_clone.path.clone().unwrap().to_str().unwrap(),
        &settings_clone.clone().idf_versions.unwrap(),
    ) {
        log::error!(
            "Installation path not available: {:?}",
            settings_clone.path.clone().unwrap()
        );

        // The chosen directory already holds an installation: a user choice,
        // not an installer defect.
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.installation.path_not_available").to_string(),
                detail: Some(
                    rust_i18n::t!(
                        "gui.installation.path_detail",
                        path = format!("{:?}", settings_clone.path.clone().unwrap())
                    )
                    .to_string(),
                ),
                version: None,
            },
        );
        telemetry::note_failure(
            ErrorKind::Configuration,
            FailureClass::User,
            Some(FailureStage::Checking),
            "installation path is not empty",
            Vec::new(),
        );

        return Err(rust_i18n::t!("gui.installation.path_not_available").to_string());
    }

    // Save settings to temp file
    if let Err(e) = settings_clone.save() {
        log::error!("Failed to save temporary config: {}", e);

        let (kind, class) = telemetry::classify_fs_failure_message(&e.to_string());
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.installation.config_save_failed").to_string(),
                detail: Some(e.to_string()),
                version: None,
            },
        );
        telemetry::note_failure(
            kind,
            class,
            Some(FailureStage::Configure),
            e.to_string(),
            Vec::new(),
        );

        return Err(rust_i18n::t!("gui.installation.config_save_failed").to_string());
    }

    log::info!("Saved temporary config to {}", config_path.display());

    // Get current executable path
    let current_exe = std::env::current_exe()
        .map_err(|e| format!("Failed to get current executable path: {}", e))?;

    // Emit initial progress
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Checking,
            percentage: 0,
            message: rust_i18n::t!("gui.installation.starting_process").to_string(),
            detail: Some(rust_i18n::t!("gui.installation.launching_subprocess").to_string()),
            version: None,
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Info,
        rust_i18n::t!("gui.installation.starting_separate_process").to_string(),
    );

    // Start the process with piped stdout and stderr
    #[cfg(target_os = "windows")]
    let mut child = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x08000000;
        Command::new(current_exe)
            .arg("install")
            .arg("-n")
            .arg("true") // Non-interactive mode
            .arg("-a")
            .arg("true") // Install prerequisites
            .arg("-c")
            .arg(config_path.clone()) // Path to config file
            .envs(telemetry_env_for_child(telemetry_ctx))
            .stdout(Stdio::piped()) // Capture stdout
            .stderr(Stdio::piped()) // Capture stderr
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| {
                // The child never ran, so only the parent can report this.
                let (kind, class) = telemetry::classify_fs_failure(&e);
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.installation.installer_process_failed")
                            .to_string(),
                        detail: Some(e.to_string()),
                        version: None,
                    },
                );
                telemetry::note_failure(
                    kind,
                    class,
                    Some(FailureStage::Checking),
                    format!("failed to spawn installer subprocess: {}", e),
                    Vec::new(),
                );
                format!("Failed to start installer: {}", e)
            })?
    };

    #[cfg(not(target_os = "windows"))]
    let mut child = Command::new(current_exe)
        .arg("install")
        .arg("-n")
        .arg("true") // Non-interactive mode
        .arg("-a")
        .arg("true") // Install prerequisites
        .arg("-c")
        .arg(config_path.clone()) // Path to config file
        .stdout(Stdio::piped()) // Capture stdout
        .stderr(Stdio::piped()) // Capture stderr
        .spawn()
        .map_err(|e| {
            // The child never ran, so only the parent can report this.
            let (kind, class) = telemetry::classify_fs_failure(&e);
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.installation.installer_process_failed").to_string(),
                    detail: Some(e.to_string()),
                    version: None,
                },
            );
            telemetry::note_failure(
                kind,
                class,
                Some(FailureStage::Checking),
                format!("failed to spawn installer subprocess: {}", e),
                Vec::new(),
            );
            format!("Failed to start installer: {}", e)
        })?;

    // Set up monitor thread to read output and send to frontend
    let monitor_handle = app_handle.clone();
    let cfg_path = config_path.clone();
    let versions = settings_clone.idf_versions.clone().unwrap_or_default();

    emit_installation_plan(
        &app_handle,
        InstallationPlan {
            total_versions: versions.len(),
            versions: versions.clone(),
            current_version_index: None,
        },
    );

    std::thread::spawn(move || {
        let pid = child.id();

        // Progress tracking state
        let mut current_stage = InstallationStage::Checking;
        let mut current_percentage = 5u32;
        let mut current_version: Option<String> = None;
        let mut installation_started = false;
        let mut tools_phase = false;
        let mut completed_tools = 0u32;
        let mut total_tools = 0u32;

        // Get stdout and stderr
        let mut child = child; // Take ownership of child to wait on it
        let stdout = child.stdout.take().expect("Failed to capture stdout");
        let stderr = child.stderr.take().expect("Failed to capture stderr");

        // Helper function to parse and emit progress based on log content
        let version_clone = versions.clone();
        let parse_and_emit_progress = move |handle: &AppHandle,
                                            line: &str,
                                            stage: &mut InstallationStage,
                                            percentage: &mut u32,
                                            current_ver: &mut Option<String>,
                                            tools_started: &mut bool,
                                            completed: &mut u32,
                                            total: &mut u32| {
            // Extract version information
            if line.contains("Selected idf version:") {
                if let Some(start) = line.find('[') {
                    if let Some(end) = line.find(']') {
                        let version_str = &line[start + 1..end];
                        let version = version_str.replace("\"", "").trim().to_string();
                        *current_ver = Some(version.clone());

                        if let Some(version_index) =
                            version_clone.iter().position(|v| v == &version)
                        {
                            emit_installation_plan(
                                &handle,
                                InstallationPlan {
                                    total_versions: version_clone.len(),
                                    versions: version_clone.clone(),
                                    current_version_index: Some(version_index),
                                },
                            );
                        }

                        emit_installation_event(
                            handle,
                            InstallationProgress {
                                stage: InstallationStage::Download,
                                percentage: 10,
                                message: rust_i18n::t!(
                                    "gui.installation.starting_version",
                                    version = version.clone()
                                )
                                .to_string(),
                                detail: Some(
                                    rust_i18n::t!("gui.installation.preparing_download")
                                        .to_string(),
                                ),
                                version: Some(version),
                            },
                        );

                        *stage = InstallationStage::Download;
                        *percentage = 10;
                        return;
                    }
                }
            }

            // Track major phases and estimate progress
            if line.contains("Checking for prerequisites") {
                emit_installation_event(
                    handle,
                    InstallationProgress {
                        stage: InstallationStage::Prerequisites,
                        percentage: 8,
                        message: rust_i18n::t!("gui.installation.checking_prerequisites")
                            .to_string(),
                        detail: Some(
                            rust_i18n::t!("gui.installation.verifying_requirements").to_string(),
                        ),
                        version: current_ver.clone(),
                    },
                );
                *stage = InstallationStage::Prerequisites;
                *percentage = 8;
            } else if line.contains("Python sanity check") {
                emit_installation_event(
                    handle,
                    InstallationProgress {
                        stage: InstallationStage::Prerequisites,
                        percentage: 12,
                        message: rust_i18n::t!("gui.installation.verifying_python").to_string(),
                        detail: Some(rust_i18n::t!("gui.installation.checking_python").to_string()),
                        version: current_ver.clone(),
                    },
                );
                *percentage = 12;
            } else if line.contains("Cloning ESP-IDF") || line.contains("git clone") {
                emit_installation_event(
                    handle,
                    InstallationProgress {
                        stage: InstallationStage::Download,
                        percentage: 15,
                        message: rust_i18n::t!("gui.installation.downloading_repository")
                            .to_string(),
                        detail: Some(rust_i18n::t!("gui.installation.cloning_main").to_string()),
                        version: current_ver.clone(),
                    },
                );
                *stage = InstallationStage::Download;
                *percentage = 15;
            } else if line.contains("Updating submodule") || line.contains("submodule update") {
                // Submodules phase - this is the long part (15-65%)
                let submodule_progress = std::cmp::min(65, *percentage + 2);
                emit_installation_event(
                    handle,
                    InstallationProgress {
                        stage: InstallationStage::Download,
                        percentage: submodule_progress,
                        message: rust_i18n::t!("gui.installation.downloading_submodules")
                            .to_string(),
                        detail: Some(
                            rust_i18n::t!("gui.installation.processing_submodules").to_string(),
                        ),
                        version: current_ver.clone(),
                    },
                );
                *percentage = submodule_progress;
            } else if line.contains("Downloading tools:") {
                // Extract tools list if possible
                if let Some(start) = line.find('[') {
                    if let Some(end) = line.find(']') {
                        let tools_str = &line[start + 1..end];
                        let tools: Vec<&str> = tools_str.split(',').collect();
                        *total = tools.len() as u32;

                        emit_installation_event(
                            handle,
                            InstallationProgress {
                                stage: InstallationStage::Tools,
                                percentage: 65,
                                message: rust_i18n::t!(
                                    "gui.installation.installing_tools",
                                    count = *total
                                )
                                .to_string(),
                                detail: Some(
                                    rust_i18n::t!("gui.installation.preparing_tools").to_string(),
                                ),
                                version: current_ver.clone(),
                            },
                        );

                        *stage = InstallationStage::Tools;
                        *percentage = 65;
                        *tools_started = true;
                    }
                }
            } else if line.contains("Downloading tool:") && *tools_started {
                if let Some(tool_start) = line.find("tool:") {
                    let tool_name = line[tool_start + 5..].trim();
                    let tool_progress = 65 + (*completed * 20 / (*total).max(1));

                    emit_installation_event(
                        handle,
                        InstallationProgress {
                            stage: InstallationStage::Tools,
                            percentage: tool_progress,
                            message: rust_i18n::t!(
                                "gui.installation.downloading_tool",
                                name = tool_name
                            )
                            .to_string(),
                            detail: Some(
                                rust_i18n::t!(
                                    "gui.installation.tool_number",
                                    number = *completed + 1
                                )
                                .to_string(),
                            ),
                            version: current_ver.clone(),
                        },
                    );
                    *percentage = tool_progress;
                }
            } else if line.contains("extracted tool:") || line.contains("Decompression completed") {
                *completed += 1;
                let tool_progress = 65 + (*completed * 20 / (*total).max(1));

                emit_installation_event(
                    handle,
                    InstallationProgress {
                        stage: InstallationStage::Tools,
                        percentage: tool_progress.min(85),
                        message: rust_i18n::t!(
                            "gui.installation.installed_tool",
                            number = *completed
                        )
                        .to_string(),
                        detail: Some(rust_i18n::t!("gui.installation.tool_completed").to_string()),
                        version: current_ver.clone(),
                    },
                );
                *percentage = tool_progress.min(85);
            } else if line.contains("Python environment") || line.contains("Installing python") {
                emit_installation_event(
                    handle,
                    InstallationProgress {
                        stage: InstallationStage::Python,
                        percentage: 90,
                        message: rust_i18n::t!("gui.installation.python_environment").to_string(),
                        detail: Some(
                            rust_i18n::t!("gui.installation.configuring_python").to_string(),
                        ),
                        version: current_ver.clone(),
                    },
                );
                *stage = InstallationStage::Python;
                *percentage = 90;
            } else if line.contains("Successfully installed IDF")
                || line.contains("Installation complete")
            {
                emit_installation_event(
                    handle,
                    InstallationProgress {
                        stage: InstallationStage::Complete,
                        percentage: 100,
                        message: rust_i18n::t!("gui.installation.completed_successfully")
                            .to_string(),
                        detail: Some(rust_i18n::t!("gui.installation.finished").to_string()),
                        version: current_ver.clone(),
                    },
                );
                *stage = InstallationStage::Complete;
                *percentage = 100;
            }
        };

        // Monitor stdout in a separate thread
        let stdout_monitor = {
            let handle = monitor_handle.clone();
            let mut stage = current_stage.clone();
            let mut percentage = current_percentage;
            let mut current_ver = current_version.clone();
            let mut tools_started = tools_phase;
            let mut completed = completed_tools;
            let mut total = total_tools;

            std::thread::spawn(move || {
                let stdout_reader = BufReader::new(stdout);
                for line in stdout_reader.lines() {
                    if let Ok(line) = line {
                        // Parse progress and emit structured events
                        parse_and_emit_progress(
                            &handle,
                            &line,
                            &mut stage,
                            &mut percentage,
                            &mut current_ver,
                            &mut tools_started,
                            &mut completed,
                            &mut total,
                        );

                        // Skip debug/trace messages from logs
                        if line.contains("DEBUG") || line.contains("TRACE") {
                            continue;
                        }

                        // Clean up log message and emit
                        let clean_message = if let Some(pos) = line.find(" - ") {
                            let parts: Vec<&str> = line.splitn(2, " - ").collect();
                            if parts.len() > 1 {
                                parts[1].to_string()
                            } else {
                                line.clone()
                            }
                        } else {
                            line.clone()
                        };

                        emit_log_message(&handle, MessageLevel::Info, clean_message);
                        log::info!("Install process stdout: {}", line);
                    }
                }
            })
        };

        // Monitor stderr in a separate thread
        let stderr_monitor = {
            let handle = monitor_handle.clone();
            std::thread::spawn(move || {
                let stderr_reader = BufReader::new(stderr);
                for line in stderr_reader.lines() {
                    if let Ok(line) = line {
                        emit_log_message(&handle, MessageLevel::Error, line.clone());
                        log::error!("Install process stderr: {}", line);
                    }
                }
            })
        };

        // Wait for the child process to complete
        let status = match child.wait() {
            Ok(status) => {
                log::info!("Install process completed with status: {:?}", status);
                status
            }
            Err(e) => {
                log::error!("Failed to wait for install process: {}", e);

                // We lost track of our own child process, so no outcome can be
                // attributed to the install itself.
                emit_installation_event(
                    &monitor_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.installation.process_failed").to_string(),
                        detail: Some(e.to_string()),
                        version: current_version.clone(),
                    },
                );
                telemetry::note_failure(
                    ErrorKind::Unknown,
                    FailureClass::Unknown,
                    Some(FailureStage::Checking),
                    format!("failed to wait for installer subprocess: {}", e),
                    Vec::new(),
                );

                std::thread::sleep(std::time::Duration::from_secs(2));
                return;
            }
        };

        // Wait for stdout/stderr monitors to finish
        let _ = stdout_monitor.join();
        let _ = stderr_monitor.join();

        // Clean up installation status
        if let Err(e) = set_installation_status(&monitor_handle, false) {
            log::error!("Failed to update installation status: {}", e);
        }

        // Emit final completion or error event
        let success = status.success();
        log::info!("Installation completed with success={}", success);

        if success {
            emit_installation_event(
                &monitor_handle,
                InstallationProgress {
                    stage: InstallationStage::Complete,
                    percentage: 100,
                    message: rust_i18n::t!("gui.installation.all_completed").to_string(),
                    detail: Some(
                        rust_i18n::t!(
                            "gui.installation.all_versions",
                            versions = versions.join(", ")
                        )
                        .to_string(),
                    ),
                    version: None,
                },
            );

            emit_log_message(
                &monitor_handle,
                MessageLevel::Success,
                rust_i18n::t!("gui.installation.success_message").to_string(),
            );
        } else {
            let error_msg = rust_i18n::t!(
                "gui.installation.failed_exit_code",
                code = status.code().unwrap_or(-1)
            )
            .to_string();

            // UI event only, deliberately not `emit_install_error`: the child
            // ran and already reported its own classified outcome under this
            // session (see `telemetry_env_for_child`). All the parent knows is
            // an exit code, so noting a failure here would overwrite the real
            // cause with `unknown`.
            emit_installation_event(
                &monitor_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.installation.process_failed_detail").to_string(),
                    detail: Some(error_msg.clone()),
                    version: current_version,
                },
            );

            emit_log_message(&monitor_handle, MessageLevel::Error, error_msg);
        }

        // Clean up temporary config file
        let _ = std::fs::remove_file(&cfg_path);

        log::info!("Installation monitor thread completed");
    });

    Ok(())
}

#[cfg(not(target_os = "windows"))]
#[tauri::command]
pub async fn start_installation(app_handle: AppHandle) -> Result<(), String> {
    telemetry_session::reclaim_leaked_session(&app_handle);
    let ctx = telemetry_session::begin(&app_handle, InstallMode::Wizard);
    let result = run_installation(app_handle.clone()).await;
    telemetry_session::finish(&app_handle, ctx, &result);
    result
}

/// The wizard install itself.
///
/// Separate from the command so simple setup can run the same body without
/// reclaiming the session it already opened.
#[cfg(not(target_os = "windows"))]
async fn run_installation(app_handle: AppHandle) -> Result<(), String> {
    info!("Starting installation");
    let _app_state = app_handle.state::<crate::gui::app_state::AppState>();
    // Set installation flag
    set_installation_status(&app_handle, true)?;

    let mut settings = get_locked_settings(&app_handle)?;

    // Check if versions are selected
    let versions: Vec<String> = match &settings.idf_versions {
        Some(versions) if !versions.is_empty() => versions.clone(),
        _ => {
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.installation.no_versions_selected").to_string(),
                    detail: Some(rust_i18n::t!("gui.installation.select_version").to_string()),
                    version: None,
                },
            );
            telemetry::note_failure(
                ErrorKind::Configuration,
                FailureClass::User,
                Some(FailureStage::Checking),
                "no IDF version selected",
                Vec::new(),
            );

            emit_log_message(
                &app_handle,
                MessageLevel::Warning,
                rust_i18n::t!("gui.installation.no_versions_warning").to_string(),
            );

            set_installation_status(&app_handle, false)?;
            return Err(rust_i18n::t!("gui.installation.no_versions_warning").to_string());
        }
    };

    emit_installation_plan(
        &app_handle,
        InstallationPlan {
            total_versions: versions.len(),
            versions: versions.clone(),
            current_version_index: None,
        },
    );

    let total_versions = versions.len();
    let plural = if total_versions == 1 { "" } else { "s" };
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Checking,
            percentage: 0,
            message: rust_i18n::t!(
                "gui.installation.starting_batch",
                count = total_versions,
                plural = plural
            )
            .to_string(),
            detail: Some(
                rust_i18n::t!(
                    "gui.installation.versions_list",
                    versions = versions.join(", ")
                )
                .to_string(),
            ),
            version: None,
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Info,
        rust_i18n::t!(
            "gui.installation.batch_log",
            count = total_versions,
            versions = versions.join(", ")
        )
        .to_string(),
    );

    // Create pending entries in eim_idf.json before installation starts
    if let Err(e) = settings.create_pending_esp_ide_json() {
        warn!("Failed to create pending installation entries: {}", e);
    }

    // Install each version with progress tracking
    for (index, version) in versions.iter().enumerate() {
        idf_im_lib::telemetry::clear_pending_failure();
        emit_installation_plan(
            &app_handle,
            InstallationPlan {
                total_versions: versions.len(),
                versions: versions.clone(),
                current_version_index: Some(index),
            },
        );

        let version_start_percentage = (index * 90) / total_versions; // Each version gets equal share of 0-90%
        let version_end_percentage = ((index + 1) * 90) / total_versions;

        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Download,
                percentage: version_start_percentage as u32,
                message: rust_i18n::t!("gui.installation.starting_version", version = version)
                    .to_string(),
                detail: Some(
                    rust_i18n::t!(
                        "gui.installation.version_detail",
                        current = index + 1,
                        total = total_versions,
                        version = version
                    )
                    .to_string(),
                ),
                version: Some(version.clone()),
            },
        );

        emit_log_message(
            &app_handle,
            MessageLevel::Info,
            rust_i18n::t!(
                "gui.installation.starting_version_log",
                version = version,
                current = index + 1,
                total = total_versions
            )
            .to_string(),
        );

        // Install single version
        match install_single_version(app_handle.clone(), &settings, version.clone()).await {
            Ok(_) => {
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: if index < versions.len() - 1 {
                            InstallationStage::Configure
                        } else {
                            InstallationStage::Complete
                        },
                        percentage: version_end_percentage as u32,
                        message: rust_i18n::t!(
                            "gui.installation.version_success",
                            version = version
                        )
                        .to_string(),
                        detail: Some(
                            rust_i18n::t!(
                                "gui.installation.completed_versions",
                                current = index + 1,
                                total = total_versions
                            )
                            .to_string(),
                        ),
                        version: Some(version.clone()),
                    },
                );

                emit_log_message(
                    &app_handle,
                    MessageLevel::Success,
                    rust_i18n::t!(
                        "gui.installation.version_success_log",
                        version = version,
                        current = index + 1,
                        total = total_versions
                    )
                    .to_string(),
                );
            }
            Err(e) => {
                error!("Failed to install version {}: {}", version, e);

                // Mark the pending entry as Failed
                if let Some(ids) = &settings.pending_installation_ids {
                    let config_path = settings
                        .esp_idf_json_path
                        .as_ref()
                        .map(|p| {
                            std::path::PathBuf::from(p)
                                .join(idf_im_lib::idf_config::IDF_CONFIG_FILE_NAME)
                        })
                        .unwrap_or_else(idf_im_lib::version_manager::get_default_config_path);
                    if let Some(id) = ids.get(version.as_str()) {
                        let _ = idf_im_lib::idf_config::IdfConfig::update_status_in_file(
                            &config_path,
                            id,
                            idf_im_lib::idf_config::InstallationStatus::Failed,
                        );
                    }
                }

                // `download_idf` / `setup_tools` already classified whatever
                // went wrong; this handler only knows which version failed.
                let kind = ErrorKind::from_message(&e.to_string());
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!(
                            "gui.installation.version_failed",
                            version = version
                        )
                        .to_string(),
                        detail: Some(e.to_string()),
                        version: Some(version.clone()),
                    },
                );
                telemetry::note_failure_if_absent(
                    kind,
                    kind.default_class(),
                    Some(FailureStage::Tools),
                    e.to_string(),
                );

                emit_log_message(
                    &app_handle,
                    MessageLevel::Error,
                    rust_i18n::t!(
                        "gui.installation.version_failed_log",
                        version = version,
                        error = e.to_string()
                    )
                    .to_string(),
                );

                set_installation_status(&app_handle, false)?;
                return Err(rust_i18n::t!(
                    "gui.installation.failed_for_version",
                    version = version,
                    error = e.to_string()
                )
                .to_string());
            }
        }
    }

    // Configuration phase - saving IDE JSON (90-95%)
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Configure,
            percentage: 90,
            message: rust_i18n::t!("gui.installation.configuring_environment").to_string(),
            detail: Some(rust_i18n::t!("gui.installation.saving_config").to_string()),
            version: None,
        },
    );

    // Save IDE JSON configuration
    let ide_json_path = settings.esp_idf_json_path.clone().unwrap_or_default();
    let _ = ensure_path(&ide_json_path);

    match settings.save_esp_ide_json() {
        Ok(_) => {
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Configure,
                    percentage: 93,
                    message: rust_i18n::t!("gui.installation.config_saved").to_string(),
                    detail: Some(
                        rust_i18n::t!(
                            "gui.installation.config_saved_to",
                            path = ide_json_path.clone()
                        )
                        .to_string(),
                    ),
                    version: None,
                },
            );

            emit_log_message(
                &app_handle,
                MessageLevel::Success,
                rust_i18n::t!("gui.installation.ide_json_saved", path = ide_json_path).to_string(),
            );
        }
        Err(e) => {
            // Don't fail the entire installation for IDE config save failure
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Configure,
                    percentage: 93,
                    message: rust_i18n::t!("gui.installation.config_save_warning").to_string(),
                    detail: Some(e.to_string()),
                    version: None,
                },
            );

            emit_log_message(
                &app_handle,
                MessageLevel::Warning,
                rust_i18n::t!("gui.installation.ide_json_failed", error = e.to_string())
                    .to_string(),
            );
        }
    }

    // Final completion (95-100%)
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Configure,
            percentage: 97,
            message: rust_i18n::t!("gui.installation.finalizing").to_string(),
            detail: Some(rust_i18n::t!("gui.installation.completing_setup").to_string()),
            version: None,
        },
    );

    // Small delay to show finalization
    tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;

    // Complete!
    let plural = if total_versions == 1 { "" } else { "s" };
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Complete,
            percentage: 100,
            message: rust_i18n::t!(
                "gui.installation.all_versions_success",
                count = total_versions,
                plural = plural
            )
            .to_string(),
            detail: Some(
                rust_i18n::t!(
                    "gui.installation.completed_list",
                    versions = versions.join(", ")
                )
                .to_string(),
            ),
            version: None,
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Success,
        rust_i18n::t!("gui.installation.batch_completed", count = total_versions).to_string(),
    );

    // Clear installation flag
    set_installation_status(&app_handle, false)?;

    Ok(())
}

/// Starts a simple setup process that automates the installation
#[tauri::command]
pub async fn start_simple_setup(app_handle: tauri::AppHandle) -> Result<(), String> {
    telemetry_session::reclaim_leaked_session(&app_handle);
    let ctx = telemetry_session::begin(&app_handle, InstallMode::Simple);
    let result = run_simple_setup(app_handle.clone()).await;
    telemetry_session::finish(&app_handle, ctx, &result);
    result
}

async fn run_simple_setup(app_handle: tauri::AppHandle) -> Result<(), String> {
    let _app_state = app_handle.state::<crate::gui::app_state::AppState>();
    app_state::set_is_simple_installation(&app_handle, true)?;
    // The Python interpreter override is an expert-wizard option only.
    update_settings(&app_handle, |settings| settings.python_executable = None)?;
    println!("Starting simple setup");
    let settings = match get_locked_settings(&app_handle) {
        Ok(s) => s,
        Err(e) => {
            emit_log_message(&app_handle, MessageLevel::Error, e.clone());
            return Err(e);
        }
    };

    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Checking,
            percentage: 0,
            message: rust_i18n::t!("gui.simple_setup.starting").to_string(),
            detail: None,
            version: None,
        },
    );

    // Check prerequisites using the detailed result
    let prereq_result = match super::prerequisites::check_prerequisites_respecting_skip(&app_handle)
    {
        Ok(result) => result,
        Err(err) => {
            // Error during checking (e.g., unsupported package manager)
            let error_msg = rust_i18n::t!(
                "gui.system_dependencies.verification_error",
                error = err.clone()
            )
            .to_string();
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.simple_setup.prerequisites_check_failed")
                        .to_string(),
                    detail: Some(error_msg.clone()),
                    version: None,
                },
            );
            telemetry::note_failure_kind(
                ErrorKind::PrerequisiteCheckFailed,
                Some(FailureStage::Prerequisites),
                format!("prerequisite check could not run: {}", err),
            );
            return Err(error_msg);
        }
    };

    // Handle verification failures (shell failed or can't verify)
    if prereq_result.shell_failed || !prereq_result.can_verify {
        let error_msg = if prereq_result.shell_failed {
            rust_i18n::t!("gui.system_dependencies.shell_verification_failed").to_string()
        } else {
            rust_i18n::t!(
                "gui.system_dependencies.verification_error",
                error = "unknown"
            )
            .to_string()
        };
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.simple_setup.prerequisites_check_failed").to_string(),
                detail: Some(error_msg.clone()),
                version: None,
            },
        );
        telemetry::note_failure_kind(
            ErrorKind::PrerequisiteCheckFailed,
            Some(FailureStage::Prerequisites),
            if prereq_result.shell_failed {
                "prerequisite check failed: shell could not be invoked"
            } else {
                "prerequisite check failed: cannot verify"
            },
        );
        return Err(error_msg);
    }

    let mut prerequisites: Vec<String> = prereq_result
        .missing
        .into_iter()
        .map(|p| p.to_string())
        .collect();
    let os = std::env::consts::OS.to_lowercase();

    // Install prerequisites on Windows if needed
    if !prerequisites.is_empty() && os == "windows" {
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Prerequisites,
                percentage: 5,
                message: rust_i18n::t!("gui.simple_setup.installing_prerequisites").to_string(),
                detail: Some(
                    rust_i18n::t!("gui.simple_setup.missing", items = prerequisites.join(", "))
                        .to_string(),
                ),
                version: None,
            },
        );

        if !install_prerequisites(app_handle.clone()) {
            // Re-check after failed install attempt
            if let Ok(recheck) = system_dependencies::check_prerequisites_with_result() {
                prerequisites = recheck.missing.into_iter().map(|p| p.to_string()).collect();
            }
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.simple_setup.prerequisites_failed").to_string(),
                    detail: Some(
                        rust_i18n::t!("gui.simple_setup.missing", items = prerequisites.join(", "))
                            .to_string(),
                    ),
                    version: None,
                },
            );
            telemetry::note_failure(
                ErrorKind::DependencyMissing,
                FailureClass::Environment,
                Some(FailureStage::Prerequisites),
                format!(
                    "automatic prerequisite install failed, still missing: {}",
                    prerequisites.join(", ")
                ),
                prerequisites.clone(),
            );
            return Err(rust_i18n::t!("gui.simple_setup.prerequisites_failed").to_string());
        }

        // Re-check after successful install
        if let Ok(recheck) = system_dependencies::check_prerequisites_with_result() {
            prerequisites = recheck.missing.into_iter().map(|p| p.to_string()).collect();
        }
    }

    // Check if any prerequisites are still missing
    if !prerequisites.is_empty() {
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.simple_setup.prerequisites_missing").to_string(),
                detail: Some(
                    rust_i18n::t!(
                        "gui.simple_setup.please_install",
                        items = prerequisites.join(", ")
                    )
                    .to_string(),
                ),
                version: None,
            },
        );
        telemetry::note_failure(
            ErrorKind::DependencyMissing,
            FailureClass::Environment,
            Some(FailureStage::Prerequisites),
            format!("missing prerequisites: {}", prerequisites.join(", ")),
            prerequisites.clone(),
        );
        return Err(rust_i18n::t!("gui.simple_setup.prerequisites_missing").to_string());
    }

    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Prerequisites,
            percentage: 10,
            message: rust_i18n::t!("gui.simple_setup.prerequisites_verified").to_string(),
            detail: None,
            version: None,
        },
    );

    // Check for Python
    let mut python_check_results = python_sanity_check(app_handle.clone(), None);
    let mut python_found = python_check_results.iter().all(|check| check.passed);

    // Install Python on Windows if needed
    if !python_found && os == "windows" {
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Python,
                percentage: 15,
                message: rust_i18n::t!("gui.simple_setup.installing_python").to_string(),
                detail: None,
                version: None,
            },
        );

        let installed_python = python_install_and_wait(&app_handle).await;
        let Some(installed_python) = installed_python else {
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.simple_setup.python_failed").to_string(),
                    detail: Some(
                        rust_i18n::t!("gui.simple_setup.python_install_failed").to_string(),
                    ),
                    version: None,
                },
            );
            telemetry::note_failure_kind(
                ErrorKind::Python,
                Some(FailureStage::Python),
                "automatic python install failed",
            );
            return Err(rust_i18n::t!("gui.simple_setup.python_failed").to_string());
        };

        python_check_results = python_sanity_check(app_handle.clone(), Some(&installed_python));
        python_found = python_check_results.iter().all(|check| check.passed);
    }

    // Check if Python is still not found
    if !python_found {
        let failed = python_check_results.iter().filter(|c| !c.passed).count();
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.simple_setup.python_not_found").to_string(),
                detail: Some(rust_i18n::t!("gui.simple_setup.install_python_manually").to_string()),
                version: None,
            },
        );
        telemetry::note_failure_kind(
            ErrorKind::Python,
            Some(FailureStage::Python),
            // Check names are localized by the time they reach here, so report
            // only the count; the kind and stage already carry the meaning.
            format!("python sanity check failed ({} checks)", failed),
        );
        return Err(rust_i18n::t!("gui.simple_setup.python_not_found").to_string());
    }

    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Python,
            percentage: 20,
            message: rust_i18n::t!("gui.simple_setup.python_ready").to_string(),
            detail: None,
            version: None,
        },
    );

    // Check for IDF versions
    if settings.idf_versions.is_none() {
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Configure,
                percentage: 25,
                message: rust_i18n::t!("gui.simple_setup.fetching_versions").to_string(),
                detail: None,
                version: None,
            },
        );

        let versions = settings::get_idf_versions(app_handle.clone(), false).await;

        if versions.is_empty() {
            // The version list is fetched over the network, so an empty list
            // means we could not reach the index.
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.simple_setup.fetch_failed").to_string(),
                    detail: Some(rust_i18n::t!("gui.simple_setup.retrieve_failed").to_string()),
                    version: None,
                },
            );
            telemetry::note_failure_kind(
                ErrorKind::Network,
                Some(FailureStage::Configure),
                "could not retrieve the list of available IDF versions",
            );
            return Err(rust_i18n::t!("gui.simple_setup.fetch_failed").to_string());
        }

        let version = versions[0]["name"]
            .clone()
            .to_string()
            .trim_matches('"')
            .to_string();

        match update_settings(&app_handle, |settings| {
            settings.idf_versions = Some(vec![version.clone()]);
        }) {
            Ok(_) => {
                emit_log_message(
                    &app_handle,
                    MessageLevel::Info,
                    rust_i18n::t!(
                        "gui.simple_setup.version_selected",
                        version = version.clone()
                    )
                    .to_string(),
                );

                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Configure,
                        percentage: 30,
                        message: rust_i18n::t!(
                            "gui.simple_setup.version_selected_event",
                            version = version.clone()
                        )
                        .to_string(),
                        detail: None,
                        version: Some(version.clone()),
                    },
                );
            }
            Err(e) => {
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.simple_setup.config_failed").to_string(),
                        detail: Some(e.to_string()),
                        version: None,
                    },
                );
                telemetry::note_failure(
                    ErrorKind::Configuration,
                    FailureClass::Installer,
                    Some(FailureStage::Configure),
                    format!("failed to store the selected version: {}", e),
                    Vec::new(),
                );
                return Err(e);
            }
        }
    }

    match update_settings(&app_handle, |settings| {
        let mut features = settings.idf_features.clone().unwrap_or_default();

        if !features.iter().any(|f| f == "ide") {
            features.push("ide".to_string());
        }

        settings.idf_features = Some(features);
    }) {
        Ok(_) => {
            emit_log_message(
                &app_handle,
                MessageLevel::Info,
                rust_i18n::t!("gui.simple_setup.ide_feature_added").to_string(),
            );

            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Configure,
                    percentage: 35,
                    message: rust_i18n::t!("gui.simple_setup.ide_feature_configured").to_string(),
                    detail: None,
                    version: None,
                },
            );
        }
        Err(e) => {
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.simple_setup.config_ide_failed").to_string(),
                    detail: Some(e.to_string()),
                    version: None,
                },
            );
            telemetry::note_failure(
                ErrorKind::Configuration,
                FailureClass::Installer,
                Some(FailureStage::Configure),
                format!("failed to enable the ide feature: {}", e),
                Vec::new(),
            );
            return Err(e);
        }
    }

    // Start installation
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Download,
            percentage: 35,
            message: rust_i18n::t!("gui.simple_setup.starting_installation").to_string(),
            detail: None,
            version: settings
                .idf_versions
                .as_ref()
                .and_then(|v| v.first().cloned()),
        },
    );

    #[cfg(target_os = "windows")]
    let res = {
        let session = telemetry_session::current_session(&app_handle);
        let res = run_installation(app_handle.clone(), session.as_ref()).await;
        if res.is_ok() {
            telemetry_session::hand_off_to_subprocess(&app_handle);
        }
        res
    };
    #[cfg(not(target_os = "windows"))]
    let res = run_installation(app_handle.clone()).await;
    app_state::set_is_simple_installation(&app_handle, false)?;
    res
}

/// Merges user-picked extra tools/features (from the "add more tools/features" pickers)
/// into whatever this version was already configured with, keyed the same way
/// `setup_tools` looks them up (by the installation's current name). The "always"
/// required tools/features are re-derived regardless of what's in these lists, so only
/// the newly requested ones need adding here.
fn merge_extra_selection(
    settings: &mut idf_im_lib::settings::Settings,
    version_key: &str,
    extra_tools: &Option<Vec<String>>,
    extra_features: &Option<Vec<String>>,
) {
    if let Some(extra) = extra_tools.as_ref().filter(|t| !t.is_empty()) {
        let mut per_version = settings.idf_tools_per_version.clone().unwrap_or_default();
        let mut tools_for_version = per_version
            .get(version_key)
            .cloned()
            .unwrap_or_else(|| settings.idf_tools.clone().unwrap_or_default());
        for tool in extra {
            if !tools_for_version.contains(tool) {
                tools_for_version.push(tool.clone());
            }
        }
        per_version.insert(version_key.to_string(), tools_for_version);
        settings.idf_tools_per_version = Some(per_version);
    }

    if let Some(extra) = extra_features.as_ref().filter(|f| !f.is_empty()) {
        let mut per_version = settings
            .idf_features_per_version
            .clone()
            .unwrap_or_default();
        let mut features_for_version = per_version
            .get(version_key)
            .cloned()
            .unwrap_or_else(|| settings.idf_features.clone().unwrap_or_default());
        for feature in extra {
            if !features_for_version.contains(feature) {
                features_for_version.push(feature.clone());
            }
        }
        per_version.insert(version_key.to_string(), features_for_version);
        settings.idf_features_per_version = Some(per_version);
    }
}

#[tauri::command]
pub async fn fix_installation(
    app_handle: AppHandle,
    id: String,
    extra_tools: Option<Vec<String>>,
    extra_features: Option<Vec<String>>,
) -> Result<(), String> {
    telemetry_session::reclaim_leaked_session(&app_handle);
    let ctx = telemetry_session::begin(&app_handle, InstallMode::Fix);
    let result = run_fix_installation(app_handle.clone(), id, extra_tools, extra_features).await;
    telemetry_session::finish(&app_handle, ctx, &result);
    result
}

async fn run_fix_installation(
    app_handle: AppHandle,
    id: String,
    extra_tools: Option<Vec<String>>,
    extra_features: Option<Vec<String>>,
) -> Result<(), String> {
    debug!(
        "Fixing installation with id {}, extra_tools: {:?}, extra_features: {:?}",
        id, extra_tools, extra_features
    );

    // Set installation flag to indicate installation is running
    set_installation_status(&app_handle, true)?;

    // Initial progress - checking installation
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Checking,
            percentage: 0,
            message: rust_i18n::t!("gui.fix.checking_installation").to_string(),
            detail: Some(rust_i18n::t!("gui.fix.looking_up", id = id.clone()).to_string()),
            version: None,
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Info,
        rust_i18n::t!("gui.fix.starting_repair", id = id.clone()).to_string(),
    );

    let fix_config_path = {
        let settings = app_state::get_locked_settings(&app_handle)
            .map_err(|e| format!("Failed to get settings: {}", e))?;
        settings
            .esp_idf_json_path
            .as_ref()
            .map(|p| PathBuf::from(p).join(IDF_CONFIG_FILE_NAME))
    };

    let versions = get_installed_versions(app_handle.clone());
    let installation = match versions.iter().find(|v| v.id == id) {
        Some(inst) => {
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Checking,
                    percentage: 10,
                    message: rust_i18n::t!("gui.fix.found_installation", name = inst.name.clone())
                        .to_string(),
                    detail: Some(
                        rust_i18n::t!("gui.installation.path_detail", path = inst.path.clone())
                            .to_string(),
                    ),
                    version: Some(inst.name.clone()),
                },
            );

            emit_log_message(
                &app_handle,
                MessageLevel::Info,
                rust_i18n::t!(
                    "gui.fix.found_at",
                    name = inst.name.clone(),
                    path = inst.path.clone()
                )
                .to_string(),
            );

            inst
        }
        None => {
            let error_msg = rust_i18n::t!("gui.fix.not_found_detail", id = id.clone()).to_string();
            error!("{}", error_msg);

            // The UI offered an installation that is no longer in the config,
            // so our own state was stale.
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.fix.not_found").to_string(),
                    detail: Some(error_msg.clone()),
                    version: None,
                },
            );
            telemetry::note_failure(
                ErrorKind::Configuration,
                FailureClass::Installer,
                Some(FailureStage::Checking),
                "installation to fix was not found in the config",
                Vec::new(),
            );

            emit_log_message(&app_handle, MessageLevel::Error, error_msg.clone());
            set_installation_status(&app_handle, false)?;
            return Err(error_msg);
        }
    };

    // Preparing settings
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Checking,
            percentage: 20,
            message: rust_i18n::t!("gui.fix.preparing_config").to_string(),
            detail: Some(rust_i18n::t!("gui.fix.setting_up").to_string()),
            version: Some(installation.name.clone()),
        },
    );

    let mut settings = match prepare_settings_for_fix_idf_installation(
        PathBuf::from(installation.path.clone()),
        fix_config_path.as_ref(),
    )
    .await
    {
        Ok(settings) => {
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Prerequisites,
                    percentage: 30,
                    message: rust_i18n::t!("gui.fix.config_prepared").to_string(),
                    detail: Some(rust_i18n::t!("gui.fix.ready_to_repair").to_string()),
                    version: Some(installation.name.clone()),
                },
            );

            emit_log_message(
                &app_handle,
                MessageLevel::Success,
                rust_i18n::t!("gui.fix.config_prepared_log").to_string(),
            );

            settings
        }
        Err(e) => {
            let error_msg =
                rust_i18n::t!("gui.fix.prepare_failed_detail", error = e.to_string()).to_string();
            error!("{}", error_msg);

            let (kind, class) = telemetry::classify_fs_failure_message(&e.to_string());
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.fix.prepare_failed").to_string(),
                    detail: Some(e.to_string()),
                    version: Some(installation.name.clone()),
                },
            );
            telemetry::note_failure(
                kind,
                class,
                Some(FailureStage::Checking),
                format!("could not prepare settings for fix: {}", e),
                Vec::new(),
            );

            emit_log_message(&app_handle, MessageLevel::Error, error_msg.clone());
            set_installation_status(&app_handle, false)?;
            return Err(error_msg);
        }
    };

    merge_extra_selection(
        &mut settings,
        &installation.name,
        &extra_tools,
        &extra_features,
    );

    let config_path = fix_config_path
        .clone()
        .unwrap_or_else(idf_im_lib::version_manager::get_default_config_path);

    // Starting actual repair (reinstallation)
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Download,
            percentage: 35,
            message: rust_i18n::t!(
                "gui.fix.starting_repair_version",
                version = installation.name.clone()
            )
            .to_string(),
            detail: Some(rust_i18n::t!("gui.fix.beginning_reinstall").to_string()),
            version: Some(installation.name.clone()),
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Info,
        rust_i18n::t!(
            "gui.fix.starting_repair_log",
            version = installation.name.clone()
        )
        .to_string(),
    );

    // The actual repair process - this will generate detailed progress events
    match install_single_version(app_handle.clone(), &settings, installation.name.clone()).await {
        Ok(_) => {
            emit_log_message(
                &app_handle,
                MessageLevel::Success,
                rust_i18n::t!(
                    "gui.fix.repair_success",
                    version = installation.name.clone()
                )
                .to_string(),
            );

            info!("Successfully fixed installation {}", id);
        }
        Err(e) => {
            let error_msg =
                rust_i18n::t!("gui.fix.repair_failed_detail", error = e.to_string()).to_string();
            error!("{}", error_msg);

            // `install_single_version` classifies its own download and tool
            // failures, so only fill in a cause when it did not.
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!(
                        "gui.fix.repair_failed",
                        version = installation.name.clone()
                    )
                    .to_string(),
                    detail: Some(e.to_string()),
                    version: Some(installation.name.clone()),
                },
            );
            telemetry::note_failure_if_absent(
                ErrorKind::Unknown,
                FailureClass::Unknown,
                Some(FailureStage::Tools),
                format!("repair failed: {}", e),
            );

            emit_log_message(&app_handle, MessageLevel::Error, error_msg.clone());

            // Mark the installation as Broken
            if let Some(ids) = &settings.pending_installation_ids {
                if let Some(pending_id) = ids.get(&installation.name) {
                    let _ = idf_im_lib::idf_config::IdfConfig::update_status_in_file(
                        &config_path,
                        pending_id,
                        idf_im_lib::idf_config::InstallationStatus::Broken,
                    );
                }
            }

            set_installation_status(&app_handle, false)?;
            return Err(error_msg);
        }
    }

    // Configure IDE configuration update
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Configure,
            percentage: 90,
            message: rust_i18n::t!("gui.fix.updating_config").to_string(),
            detail: Some(rust_i18n::t!("gui.fix.saving_info").to_string()),
            version: Some(installation.name.clone()),
        },
    );

    // Reload this installation's stored settings fresh from disk rather than reusing
    // the `settings` snapshot captured before the (potentially long-running) install
    // above: another operation may have updated this installation's tools/features
    // while we were repairing, and persisting our stale in-memory copy would silently
    // discard that update. Re-apply just the extras this call itself requested.
    let mut fresh_settings = prepare_settings_for_fix_idf_installation(
        PathBuf::from(installation.path.clone()),
        fix_config_path.as_ref(),
    )
    .await
    .unwrap_or_else(|_| settings.clone());
    merge_extra_selection(
        &mut fresh_settings,
        &installation.name,
        &extra_tools,
        &extra_features,
    );

    // single_version_post_install() only writes the activation script/shortcut, not
    // eim_idf.json, so reconstruct the settings and save the config ourselves.
    let paths = fresh_settings
        .get_version_paths(&installation.name)
        .map_err(|err| {
            error!("Failed to get version paths after repair: {}", err);
            format!("Failed to get version paths after repair: {}", err)
        })?;

    // Debug: Check what config_path contains
    debug!("Config path for IDE JSON: {}", config_path.display());
    debug!("Config path exists: {}", config_path.exists());
    debug!("Config path is file: {}", config_path.is_file());
    debug!("Config path is dir: {}", config_path.is_dir());

    // Create a properly configured Settings object for IDE JSON saving
    let mut updated_settings = fresh_settings;
    // esp_idf_json_path should be the directory, not the file itself
    // because save_esp_ide_json() will append the filename
    if let Some(parent_dir) = config_path.parent() {
        updated_settings.esp_idf_json_path = Some(parent_dir.to_string_lossy().to_string());
    } else {
        updated_settings.esp_idf_json_path = Some(config_path.to_string_lossy().to_string());
    }
    updated_settings.idf_versions = Some(vec![installation.name.clone()]);
    updated_settings.idf_path = Some(paths.idf_path.clone());

    // Ensure the parent directory exists (not the file itself)
    let ide_json_path = updated_settings.esp_idf_json_path.as_ref().unwrap();
    info!("IDE JSON path to save: {}", ide_json_path);

    if let Some(parent_dir) = std::path::Path::new(ide_json_path).parent() {
        info!("Parent directory: {}", parent_dir.display());
        info!("Parent directory exists: {}", parent_dir.exists());
        match ensure_path(parent_dir.to_str().unwrap()) {
            Ok(_) => info!("Parent directory ensured successfully"),
            Err(e) => error!("Failed to ensure parent directory: {}", e),
        }
    }

    let ide_json_path = updated_settings
        .esp_idf_json_path
        .clone()
        .unwrap_or_default();

    // Always save: the pre-repair entry is marked BeingRepaired/InProgress in place
    // (not removed), so its name+path already exist in the config regardless of
    // whether the status has been brought back to Finished yet.
    match updated_settings.save_esp_ide_json() {
        Ok(_) => {
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Configure,
                    percentage: 95,
                    message: rust_i18n::t!("gui.fix.config_saved_success").to_string(),
                    detail: Some(
                        rust_i18n::t!(
                            "gui.installation.config_saved_to",
                            path = ide_json_path.clone()
                        )
                        .to_string(),
                    ),
                    version: Some(installation.name.clone()),
                },
            );

            emit_log_message(
                &app_handle,
                MessageLevel::Success,
                rust_i18n::t!("gui.fix.ide_json_updated", path = ide_json_path.clone()).to_string(),
            );

            info!("IDE JSON saved to {}", ide_json_path);
        }
        Err(e) => {
            // The repair/tools/features install itself succeeded, but without this save
            // the entry stays persisted as BeingRepaired/InProgress forever (nothing else
            // writes eim_idf.json for this path) — so this must be a terminal error, not
            // just a logged warning.
            let error_msg = rust_i18n::t!(
                "gui.installation.ide_config_save_failed_detail",
                error = e.to_string()
            )
            .to_string();
            error!("{}", error_msg);

            let (kind, class) = telemetry::classify_fs_failure_message(&e.to_string());
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.fix.config_save_warning").to_string(),
                    detail: Some(e.to_string()),
                    version: Some(installation.name.clone()),
                },
            );
            telemetry::note_failure(
                kind,
                class,
                Some(FailureStage::Configure),
                format!("could not save eim_idf.json after repair: {}", e),
                Vec::new(),
            );

            emit_log_message(&app_handle, MessageLevel::Error, error_msg.clone());
            set_installation_status(&app_handle, false)?;
            return Err(error_msg);
        }
    }

    // Final completion
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Complete,
            percentage: 100,
            message: rust_i18n::t!(
                "gui.fix.repair_completed",
                version = installation.name.clone()
            )
            .to_string(),
            detail: Some(
                rust_i18n::t!("gui.fix.repaired_at", path = installation.path.clone()).to_string(),
            ),
            version: Some(installation.name.clone()),
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Success,
        rust_i18n::t!("gui.fix.completed_log", version = installation.name.clone()).to_string(),
    );

    // Clear installation flag
    set_installation_status(&app_handle, false)?;

    Ok(())
}

/// Lightweight projection of an incomplete IdfInstallation for the frontend modal.
/// Only the fields the UI actually needs — avoids shipping the base64 installation_config
/// payload (potentially MBs of binary data) across the IPC boundary on every app start.
#[derive(serde::Serialize, Clone)]
pub struct IncompleteInstallationDto {
    pub id: String,
    pub name: String,
    pub path: String,
    pub status: idf_im_lib::idf_config::InstallationStatus,
}

#[tauri::command]
pub fn check_incomplete_installations(app_handle: AppHandle) -> Vec<IncompleteInstallationDto> {
    let config_path = {
        let settings = match app_state::get_settings_non_blocking(&app_handle) {
            Ok(s) => s,
            Err(_) => return vec![],
        };
        settings
            .esp_idf_json_path
            .as_ref()
            .map(|p| std::path::PathBuf::from(p).join(idf_im_lib::idf_config::IDF_CONFIG_FILE_NAME))
    };

    let path = config_path.unwrap_or_else(idf_im_lib::version_manager::get_default_config_path);

    match idf_im_lib::idf_config::IdfConfig::from_file(&path) {
        Ok(config) => config
            .get_incomplete_installations()
            .into_iter()
            .map(|i| IncompleteInstallationDto {
                id: i.id.clone(),
                name: i.name.clone(),
                path: i.path.clone(),
                status: i.status.clone(),
            })
            .collect(),
        Err(_) => vec![],
    }
}

#[tauri::command]
pub async fn start_offline_installation(
    app_handle: AppHandle,
    archives: Vec<String>,
    install_path: String,
) -> Result<(), String> {
    telemetry_session::reclaim_leaked_session(&app_handle);
    let ctx = telemetry_session::begin(&app_handle, InstallMode::Offline);
    let result = run_offline_installation(app_handle.clone(), archives, install_path).await;
    telemetry_session::finish(&app_handle, ctx, &result);
    result
}

/// The offline pipeline itself.
///
/// Split out from the command so `start_simple_offline_setup` can reuse it
/// without opening a second telemetry session, which would report one install
/// as two.
async fn run_offline_installation(
    app_handle: AppHandle,
    archives: Vec<String>,
    install_path: String,
) -> Result<(), String> {
    // Set installation flag
    set_installation_status(&app_handle, true)?;
    update_settings(&app_handle, |settings| settings.python_executable = None)?;

    // Validate archives
    if archives.is_empty() {
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.offline.no_archives").to_string(),
                detail: Some(rust_i18n::t!("gui.offline.select_archive").to_string()),
                version: None,
            },
        );
        telemetry::note_failure(
            ErrorKind::Configuration,
            FailureClass::User,
            Some(FailureStage::Checking),
            "no offline archive was selected",
            Vec::new(),
        );
        set_installation_status(&app_handle, false)?;
        return Err(rust_i18n::t!("gui.offline.no_archives").to_string());
    }

    // Initial progress event
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Checking,
            percentage: 0,
            message: rust_i18n::t!("gui.offline.starting").to_string(),
            detail: Some(
                rust_i18n::t!("gui.offline.processing_archives", count = archives.len())
                    .to_string(),
            ),
            version: None,
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Info,
        rust_i18n::t!("gui.offline.starting_log", count = archives.len()).to_string(),
    );

    let total_archives = archives.len();

    for (archive_index, archive) in archives.iter().enumerate() {
        let archive_path = std::path::PathBuf::from(archive);

        // Check archive exists
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Checking,
                percentage: (archive_index * 10 / total_archives) as u32,
                message: rust_i18n::t!(
                    "gui.offline.validating_archive",
                    name = get_file_name(archive)
                )
                .to_string(),
                detail: Some(
                    rust_i18n::t!(
                        "gui.offline.archive_number",
                        current = archive_index + 1,
                        total = total_archives
                    )
                    .to_string(),
                ),
                version: None,
            },
        );

        if !archive_path.try_exists().unwrap_or(false) {
            let error_msg =
                rust_i18n::t!("gui.offline.archive_not_exist", path = archive).to_string();
            // The user pointed us at an archive that is not there.
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.offline.archive_not_found").to_string(),
                    detail: Some(error_msg.clone()),
                    version: None,
                },
            );
            telemetry::note_failure(
                ErrorKind::ArchiveInvalid,
                FailureClass::User,
                Some(FailureStage::Checking),
                "the selected offline archive does not exist",
                Vec::new(),
            );
            set_installation_status(&app_handle, false)?;
            return Err(error_msg);
        }

        emit_log_message(
            &app_handle,
            MessageLevel::Info,
            rust_i18n::t!("gui.offline.validated", path = archive).to_string(),
        );

        // Create temporary directory for extraction
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Extract,
                percentage: ((archive_index * 90 + 10) / total_archives) as u32,
                message: rust_i18n::t!("gui.offline.creating_workspace").to_string(),
                detail: Some(rust_i18n::t!("gui.offline.preparing_extraction").to_string()),
                version: None,
            },
        );

        let offline_archive_dir = TempDir::new().map_err(|e| {
            let error_msg =
                rust_i18n::t!("gui.offline.temp_dir_failed", error = e.to_string()).to_string();
            let (kind, class) = telemetry::classify_fs_failure(&e);
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.offline.workspace_failed").to_string(),
                    detail: Some(error_msg.clone()),
                    version: None,
                },
            );
            telemetry::note_failure(
                kind,
                class,
                Some(FailureStage::Extract),
                format!("could not create the extraction workspace: {}", e),
                Vec::new(),
            );
            error_msg
        })?;

        emit_log_message(
            &app_handle,
            MessageLevel::Info,
            rust_i18n::t!(
                "gui.offline.temp_dir_created",
                path = offline_archive_dir.path().display().to_string()
            )
            .to_string(),
        );

        // Get and configure settings
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Extract,
                percentage: ((archive_index * 90 + 15) / total_archives) as u32,
                message: rust_i18n::t!("gui.offline.configuring_settings").to_string(),
                detail: Some(rust_i18n::t!("gui.offline.preparing_config").to_string()),
                version: None,
            },
        );

        let mut settings = get_settings_non_blocking(&app_handle)?;
        if !install_path.is_empty() && is_path_empty_or_nonexistent(&install_path, &[]) {
            settings.path = Some(PathBuf::from(install_path.clone()));
            emit_log_message(
                &app_handle,
                MessageLevel::Info,
                rust_i18n::t!("gui.offline.custom_path", path = install_path.clone()).to_string(),
            );
        }
        settings.use_local_archive = Some(archive_path);

        // Extract and configure archive
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Extract,
                percentage: ((archive_index * 90 + 20) / total_archives) as u32,
                message: rust_i18n::t!(
                    "gui.offline.extracting_archive",
                    name = get_file_name(archive)
                )
                .to_string(),
                detail: Some(rust_i18n::t!("gui.offline.processing_contents").to_string()),
                version: None,
            },
        );

        settings = match use_offline_archive(settings, &offline_archive_dir) {
            Ok(updated_config) => {
                emit_log_message(
                    &app_handle,
                    MessageLevel::Success,
                    rust_i18n::t!("gui.offline.extraction_success").to_string(),
                );
                updated_config
            }
            Err(err) => {
                let error_msg = rust_i18n::t!(
                    "gui.offline.extraction_failed_detail",
                    error = err.to_string()
                )
                .to_string();
                error!("{}", error_msg);
                // Either the archive is bad or the machine ran out of room.
                let (kind, class) = match telemetry::classify_fs_failure_message(&err.to_string()) {
                    (ErrorKind::Filesystem, _) => {
                        (ErrorKind::ArchiveInvalid, FailureClass::Installer)
                    }
                    classified => classified,
                };
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.offline.extraction_failed").to_string(),
                        detail: Some(error_msg.clone()),
                        version: None,
                    },
                );
                telemetry::note_failure(
                    kind,
                    class,
                    Some(FailureStage::Extract),
                    format!("could not extract the offline archive: {}", err),
                    Vec::new(),
                );
                set_installation_status(&app_handle, false)?;
                return Err(error_msg);
            }
        };

        // Install prerequisites on Windows
        if std::env::consts::OS == "windows" {
            info!("About to install prerequisites from offline archive");

            // Get the tools directory from version paths
            let tools_dir = if let Some(idf_versions) = &settings.idf_versions {
                if let Some(version) = idf_versions.first() {
                    match settings.get_version_paths(version) {
                        Ok(paths) => {
                            info!(
                                "Using tools dir from get_version_paths: {:?}",
                                paths.tool_install_directory
                            );
                            Some(paths.tool_install_directory)
                        }
                        Err(e) => {
                            warn!("Failed to get version paths: {}, falling back to manual calculation", e);
                            None
                        }
                    }
                } else {
                    warn!("No IDF versions found in settings");
                    None
                }
            } else {
                warn!("No IDF versions set in settings");
                None
            };

            let tools_dir = tools_dir.unwrap();

            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Prerequisites,
                    percentage: ((archive_index * 90 + 25) / total_archives) as u32,
                    message: rust_i18n::t!("gui.offline.installing_prerequisites").to_string(),
                    detail: Some(
                        rust_i18n::t!("gui.offline.installing_windows_components").to_string(),
                    ),
                    version: None,
                },
            );

            info!("Tools dir set to: {:?}", tools_dir);
            info!("Archive dir path: {:?}", offline_archive_dir.path());

            match install_prerequisites_offline(&offline_archive_dir, tools_dir, None).await {
                Ok(_) => {
                    emit_log_message(
                        &app_handle,
                        MessageLevel::Success,
                        rust_i18n::t!("gui.offline.prerequisites_success").to_string(),
                    );
                    settings.skip_prerequisites_check = Some(true);
                }
                Err(err) => {
                    let error_msg = rust_i18n::t!(
                        "gui.offline.prerequisites_failed_detail",
                        error = err.to_string()
                    )
                    .to_string();
                    // Windows installs git/python from the archive, so a
                    // failure here is ours unless the machine blocked it.
                    let (kind, class) = telemetry::classify_fs_failure_message(&err.to_string());
                    emit_installation_event(
                        &app_handle,
                        InstallationProgress {
                            stage: InstallationStage::Error,
                            percentage: 0,
                            message: rust_i18n::t!("gui.offline.prerequisites_failed").to_string(),
                            detail: Some(error_msg.clone()),
                            version: None,
                        },
                    );
                    telemetry::note_failure(
                        kind,
                        class,
                        Some(FailureStage::Prerequisites),
                        format!("offline prerequisite install failed: {}", err),
                        Vec::new(),
                    );
                    set_installation_status(&app_handle, false)?;
                    return Err(error_msg);
                }
            }
        } else {
            // Check prerequisites on non-Windows systems
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Prerequisites,
                    percentage: ((archive_index * 90 + 25) / total_archives) as u32,
                    message: rust_i18n::t!("gui.offline.checking_prerequisites").to_string(),
                    detail: Some(rust_i18n::t!("gui.offline.verifying_components").to_string()),
                    version: None,
                },
            );

            // Use detailed prerequisites check
            let prereq_result =
                match super::prerequisites::check_prerequisites_respecting_skip(&app_handle) {
                    Ok(result) => result,
                    Err(err) => {
                        let error_msg = rust_i18n::t!(
                            "gui.system_dependencies.verification_error",
                            error = err.clone()
                        )
                        .to_string();
                        emit_installation_event(
                            &app_handle,
                            InstallationProgress {
                                stage: InstallationStage::Error,
                                percentage: 0,
                                message: rust_i18n::t!("gui.offline.prerequisites_check_failed")
                                    .to_string(),
                                detail: Some(error_msg.clone()),
                                version: None,
                            },
                        );
                        telemetry::note_failure_kind(
                            ErrorKind::PrerequisiteCheckFailed,
                            Some(FailureStage::Prerequisites),
                            format!("prerequisite check could not run: {}", err),
                        );
                        set_installation_status(&app_handle, false)?;
                        return Err(error_msg);
                    }
                };

            // Handle verification failures
            if prereq_result.shell_failed || !prereq_result.can_verify {
                let error_msg = if prereq_result.shell_failed {
                    rust_i18n::t!("gui.system_dependencies.shell_verification_failed").to_string()
                } else {
                    rust_i18n::t!(
                        "gui.system_dependencies.verification_error",
                        error = "unknown"
                    )
                    .to_string()
                };
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.offline.prerequisites_check_failed")
                            .to_string(),
                        detail: Some(error_msg.clone()),
                        version: None,
                    },
                );
                telemetry::note_failure_kind(
                    ErrorKind::PrerequisiteCheckFailed,
                    Some(FailureStage::Prerequisites),
                    if prereq_result.shell_failed {
                        "prerequisite check failed: shell could not be invoked"
                    } else {
                        "prerequisite check failed: cannot verify"
                    },
                );
                set_installation_status(&app_handle, false)?;
                return Err(error_msg);
            }

            // Check for missing prerequisites
            let prereq: Vec<String> = prereq_result
                .missing
                .into_iter()
                .map(|p| p.to_string())
                .collect();
            if !prereq.is_empty() {
                let error_msg = rust_i18n::t!(
                    "gui.offline.missing_prerequisites",
                    items = prereq.join(", ")
                )
                .to_string();
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.offline.prerequisites_missing").to_string(),
                        detail: Some(error_msg.clone()),
                        version: None,
                    },
                );
                telemetry::note_failure(
                    ErrorKind::DependencyMissing,
                    FailureClass::Environment,
                    Some(FailureStage::Prerequisites),
                    format!("missing prerequisites: {}", prereq.join(", ")),
                    prereq.clone(),
                );
                set_installation_status(&app_handle, false)?;
                return Err(error_msg);
            }

            // Python sanity check — user sees check name + hint; raw output logged only
            let mut python_sane = true;
            for result in &idf_im_lib::python_utils::python_sanity_check(None, true) {
                if !result.passed {
                    python_sane = false;
                    let name = rust_i18n::t!(result.check.display_key()).to_string();
                    let hint = rust_i18n::t!(result.check.hint_key_for_os(std::env::consts::OS))
                        .to_string();
                    warn!("[FAIL] {}: {}", name, result.message);
                    let msg = format!("{} — {}", name, hint);
                    emit_log_message(&app_handle, MessageLevel::Warning, msg);
                }
            }
            if !python_sane {
                let error_msg = rust_i18n::t!("gui.offline.python_check_failed").to_string();
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: error_msg.clone(),
                        detail: Some(
                            rust_i18n::t!("gui.offline.python_not_configured").to_string(),
                        ),
                        version: None,
                    },
                );
                telemetry::note_failure_kind(
                    ErrorKind::Python,
                    Some(FailureStage::Python),
                    "python sanity check failed",
                );
                set_installation_status(&app_handle, false)?;
                return Err(error_msg);
            }

            emit_log_message(
                &app_handle,
                MessageLevel::Success,
                rust_i18n::t!("gui.offline.prerequisites_verified").to_string(),
            );
        }

        // Copy ESP-IDF from archive
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Download,
                percentage: ((archive_index * 90 + 35) / total_archives) as u32,
                message: rust_i18n::t!("gui.offline.installing_idf").to_string(),
                detail: Some(rust_i18n::t!("gui.offline.copying_files").to_string()),
                version: None,
            },
        );

        match copy_idf_from_offline_archive(&offline_archive_dir, &settings) {
            Ok(_) => {
                emit_log_message(
                    &app_handle,
                    MessageLevel::Success,
                    rust_i18n::t!("gui.offline.idf_copy_success").to_string(),
                );
            }
            Err(err) => {
                let error_msg =
                    rust_i18n::t!("gui.offline.idf_copy_failed", error = err.to_string())
                        .to_string();
                error!("{}", error_msg);
                let (kind, class) = telemetry::classify_fs_failure_message(&err.to_string());
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.offline.idf_install_failed").to_string(),
                        detail: Some(error_msg.clone()),
                        version: None,
                    },
                );
                telemetry::note_failure(
                    kind,
                    class,
                    Some(FailureStage::Extract),
                    format!("could not copy ESP-IDF out of the archive: {}", err),
                    Vec::new(),
                );
                set_installation_status(&app_handle, false)?;
                return Err(error_msg);
            }
        }

        // Process each IDF version
        let versions = settings.idf_versions.clone().unwrap_or_default();
        for (version_index, idf_version) in versions.iter().enumerate() {
            idf_im_lib::telemetry::clear_pending_failure();
            let version_progress_start = ((archive_index * 90 + 40) / total_archives) as u32;
            let version_progress_end = ((archive_index * 90 + 85) / total_archives) as u32;
            let version_progress_range = version_progress_end - version_progress_start;

            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Tools,
                    percentage: version_progress_start
                        + (version_index as u32 * version_progress_range / versions.len() as u32),
                    message: rust_i18n::t!("gui.offline.processing_version", version = idf_version)
                        .to_string(),
                    detail: Some(
                        rust_i18n::t!(
                            "gui.offline.setting_up_version",
                            current = version_index + 1,
                            total = versions.len()
                        )
                        .to_string(),
                    ),
                    version: Some(idf_version.clone()),
                },
            );

            let paths = match settings.get_version_paths(idf_version) {
                Ok(paths) => {
                    emit_log_message(
                        &app_handle,
                        MessageLevel::Info,
                        rust_i18n::t!(
                            "gui.offline.version_paths_configured",
                            version = idf_version,
                            path = paths.idf_path.display().to_string()
                        )
                        .to_string(),
                    );
                    paths
                }
                Err(err) => {
                    let error_msg = rust_i18n::t!(
                        "gui.offline.path_config_failed_detail",
                        error = err.to_string()
                    )
                    .to_string();
                    error!("{}", error_msg);
                    emit_installation_event(
                        &app_handle,
                        InstallationProgress {
                            stage: InstallationStage::Error,
                            percentage: 0,
                            message: rust_i18n::t!("gui.offline.path_config_failed").to_string(),
                            detail: Some(error_msg.clone()),
                            version: Some(idf_version.clone()),
                        },
                    );
                    telemetry::note_failure(
                        ErrorKind::Configuration,
                        FailureClass::Installer,
                        Some(FailureStage::Configure),
                        format!("could not resolve the install paths: {}", err),
                        Vec::new(),
                    );
                    set_installation_status(&app_handle, false)?;
                    return Err(error_msg);
                }
            };

            settings.idf_path = Some(paths.idf_path.clone());
            idf_im_lib::add_path_to_path(paths.idf_path.to_str().unwrap());

            // Copy tools
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Tools,
                    percentage: version_progress_start
                        + ((version_index + 1) as u32 * version_progress_range
                            / (versions.len() as u32 * 3)),
                    message: rust_i18n::t!("gui.offline.installing_tools").to_string(),
                    detail: Some(rust_i18n::t!("gui.offline.copying_tools").to_string()),
                    version: Some(idf_version.clone()),
                },
            );

            match copy_dir_contents(
                &offline_archive_dir.path().join("dist"),
                &paths.tool_download_directory,
            ) {
                Ok(_) => {
                    emit_log_message(
                        &app_handle,
                        MessageLevel::Success,
                        rust_i18n::t!("gui.offline.tools_copy_success").to_string(),
                    );
                }
                Err(err) => {
                    let error_msg =
                        rust_i18n::t!("gui.offline.tools_copy_failed", error = err.to_string())
                            .to_string();
                    error!("{}", error_msg);
                    let (kind, class) = telemetry::classify_fs_failure_message(&err.to_string());
                    emit_installation_event(
                        &app_handle,
                        InstallationProgress {
                            stage: InstallationStage::Error,
                            percentage: 0,
                            message: rust_i18n::t!("gui.offline.tools_install_failed").to_string(),
                            detail: Some(error_msg.clone()),
                            version: Some(idf_version.clone()),
                        },
                    );
                    telemetry::note_failure(
                        kind,
                        class,
                        Some(FailureStage::Tools),
                        format!("could not copy the bundled tools: {}", err),
                        Vec::new(),
                    );
                    set_installation_status(&app_handle, false)?;
                    return Err(error_msg);
                }
            }

            idf_im_lib::add_path_to_path(paths.tool_install_directory.to_str().unwrap());

            // Setup tools
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Tools,
                    percentage: version_progress_start
                        + ((version_index + 1) as u32 * version_progress_range * 2
                            / (versions.len() as u32 * 3)),
                    message: rust_i18n::t!("gui.offline.configuring_tools").to_string(),
                    detail: Some(rust_i18n::t!("gui.offline.setting_up_environment").to_string()),
                    version: Some(idf_version.clone()),
                },
            );

            let (export_paths, export_vars) = match setup_tools(
                &app_handle,
                &settings,
                &paths.idf_path,
                &paths.actual_version,
                Some(offline_archive_dir.path()),
            )
            .await
            {
                Ok((paths, vars)) => {
                    emit_log_message(
                        &app_handle,
                        MessageLevel::Success,
                        rust_i18n::t!("gui.offline.tools_configured").to_string(),
                    );
                    (paths, vars)
                }
                Err(err) => {
                    let error_msg =
                        rust_i18n::t!("gui.offline.tools_setup_failed", error = err.to_string())
                            .to_string();
                    error!("{}", error_msg);
                    // `setup_tools` classifies its own failures where it can.
                    emit_installation_event(
                        &app_handle,
                        InstallationProgress {
                            stage: InstallationStage::Error,
                            percentage: 0,
                            message: rust_i18n::t!("gui.offline.tools_config_failed").to_string(),
                            detail: Some(error_msg.clone()),
                            version: Some(idf_version.clone()),
                        },
                    );
                    telemetry::note_failure_if_absent(
                        ErrorKind::Unknown,
                        FailureClass::Unknown,
                        Some(FailureStage::Tools),
                        format!("could not set up the tools: {}", err),
                    );
                    set_installation_status(&app_handle, false)?;
                    return Err(error_msg);
                }
            };

            // Post-install configuration
            emit_installation_event(
                &app_handle,
                InstallationProgress {
                    stage: InstallationStage::Configure,
                    percentage: version_progress_end - 5,
                    message: rust_i18n::t!("gui.offline.finalizing").to_string(),
                    detail: Some(rust_i18n::t!("gui.offline.completing_setup").to_string()),
                    version: Some(idf_version.clone()),
                },
            );

            idf_im_lib::single_version_post_install(
                paths.activation_script_path.to_string_lossy().as_ref(),
                paths.idf_path.to_string_lossy().as_ref(),
                &paths.actual_version,
                paths.tool_install_directory.to_string_lossy().as_ref(),
                export_paths,
                paths.python_venv_path.to_str(),
                Some(export_vars),
                &paths.python_path.to_string_lossy(),
                false, // create_cmd_bat
                true,  // is_offline_install
                true,  // is_gui
            );

            emit_log_message(
                &app_handle,
                MessageLevel::Success,
                rust_i18n::t!("gui.offline.version_configured", version = idf_version).to_string(),
            );
        }

        // Save IDE configuration
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Configure,
                percentage: ((archive_index * 90 + 88) / total_archives) as u32,
                message: rust_i18n::t!("gui.offline.saving_ide_config").to_string(),
                detail: Some(rust_i18n::t!("gui.offline.updating_settings").to_string()),
                version: None,
            },
        );

        let ide_conf_path_tmp =
            PathBuf::from(&settings.esp_idf_json_path.clone().unwrap_or_default());
        debug!("IDE configuration path: {}", ide_conf_path_tmp.display());

        match ensure_path(ide_conf_path_tmp.to_str().unwrap()) {
            Ok(_) => {
                emit_log_message(
                    &app_handle,
                    MessageLevel::Info,
                    rust_i18n::t!("gui.offline.ide_dir_created").to_string(),
                );
            }
            Err(err) => {
                let error_msg =
                    rust_i18n::t!("gui.offline.ide_dir_failed", error = err.to_string())
                        .to_string();
                error!("{}", error_msg);
                let (kind, class) = telemetry::classify_fs_failure_message(&err.to_string());
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.offline.ide_config_failed").to_string(),
                        detail: Some(error_msg.clone()),
                        version: None,
                    },
                );
                telemetry::note_failure(
                    kind,
                    class,
                    Some(FailureStage::Configure),
                    format!("could not create the eim_idf.json directory: {}", err),
                    Vec::new(),
                );
                set_installation_status(&app_handle, false)?;
                return Err(error_msg);
            }
        }

        match settings.save_esp_ide_json() {
            Ok(_) => {
                emit_log_message(
                    &app_handle,
                    MessageLevel::Success,
                    rust_i18n::t!("gui.offline.ide_config_saved").to_string(),
                );
                debug!("IDE configuration saved.");
            }
            Err(err) => {
                let error_msg = rust_i18n::t!(
                    "gui.offline.ide_config_save_failed_detail",
                    error = err.to_string()
                )
                .to_string();
                error!("{}", error_msg);
                let (kind, class) = telemetry::classify_fs_failure_message(&err.to_string());
                emit_installation_event(
                    &app_handle,
                    InstallationProgress {
                        stage: InstallationStage::Error,
                        percentage: 0,
                        message: rust_i18n::t!("gui.offline.ide_config_save_failed").to_string(),
                        detail: Some(error_msg.clone()),
                        version: None,
                    },
                );
                telemetry::note_failure(
                    kind,
                    class,
                    Some(FailureStage::Configure),
                    format!("could not save eim_idf.json: {}", err),
                    Vec::new(),
                );
                set_installation_status(&app_handle, false)?;
                return Err(error_msg);
            }
        }

        emit_log_message(
            &app_handle,
            MessageLevel::Success,
            rust_i18n::t!(
                "gui.offline.archive_processed",
                name = get_file_name(archive),
                current = archive_index + 1,
                total = total_archives
            )
            .to_string(),
        );
    }

    // Final completion
    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Complete,
            percentage: 100,
            message: rust_i18n::t!("gui.offline.completed").to_string(),
            detail: Some(
                rust_i18n::t!("gui.offline.processed_archives", count = total_archives).to_string(),
            ),
            version: None,
        },
    );

    emit_log_message(
        &app_handle,
        MessageLevel::Success,
        rust_i18n::t!("gui.offline.all_completed").to_string(),
    );

    // Clear installation flag
    set_installation_status(&app_handle, false)?;

    Ok(())
}

async fn platform_archives() -> Result<Vec<OfflineArchive>, String> {
    // Reuse the app's runtime platform detection (consistent with online tool
    // selection). None => no offline build for this platform.
    let platform = match idf_im_lib::offline_installer::current_offline_platform() {
        Some(p) => p,
        None => return Ok(vec![]),
    };
    let entries =
        idf_im_lib::offline_installer::fetch_offline_archive_manifest(OFFLINE_MANIFEST_URL).await?;

    let mut archives: Vec<OfflineArchive> = entries
        .into_iter()
        .filter(|e| e.status == "success" && e.platform == platform)
        .map(|e| OfflineArchive {
            url: format!("{}{}", OFFLINE_ARCHIVE_BASE_URL, e.filename),
            version: e.version,
            platform: e.platform,
            filename: e.filename,
            size: e.size,
        })
        .collect();

    archives.sort_by(
        |a, b| match (is_stable_version(&a.version), is_stable_version(&b.version)) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            _ => compare_versions(&b.version, &a.version),
        },
    );
    Ok(archives)
}

/// Lists the offline packages available for the running platform.
/// Empty => no offline build for this OS/arch (e.g. windows-aarch64); the GUI
/// should steer the user to expert install.
#[tauri::command]
pub async fn get_offline_archives(_app_handle: AppHandle) -> Result<Vec<OfflineArchive>, String> {
    platform_archives().await
}

/// Lists available drive roots on Windows (e.g. `["C:", "D:"]`).
/// Returns an empty list on non-Windows platforms (drive selection is hidden there).
#[tauri::command]
pub fn get_available_drives() -> Vec<String> {
    if std::env::consts::OS != "windows" {
        return vec![];
    }
    let mut drives = Vec::new();
    for letter in b'C'..=b'Z' {
        // A: and B: are floppy disks
        let root = format!("{}:\\", letter as char);
        if std::path::Path::new(&root).exists() {
            drives.push(format!("{}:", letter as char));
        }
    }
    drives
}

/// Snapshot of the install-location settings we temporarily rewrite for a
/// drive override, so they can be restored afterwards. NOTE: `esp_idf_json_path`
/// (the registry) and `activation_script_path_override` are intentionally NOT
/// here — they stay on the default drive so version management keeps working.
#[derive(Clone)]
struct OriginalInstallPaths {
    path: Option<PathBuf>,
    tool_install_folder_name: Option<String>,
    tool_download_folder_name: Option<String>,
}

/// Rewrites only the drive letter of `path` + the two tool-folder names, so the
/// IDF dir, version dir, tool download dir and tool install dir all land on the
/// chosen drive. Returns the previous values for later restore.
fn apply_drive_override(
    app_handle: &AppHandle,
    drive: &str,
) -> Result<OriginalInstallPaths, String> {
    let current = get_settings_non_blocking(app_handle)?;
    let original = OriginalInstallPaths {
        path: current.path.clone(),
        tool_install_folder_name: current.tool_install_folder_name.clone(),
        tool_download_folder_name: current.tool_download_folder_name.clone(),
    };

    let drive = drive.to_string();
    update_settings(app_handle, move |settings| {
        if let Some(p) = settings.path.as_ref().and_then(|p| p.to_str()) {
            settings.path = Some(PathBuf::from(swap_windows_drive(p, &drive)));
        }
        if let Some(v) = settings.tool_install_folder_name.clone() {
            settings.tool_install_folder_name = Some(swap_windows_drive(&v, &drive));
        }
        if let Some(v) = settings.tool_download_folder_name.clone() {
            settings.tool_download_folder_name = Some(swap_windows_drive(&v, &drive));
        }
    })?;

    Ok(original)
}

fn restore_install_paths(app_handle: &AppHandle, orig: OriginalInstallPaths) -> Result<(), String> {
    update_settings(app_handle, move |settings| {
        settings.path = orig.path.clone();
        settings.tool_install_folder_name = orig.tool_install_folder_name.clone();
        settings.tool_download_folder_name = orig.tool_download_folder_name.clone();
    })
}

/// Bridges the library's `DownloadProgress` (std mpsc) onto the
/// `installation-progress` channel as the Download stage (0-100%).
async fn download_archive_with_progress(
    app_handle: &AppHandle,
    archive: &OfflineArchive,
    dest_dir: &str,
) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<idf_im_lib::DownloadProgress>();

    let handle = app_handle.clone();
    let version = archive.version.clone();
    let total_size = archive.size;

    let progress_thread = tokio::task::spawn_blocking(move || {
        let mut last_pct: i32 = -1;
        while let Ok(msg) = rx.recv() {
            match msg {
                idf_im_lib::DownloadProgress::Start(_) => {
                    emit_installation_event(
                        &handle,
                        InstallationProgress {
                            stage: InstallationStage::Download,
                            percentage: 0,
                            message: rust_i18n::t!("gui.simple_offline.downloading").to_string(),
                            detail: Some(
                                rust_i18n::t!(
                                    "gui.simple_offline.download_detail",
                                    size = format_bytes(total_size)
                                )
                                .to_string(),
                            ),
                            version: Some(version.clone()),
                        },
                    );
                }
                idf_im_lib::DownloadProgress::Progress(downloaded, total) => {
                    let total = if total > 0 { total } else { total_size.max(1) };
                    let pct = ((downloaded.min(total) * 100) / total) as i32;
                    if pct != last_pct {
                        last_pct = pct;
                        emit_installation_event(
                            &handle,
                            InstallationProgress {
                                stage: InstallationStage::Download,
                                percentage: pct.clamp(0, 100) as u32,
                                message: rust_i18n::t!("gui.simple_offline.downloading")
                                    .to_string(),
                                detail: Some(
                                    rust_i18n::t!(
                                        "gui.simple_offline.download_progress",
                                        downloaded = format_bytes(downloaded),
                                        total = format_bytes(total)
                                    )
                                    .to_string(),
                                ),
                                version: Some(version.clone()),
                            },
                        );
                    }
                }
                idf_im_lib::DownloadProgress::Indeterminate(downloaded) => {
                    emit_installation_event(
                        &handle,
                        InstallationProgress {
                            stage: InstallationStage::Download,
                            percentage: 0,
                            message: rust_i18n::t!("gui.simple_offline.downloading").to_string(),
                            detail: Some(format_bytes(downloaded)),
                            version: Some(version.clone()),
                        },
                    );
                }
                idf_im_lib::DownloadProgress::Complete => {
                    emit_installation_event(
                        &handle,
                        InstallationProgress {
                            stage: InstallationStage::Download,
                            percentage: 100,
                            message: rust_i18n::t!("gui.simple_offline.download_complete")
                                .to_string(),
                            detail: None,
                            version: Some(version.clone()),
                        },
                    );
                }
                idf_im_lib::DownloadProgress::Error(e) => {
                    emit_log_message(&handle, MessageLevel::Error, e);
                }
                _ => {}
            }
        }
    });

    let result = idf_im_lib::download_file_and_rename(
        &archive.url,
        dest_dir,
        Some(tx), // dropped inside the fn when it returns -> receiver thread ends
        Some(&archive.filename),
        3,
    )
    .await;

    let _ = progress_thread.await;

    result.map_err(|e| {
        let msg = rust_i18n::t!(
            "gui.simple_offline.download_failed_detail",
            error = e.to_string()
        )
        .to_string();
        // Downloading the offline package: the mirror or the user's connection,
        // unless the cache directory itself is the problem.
        let kind = match ErrorKind::from_message(&e.to_string()) {
            k @ (ErrorKind::DiskSpace | ErrorKind::Permission) => k,
            _ => ErrorKind::Network,
        };
        emit_installation_event(
            app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.simple_offline.download_failed").to_string(),
                detail: Some(msg.clone()),
                version: Some(archive.version.clone()),
            },
        );
        telemetry::note_failure_kind(
            kind,
            Some(FailureStage::Download),
            format!("offline archive download failed: {}", e),
        );
        msg
    })
}

/// Non-Windows prerequisite + Python pre-check, run BEFORE downloading.
///
/// On Windows the offline pipeline installs git/python FROM the archive, so the
/// archive must be downloaded first. On macOS/Linux it can only *verify* them,
/// and doing that after a multi-GB download is a poor experience — so we run the
/// same verification up-front and fail fast. Mirrors the non-Windows branch of
/// `start_offline_installation` (same i18n keys); emits events only on failure.
fn precheck_posix_prerequisites(app_handle: &AppHandle) -> Result<(), String> {
    let prereq_result = super::prerequisites::check_prerequisites_respecting_skip(app_handle)
        .map_err(|err| {
            let msg = rust_i18n::t!(
                "gui.system_dependencies.verification_error",
                error = err.clone()
            )
            .to_string();
            emit_installation_event(
                app_handle,
                InstallationProgress {
                    stage: InstallationStage::Error,
                    percentage: 0,
                    message: rust_i18n::t!("gui.offline.prerequisites_check_failed").to_string(),
                    detail: Some(msg.clone()),
                    version: None,
                },
            );
            telemetry::note_failure_kind(
                ErrorKind::PrerequisiteCheckFailed,
                Some(FailureStage::Prerequisites),
                format!("prerequisite check could not run: {}", err),
            );
            msg
        })?;

    if prereq_result.shell_failed || !prereq_result.can_verify {
        let msg = if prereq_result.shell_failed {
            rust_i18n::t!("gui.system_dependencies.shell_verification_failed").to_string()
        } else {
            rust_i18n::t!(
                "gui.system_dependencies.verification_error",
                error = "unknown"
            )
            .to_string()
        };
        emit_installation_event(
            app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.offline.prerequisites_check_failed").to_string(),
                detail: Some(msg.clone()),
                version: None,
            },
        );
        telemetry::note_failure_kind(
            ErrorKind::PrerequisiteCheckFailed,
            Some(FailureStage::Prerequisites),
            if prereq_result.shell_failed {
                "prerequisite check failed: shell could not be invoked"
            } else {
                "prerequisite check failed: cannot verify"
            },
        );
        return Err(msg);
    }

    let missing: Vec<String> = prereq_result
        .missing
        .into_iter()
        .map(|p| p.to_string())
        .collect();
    if !missing.is_empty() {
        let msg = rust_i18n::t!(
            "gui.offline.missing_prerequisites",
            items = missing.join(", ")
        )
        .to_string();
        emit_installation_event(
            app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: rust_i18n::t!("gui.offline.prerequisites_missing").to_string(),
                detail: Some(msg.clone()),
                version: None,
            },
        );
        telemetry::note_failure(
            ErrorKind::DependencyMissing,
            FailureClass::Environment,
            Some(FailureStage::Prerequisites),
            format!("missing prerequisites: {}", missing.join(", ")),
            missing.clone(),
        );
        return Err(msg);
    }

    // Python sanity check — user sees check name + hint; raw output logged only.
    let mut python_sane = true;
    for result in &idf_im_lib::python_utils::python_sanity_check(None, true) {
        if !result.passed {
            python_sane = false;
            let name = rust_i18n::t!(result.check.display_key()).to_string();
            let hint =
                rust_i18n::t!(result.check.hint_key_for_os(std::env::consts::OS)).to_string();
            warn!("[FAIL] {}: {}", name, result.message);
            emit_log_message(
                app_handle,
                MessageLevel::Warning,
                format!("{} — {}", name, hint),
            );
        }
    }
    if !python_sane {
        let msg = rust_i18n::t!("gui.offline.python_check_failed").to_string();
        emit_installation_event(
            app_handle,
            InstallationProgress {
                stage: InstallationStage::Error,
                percentage: 0,
                message: msg.clone(),
                detail: Some(rust_i18n::t!("gui.offline.python_not_configured").to_string()),
                version: None,
            },
        );
        telemetry::note_failure_kind(
            ErrorKind::Python,
            Some(FailureStage::Python),
            "python sanity check failed",
        );
        return Err(msg);
    }

    Ok(())
}

/// Simple installation via the offline package.
///
/// 1. Resolve the `.zst` for `version` on the current platform.
/// 2. Download it to the persistent cache (skipped if a complete copy with the
///    expected byte size is already present).
/// 3. Optionally (Windows only) relocate IDF + tools to another drive by
///    rewriting the drive letter of `path`/tool folders for the duration of the
///    install, restoring defaults afterwards (registry + activation scripts stay
///    on the default drive).
/// 4. Hand the archive to the existing, e2e-tested offline pipeline.
///
/// Returns the on-disk archive path so the GUI can offer to keep or delete it.
#[tauri::command]
pub async fn start_simple_offline_setup(
    app_handle: AppHandle,
    version: String,
    drive: Option<String>,
) -> Result<String, String> {
    telemetry_session::reclaim_leaked_session(&app_handle);
    let ctx = telemetry_session::begin(&app_handle, InstallMode::Simple);
    let result = run_simple_offline_setup(app_handle.clone(), version, drive).await;
    telemetry_session::finish(&app_handle, ctx, &result);
    result
}

async fn run_simple_offline_setup(
    app_handle: AppHandle,
    version: String,
    drive: Option<String>,
) -> Result<String, String> {
    update_settings(&app_handle, |settings| settings.python_executable = None)?;
    let platform = idf_im_lib::offline_installer::current_offline_platform()
        .unwrap_or_else(|| "unsupported".to_string());

    let archives: Vec<OfflineArchive> = platform_archives().await?;
    let archive = archives
        .into_iter()
        .find(|a| a.version == version)
        .ok_or_else(|| {
            rust_i18n::t!(
                "gui.simple_offline.no_archive_for_version",
                version = version.clone(),
                platform = platform.clone()
            )
            .to_string()
        })?;

    // Non-Windows: verify prerequisites + Python BEFORE downloading several GB.
    // (Windows installs these from the archive, so it must download first.)
    if std::env::consts::OS != "windows" {
        precheck_posix_prerequisites(&app_handle)?;
    }

    let cache_dir = get_offline_archive_cache_dir()?;
    let archive_path = cache_dir.join(&archive.filename);
    let archive_path_str = archive_path.to_string_lossy().to_string();

    emit_installation_event(
        &app_handle,
        InstallationProgress {
            stage: InstallationStage::Download,
            percentage: 0,
            message: rust_i18n::t!(
                "gui.simple_offline.preparing_download",
                version = version.clone()
            )
            .to_string(),
            detail: Some(archive.filename.clone()),
            version: Some(version.clone()),
        },
    );

    // Reuse a previously downloaded archive when it is fully present.
    let already_present = std::fs::metadata(&archive_path)
        .map(|m| m.len() == archive.size)
        .unwrap_or(false);

    if already_present {
        emit_log_message(
            &app_handle,
            MessageLevel::Info,
            rust_i18n::t!(
                "gui.simple_offline.using_cached",
                path = archive_path_str.clone()
            )
            .to_string(),
        );
        emit_installation_event(
            &app_handle,
            InstallationProgress {
                stage: InstallationStage::Download,
                percentage: 100,
                message: rust_i18n::t!("gui.simple_offline.archive_ready").to_string(),
                detail: Some(archive_path_str.clone()),
                version: Some(version.clone()),
            },
        );
    } else {
        download_archive_with_progress(&app_handle, &archive, cache_dir.to_str().unwrap()).await?;
        if let Ok(m) = std::fs::metadata(&archive_path) {
            if m.len() != archive.size {
                let raw = format!(
                    "Downloaded archive size mismatch for {}: expected {}, got {}",
                    archive.filename,
                    archive.size,
                    m.len()
                );
                telemetry::note_failure_kind(
                    ErrorKind::ArchiveInvalid,
                    Some(FailureStage::Download),
                    raw.clone(),
                );
                return Err(raw);
            }
        }
    }

    // Windows-only: relocate IDF + tools to a different drive for THIS install.
    let restore_after = if std::env::consts::OS == "windows" {
        match drive.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
            Some(d) => {
                emit_log_message(
                    &app_handle,
                    MessageLevel::Info,
                    rust_i18n::t!("gui.simple_offline.using_drive", drive = d).to_string(),
                );
                Some(apply_drive_override(&app_handle, d)?)
            }
            None => None,
        }
    } else {
        None
    };

    // Hand off to the existing offline pipeline (single archive, default path
    // = current settings, which we may have just drive-swapped). Calls the
    // inner function, not the command, so this stays one telemetry session.
    let install_result = run_offline_installation(
        app_handle.clone(),
        vec![archive_path_str.clone()],
        String::new(),
    )
    .await;

    // Always restore the default install location after a drive override so the
    // next default install goes back to the standard drive.
    if let Some(orig) = restore_after {
        if let Err(e) = restore_install_paths(&app_handle, orig) {
            warn!(
                "Failed to restore default install paths after drive override: {}",
                e
            );
        }
    }

    install_result?;
    Ok(archive_path_str)
}

/// Deletes a downloaded offline archive (the post-install "delete" choice).
#[tauri::command]
pub fn delete_offline_archive(path: String) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    if p.exists() {
        std::fs::remove_file(p).map_err(|e| format!("Failed to delete archive: {}", e))?;
    }
    Ok(())
}
