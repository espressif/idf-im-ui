use anyhow::Result;
use idf_im_lib::git_tools::ProgressMessage;
use idf_im_lib::idf_features::get_requirements_json_url;
use idf_im_lib::idf_features::FeatureInfo;
use idf_im_lib::idf_features::RequirementsMetadata;
use idf_im_lib::idf_tools::get_tools_export_vars_from_list;
use idf_im_lib::idf_tools::ToolsFile;
use idf_im_lib::offline_installer::copy_components_from_offline_archive;
use idf_im_lib::offline_installer::copy_idf_from_offline_archive;
use idf_im_lib::offline_installer::install_prerequisites_offline;
use idf_im_lib::offline_installer::merge_requirements_files;
use idf_im_lib::offline_installer::use_offline_archive;
use idf_im_lib::python_utils::{selected_python_executable, PythonEnvOptions};
use idf_im_lib::settings::Settings;
use idf_im_lib::telemetry::{self, ErrorKind, FailureStage};
use idf_im_lib::tool_selection::fetch_tools_file;
use idf_im_lib::tool_selection::get_tool_names;
use idf_im_lib::tool_selection::get_tools_json_url;
use idf_im_lib::tool_selection::read_tools_file;
use idf_im_lib::utils::copy_dir_contents;
use idf_im_lib::{ensure_path, DownloadProgress};
use indicatif::{ProgressBar, ProgressState, ProgressStyle};
use log::{debug, error, info, warn};
use rust_i18n::t;
use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;
use std::{
    fmt::Write,
    fs::{self},
    path::{Path, PathBuf},
};
use tempfile::TempDir;

// maybe move the default values to the config too?
const DEFAULT_TOOLS_DOWNLOAD_FOLDER: &str = "dist";
const DEFAULT_TOOLS_INSTALL_FOLDER: &str = "tools";
const DEFAULT_TOOLS_JSON_LOCATION: &str = "tools/tools.json";

use crate::cli::helpers::{
    create_progress_bar, generic_confirm, generic_input, generic_select_index,
    update_progress_bar_number,
};

use crate::cli::prompts::*;

async fn select_targets_and_versions(mut config: Settings) -> Result<Settings, String> {
    if (config.wizard_all_questions.unwrap_or_default()
        || config.target.is_none()
        || config.is_default("target"))
        && config.non_interactive == Some(false)
    {
        config.target = Some(select_target().await?);
    }
    let target = config.target.clone().unwrap_or_default();
    debug!(
        "{}",
        t!("wizard.debug.target.selected", target = target.join(", "))
    );

    // here the non-interactive flag is passed to the inner function
    if config.wizard_all_questions.unwrap_or_default()
        || config.idf_versions.is_none()
        || config.is_default("idf_versions")
    {
        config.idf_versions =
            Some(select_idf_version(&target[0], config.non_interactive.unwrap_or_default()).await?);
        // TODO: handle multiple targets
    }
    let idf_versions = config.idf_versions.clone().unwrap_or_default();
    debug!(
        "{}",
        t!(
            "wizard.debug.idf_version.selected",
            version = idf_versions.join(", ")
        )
    );

    Ok(config)
}

pub struct DownloadConfig {
    pub idf_path: String,
    pub repo_stub: Option<String>,
    pub idf_version: String,
    pub idf_mirror: Option<String>,
    pub recurse_submodules: Option<bool>,
    pub non_interactive: Option<bool>,
}

pub enum DownloadError {
    PathCreationFailed(String),
    DownloadFailed(String),
    UserCancelled,
}

fn handle_download_error(err: String) -> Result<(), DownloadError> {
    let err_string = err;
    if err_string.contains("exists") || err_string.contains("not empty") {
        match generic_confirm("wizard.idf_path_exists.prompt") {
            Ok(true) => Ok(()),
            Ok(false) => Err(DownloadError::UserCancelled),
            Err(e) => Err(DownloadError::DownloadFailed(e.to_string())),
        }
    } else {
        Err(DownloadError::DownloadFailed(err_string))
    }
}

pub fn download_idf(config: DownloadConfig) -> Result<(), DownloadError> {
    idf_im_lib::ensure_path(&config.idf_path)
        .map_err(|err| DownloadError::PathCreationFailed(err.to_string()))?;

    let (tx, rx) = mpsc::channel();

    // Spawn a thread to handle progress bar updates
    let handle = thread::spawn(move || {
        let mut progress_bar = create_progress_bar();

        loop {
            match rx.recv() {
                Ok(ProgressMessage::Finish) => {
                    update_progress_bar_number(&progress_bar, 100);
                    progress_bar.finish();
                    progress_bar = create_progress_bar();
                }
                Ok(ProgressMessage::Update(value)) => {
                    update_progress_bar_number(&progress_bar, value);
                }
                Ok(ProgressMessage::SubmoduleUpdate((name, value))) => {
                    let message = t!(
                        "wizard.debug.submodule.progress",
                        name = name,
                        progress = value
                    );
                    progress_bar.set_message(message);
                    progress_bar.set_position(value);
                }
                Ok(ProgressMessage::SubmoduleFinish(name)) => {
                    let message = format!("{}: {}", name, 100);
                    progress_bar.set_message(message);
                    progress_bar.finish();
                    info!("{}: {}", t!("wizard.idf.submodule_finish"), name);
                    progress_bar = create_progress_bar();
                }
                Err(_) => {
                    break;
                }
            }
        }
    });

    info!("{}", t!("wizard.idf.cloning"));

    match idf_im_lib::git_tools::get_esp_idf(
        &config.idf_path,
        config.repo_stub.as_deref(),
        &config.idf_version,
        config.idf_mirror.as_deref(),
        config.recurse_submodules.unwrap_or_default(),
        tx,
    ) {
        Ok(_) => {
            debug!("{}", t!("wizard.idf.success"));
            match handle.join() {
                Ok(_) => {
                    debug!("{}", t!("wizard.idf.progress_bar.join"));
                }
                Err(_err) => {
                    error!("{}", t!("wizard.idf.progress_bar.error"));
                }
            }
            Ok(())
        }
        Err(err) => {
            if config.non_interactive == Some(true) {
                // No user to prompt in non-interactive mode. Preserve the
                // idempotent "already exists" behaviour, but surface real
                // download/network failures instead of silently continuing
                // (which previously masked the cause with downstream errors).
                if (err.contains("exists") && !err.contains("does not exist"))
                    || err.contains("not empty")
                {
                    warn!(
                        "The install directory is already there, so installation continues. If a later step fails, choose another directory or run eim fix. {}",
                        err
                    );
                    Ok(())
                } else {
                    Err(DownloadError::DownloadFailed(err))
                }
            } else {
                handle_download_error(err)
            }
        }
    }
}

fn setup_directory(
    wizard_all_questions: Option<bool>,
    base_path: &Path,
    config_field: &mut Option<String>,
    prompt_key: &str,
    default_name: &str,
) -> Result<PathBuf, String> {
    let mut directory = base_path.to_path_buf();

    if let Some(name) = config_field.clone() {
        directory.push(name);
    } else if wizard_all_questions.unwrap_or(false) {
        let name = generic_input(prompt_key, &format!("{}.failure", prompt_key), default_name)?;
        directory.push(&name);
        *config_field = Some(name);
    } else {
        directory.push(default_name);
        *config_field = Some(default_name.to_string());
    }

    idf_im_lib::ensure_path(&directory.display().to_string()).map_err(|err| err.to_string())?;
    Ok(directory)
}

fn get_tools_json_path(config: &mut Settings, idf_path: &Path) -> PathBuf {
    let mut tools_json_file = idf_path.to_path_buf();

    if let Some(file) = &config.tools_json_file {
        tools_json_file.push(file);
    } else if config.wizard_all_questions.unwrap_or(false) {
        let name = generic_input(
            "wizard.tools_json.prompt",
            "wizard.tools_json.prompt.failure",
            DEFAULT_TOOLS_JSON_LOCATION,
        )
        .unwrap();
        tools_json_file.push(&name);
        config.tools_json_file = Some(name);
    } else {
        tools_json_file.push(DEFAULT_TOOLS_JSON_LOCATION);
        config.tools_json_file = Some(DEFAULT_TOOLS_JSON_LOCATION.to_string());
    }

    tools_json_file
}

/// Reads the features of an existing checkout from its `tools/requirements.json`.
/// Returns `None` if the file cannot be read, so that the caller falls back to the remote file.
fn read_local_requirements(idf_path: &Path) -> Option<RequirementsMetadata> {
    let path = idf_path.join("tools").join("requirements.json");
    match RequirementsMetadata::from_file(&path) {
        Ok(files) => {
            debug!("Using features from the local file {}", path.display());
            Some(files)
        }
        Err(err) => {
            warn!(
                "Failed to read {}: {}. Falling back to the remote file.",
                path.display(),
                err
            );
            None
        }
    }
}

/// Reads the tools of an existing checkout from its tools.json (honoring a configured
/// tools.json location). Returns `None` if the file cannot be read, so that the caller falls
/// back to the remote file.
fn read_local_tools_file(config: &Settings, idf_path: &Path) -> Option<ToolsFile> {
    let path = idf_path.join(
        config
            .tools_json_file
            .as_deref()
            .unwrap_or(DEFAULT_TOOLS_JSON_LOCATION),
    );
    match read_tools_file(&path) {
        Ok(file) => {
            debug!("Using tools from the local file {}", path.display());
            Some(file)
        }
        Err(err) => {
            warn!(
                "Failed to read {}: {}. Falling back to the remote file.",
                path.display(),
                err
            );
            None
        }
    }
}

async fn download_and_extract_tools(
    config: &Settings,
    tools: &ToolsFile,
    download_dir: &Path,
    install_dir: &Path,
) -> anyhow::Result<HashMap<String, (String, idf_im_lib::idf_tools::Download)>> {
    info!(
        "{}: {:?}",
        t!("wizard.tools_download.progress"),
        download_dir.display()
    );
    let progress_bar = ProgressBar::new(0);
    progress_bar.set_style(ProgressStyle::with_template("{spinner:.green} [{elapsed_precise}] [{wide_bar:.cyan/blue}] {bytes}/{total_bytes} ({eta})").unwrap()
        .with_key("eta", |state: &ProgressState, w: &mut dyn Write| write!(w, "{:.1}s", state.eta().as_secs_f64()).unwrap())
        .progress_chars("#>-"));

    let progress_callback = move |progress: DownloadProgress| match progress {
        DownloadProgress::Progress(current, total) => {
            progress_bar.set_length(total);
            progress_bar.set_position(current);
        }
        DownloadProgress::Indeterminate(current) => {
            progress_bar.set_length(current * 2); // Set a length to allow the bar to move
            progress_bar.set_position(current);
        }
        DownloadProgress::Complete => {
            progress_bar.finish();
        }
        DownloadProgress::Error(err) => {
            progress_bar.abandon_with_message(format!("Error: {}", err));
        }
        DownloadProgress::Start(_) => {
            progress_bar.set_position(0);
        }
        DownloadProgress::Downloaded(url) => {
            if let Some(filename) = Path::new(&url).file_name().and_then(|f| f.to_str()) {
                info!(
                    "{}",
                    t!("wizard.tool.download.success", filename = filename)
                );
            }
        }
        DownloadProgress::Verified(url) => {
            if let Some(filename) = Path::new(&url).file_name().and_then(|f| f.to_str()) {
                info!("{}", t!("wizard.tool.verified", filename = filename));
            }
        }
        DownloadProgress::Extracted(url, dest) => {
            if let Some(filename) = Path::new(&url).file_name().and_then(|f| f.to_str()) {
                info!(
                    "{}",
                    t!(
                        "wizard.tool.extract.success",
                        filename = filename,
                        dest = dest
                    )
                );
            }
        }
    };

    idf_im_lib::idf_tools::setup_tools(
        tools,
        config.target.clone().unwrap(),
        download_dir,
        install_dir,
        config.mirror.as_deref(),
        progress_callback,
    )
    .await
}

/// Checks for incomplete (non-Finished) installations and interactively offers fix or delete.
/// Only called in interactive mode (non_interactive == false).
pub async fn check_and_handle_incomplete_installations(
    _settings: &Settings,
    config_path: Option<&std::path::PathBuf>,
) {
    use idf_im_lib::idf_config::{IdfConfig, InstallationStatus};
    use idf_im_lib::version_manager::{get_default_config_path, remove_single_idf_version};

    let resolved = config_path.cloned().unwrap_or_else(get_default_config_path);

    let config = match IdfConfig::from_file(&resolved) {
        Ok(c) => c,
        Err(_) => return,
    };

    let incomplete: Vec<_> = config
        .get_incomplete_installations()
        .into_iter()
        .cloned()
        .collect();
    if incomplete.is_empty() {
        return;
    }

    println!(
        "{}",
        t!("wizard.incomplete.found", count = incomplete.len())
    );

    for installation in &incomplete {
        let status_label = match installation.status {
            InstallationStatus::InProgress => t!("list.status.in_progress").to_string(),
            InstallationStatus::Failed => t!("list.status.failed").to_string(),
            InstallationStatus::BeingRepaired => t!("list.status.being_repaired").to_string(),
            InstallationStatus::Broken => t!("list.status.broken").to_string(),
            InstallationStatus::Finished => continue,
        };

        println!(
            "{}",
            t!(
                "wizard.incomplete.entry",
                name = installation.name.clone(),
                status = status_label,
                path = installation.path.clone()
            )
        );

        let options = vec![
            t!("wizard.incomplete.action.fix").to_string(),
            t!("wizard.incomplete.action.delete").to_string(),
            t!("wizard.incomplete.action.skip").to_string(),
        ];

        let choice_idx = match generic_select_index("wizard.incomplete.action_prompt", &options) {
            Ok(i) => i,
            Err(_) => continue,
        };

        match choice_idx {
            0 => {
                info!(
                    "User chose to fix incomplete installation: {}",
                    installation.name
                );
                let fix_settings =
                    match idf_im_lib::version_manager::prepare_settings_for_fix_idf_installation(
                        std::path::PathBuf::from(&installation.path),
                        Some(&resolved),
                    )
                    .await
                    {
                        Ok(s) => s,
                        Err(e) => {
                            error!("Failed to prepare fix: {}", e);
                            continue;
                        }
                    };

                match run_wizard_run(fix_settings).await {
                    Ok(_) => info!("Successfully fixed installation: {}", installation.name),
                    Err(e) => error!("Failed to fix installation {}: {}", installation.name, e),
                }
            }
            1 => match remove_single_idf_version(&installation.name, true, Some(&resolved)) {
                Ok(_) => info!("Deleted incomplete installation: {}", installation.name),
                Err(e) => error!("Failed to delete installation {}: {}", installation.name, e),
            },
            _ => {} // skip: do nothing
        }
    }
}

pub async fn run_wizard_run(mut config: Settings) -> Result<(), String> {
    debug!(
        "{}",
        t!(
            "wizard.debug.config_entering",
            config = format!("{:?}", config)
        )
    );

    let offline_mode = config.use_local_archive.is_some();
    let offline_archive_dir = if offline_mode {
        Some(TempDir::new().expect(&t!("wizard.error.create_temp_dir")))
    } else {
        None
    };
    let tool_install_directory = PathBuf::from(
        config
            .tool_install_folder_name
            .clone()
            .expect("Tools install folder not defined"),
    );

    if offline_mode {
        // only setting up temp directory if offline mode is enabled
        let archive_dir = offline_archive_dir.as_ref().unwrap();
        config = match use_offline_archive(config, archive_dir) {
            Ok(updated_config) => updated_config,
            Err(err) => {
                error!("Failed to use offline archive: {}", err);
                return Err(err);
            }
        };
        // install prerequisites offline
        if std::env::consts::OS == "windows" {
            match install_prerequisites_offline(
                archive_dir,
                tool_install_directory.clone(),
                selected_python_executable(config.python_executable.as_deref()),
            )
            .await
            {
                Ok(_) => {
                    info!("{}", t!("wizard.prerequisites.offline_install.success"));
                }
                Err(err) => {
                    return Err(t!(
                        "wizard.error.prerequisites_offline_install",
                        error = err.to_string()
                    )
                    .to_string());
                }
            }
        }
    }

    if config.skip_prerequisites_check.unwrap_or(false) {
        info!("{}", t!("wizard.prerequisites.skip_check"));
    } else {
        // Check prerequisites
        check_and_install_prerequisites(
            config.non_interactive.unwrap_or_default(),
            config.install_all_prerequisites.unwrap_or_default(),
            tool_install_directory.clone(),
        )
        .await?;
    }

    // Python sanity check
    check_and_install_python(
        config.non_interactive.unwrap_or_default(),
        config.install_all_prerequisites.unwrap_or_default(),
        config.python_version_override.clone(),
        selected_python_executable(config.python_executable.as_deref()),
        offline_mode,
        tool_install_directory.clone(),
    )
    .await?;

    if offline_mode {
        let archive_dir = offline_archive_dir.as_ref().unwrap();
        // copy IDFs
        copy_idf_from_offline_archive(archive_dir, &config)?;
        let components_dir = PathBuf::from(
            config
                .tool_install_folder_name
                .clone()
                .expect("Tools install folder not defined"),
        );
        match copy_components_from_offline_archive(
            archive_dir,
            &components_dir,
            &tool_install_directory,
        ) {
            Ok(_) => {
                info!("{}", t!("wizard.components_copy.success"));
            }
            Err(err) => {
                warn!("{}: {}", t!("wizard.components_copy.failure"), err);
                // The component will be downloaded during first build and not all of them are actually needed but most importantly this is for backward compatibility with old IDF not supporting the new component manager, so we don't want to block the installation if the copy fails
            }
        }
    }

    // select target & idf version
    config = select_targets_and_versions(config).await?;

    // mirrors select (skip in offline mode - mirrors aren't used)
    if !offline_mode {
        config = select_mirrors(config).await?;
    }

    config = select_installation_path(config)?;

    // initialize the per-version map if not already set
    if config.idf_features_per_version.is_none() {
        config.idf_features_per_version = Some(HashMap::new());
    }
    // Multiple version starts here
    let mut using_existing_idf;
    for idf_version in config.idf_versions.clone().unwrap() {
        idf_im_lib::telemetry::clear_pending_failure();
        let paths = config.get_version_paths(&idf_version).map_err(|err| {
            error!("Failed to get version paths: {}", err);
            err.to_string()
        })?;
        using_existing_idf = paths.using_existing_idf;

        config.idf_path = Some(paths.idf_path.clone());
        idf_im_lib::add_path_to_path(paths.idf_path.to_str().unwrap());

        let requirements_files = if offline_mode {
            // Merge requirements
            let requirements_dir = paths.idf_path.join("tools").join("requirements");
            if let Err(e) = merge_requirements_files(&requirements_dir) {
                error!("Failed to merge requirements: {}", e);
                continue;
            }

            let requirements_file = requirements_dir
                .join("requirements.merged.txt")
                .to_string_lossy()
                .to_string();
            let feature_info = FeatureInfo {
                name: "merged".to_string(),
                description: Some(
                    "All merged ESP-IDF features available in the offline installer".to_string(),
                ),
                optional: false,
                requirement_path: requirements_file,
            };
            RequirementsMetadata {
                version: 1,
                features: vec![feature_info],
            }
        } else if let Some(local) = using_existing_idf
            .then(|| read_local_requirements(&paths.idf_path))
            .flatten()
        {
            local
        } else {
            let req_url = get_requirements_json_url(
                config.repo_stub.clone().as_deref(),
                &idf_version.to_string(),
                config.idf_mirror.clone().as_deref(),
            );
            debug!("repo url: {} ", req_url);
            match RequirementsMetadata::from_url(&req_url) {
                Ok(files) => files,
                Err(err) => {
                    warn!(
                        "{}: {}. {}",
                        t!("wizard.requirements.read_failure"),
                        err,
                        t!("wizard.features.selection_unavailable")
                    );
                    // Missing option for feature selection should not block installation
                    // This is exceptionally important for headless run against private repos
                    RequirementsMetadata {
                        version: 1,
                        features: vec![],
                    }
                }
            }
        };

        // Check if we already have features for this version (from CLI arg or config file)
        let features = if let Some(existing) = config.get_features_for_version_if_set(&idf_version)
        {
            // Convert feature names back to FeatureInfo
            requirements_files
                .features
                .iter()
                .filter(|f| existing.contains(&f.name))
                .cloned()
                .collect()
        } else if !offline_mode {
            // Interactive selection for this version
            select_features(
                &requirements_files,
                config.non_interactive.unwrap_or_default(),
                true,
            )?
        } else {
            Vec::new() // Empty - will use defaults later
        };
        let features_names = features
            .iter()
            .map(|f| f.name.clone())
            .collect::<Vec<String>>();

        debug!(
            "{}: {}",
            t!("wizard.features.selected"),
            features_names.join(", ")
        );
        // Save to per-version map
        if let Some(ref mut per_version) = config.idf_features_per_version {
            per_version.insert(
                idf_version.clone(),
                features.iter().map(|f| f.name.clone()).collect(),
            );
        }
        let selection_tools_file = if offline_mode {
            None
        } else if let Some(local) = using_existing_idf
            .then(|| read_local_tools_file(&config, &paths.idf_path))
            .flatten()
        {
            Some(local)
        } else {
            let tools_url = get_tools_json_url(
                config.repo_stub.clone().as_deref(),
                &idf_version.to_string(),
                config.idf_mirror.clone().as_deref(),
            );

            // Try to fetch tools.json from remote first (for selection before download)
            match fetch_tools_file(&tools_url) {
                Ok(file) => Some(file),
                Err(err) => {
                    warn!(
                        "{}: {}. {}",
                        t!("wizard.tools.read_failure"),
                        err,
                        t!("wizard.tools.selection_unavailable")
                    );
                    None
                }
            }
        };

        // Only do tool selection if we got a tools.json to select from
        let selected_tools = if let Some(mut tools_file) = selection_tools_file {
            ////////////////////// IMPORTANT MODIFY CLANG TOOL TO ALWAYS BE INSTALLED //////////////////////
            // This is needed because the IDEs expect clang to be always installed
            // ninja is included as without it the users are not able to actually build the projects
            ///////////////////////////////////////////////////////////////////////////////////////////////
            for t in tools_file.tools.iter_mut() {
                if t.name.contains("clang") || t.name.contains("ninja") {
                    t.install = "always".to_string();
                    debug!("{}: {}", t!("wizard.tools_json.modify_clang"), t.name);
                }
            }
            // Check if we already have tools for this version (from CLI arg or config file)
            if let Some(existing) = config.get_tools_for_version_if_set(&idf_version) {
                // Convert tool names back to ToolSelectionInfo (validates against available tools)
                select_tools(
                    &tools_file,
                    config.non_interactive.unwrap_or_default(),
                    true,
                    config.target.as_deref(),
                    Some(&existing),
                )?
            } else {
                // Interactive selection for this version
                select_tools(
                    &tools_file,
                    config.non_interactive.unwrap_or_default(),
                    true,
                    config.target.as_deref(),
                    None,
                )?
            }
        } else {
            Vec::new() // Empty - will use defaults later
        };

        debug!(
            "{}: {}",
            t!("wizard.tools.selected"),
            selected_tools
                .iter()
                .map(|t| t.name.clone())
                .collect::<Vec<String>>()
                .join(", ")
        );
        if selected_tools.iter().any(|t| t.name.contains("qemu")) {
            let qemu_prereqs = idf_im_lib::system_dependencies::check_qemu_prerequisites();
            match qemu_prereqs {
                Ok(prereqs) if !prereqs.is_empty() => {
                    error!("{}: {:?}", t!("wizard.qemu.prerequisites.missing"), prereqs);
                    telemetry::note_missing_prerequisites(
                        "missing qemu prerequisites",
                        prereqs.iter().copied(),
                    );
                    return Err(t!("wizard.qemu.prerequisites.unmet").to_string());
                }
                Err(err) => {
                    error!("{}: {}", t!("wizard.qemu.prerequisites.check_error"), err);
                    telemetry::note_failure_kind(
                        ErrorKind::PrerequisiteCheckFailed,
                        Some(FailureStage::Prerequisites),
                        format!("qemu prerequisite check could not run: {}", err),
                    );
                    return Err(t!("wizard.qemu.prerequisites.unmet").to_string());
                }
                Ok(_) => { /* All good, continue. */ }
            }
        }

        // Save tools to per-version map
        if !selected_tools.is_empty() {
            if config.idf_tools_per_version.is_none() {
                config.idf_tools_per_version = Some(HashMap::new());
            }
            if let Some(ref mut per_version) = config.idf_tools_per_version {
                per_version.insert(idf_version.clone(), get_tool_names(&selected_tools));
            }
        }
        if offline_mode && !using_existing_idf {
            error!("THIS SHOULD NOT HAPPEN: offline mode should be using existing IDF copied from offline archive, but it seems like the IDF is not present at the expected location. This likely means that the copy from offline archive failed. Please check previous logs for any errors related to copying IDF from offline archive.");
        } else if !using_existing_idf {
            // download idf
            let download_config = DownloadConfig {
                idf_path: paths.idf_path.to_str().unwrap().to_string(),
                repo_stub: config.repo_stub.clone(),
                idf_version: idf_version.to_string(),
                idf_mirror: config.idf_mirror.clone(),
                recurse_submodules: config.recurse_submodules,
                non_interactive: config.non_interactive,
            };

            match download_idf(download_config) {
                Ok(_) => {
                    debug!("{}", t!("wizard.idf.success"));
                }
                Err(DownloadError::PathCreationFailed(err)) => {
                    error!("{} {:?}", t!("wizard.idf.path_creation_failure"), err);
                    return Err(err);
                }
                Err(DownloadError::DownloadFailed(err)) => {
                    error!("{} {:?}", t!("wizard.idf.failure"), err);
                    return Err(err);
                }
                Err(DownloadError::UserCancelled) => {
                    error!("{}", t!("wizard.idf.user_cancelled"));
                    return Err("User cancelled the operation".to_string());
                }
            }
        }
        // setup tool directories

        let tool_download_directory = setup_directory(
            config.wizard_all_questions,
            &paths.version_installation_path,
            &mut config.tool_download_folder_name,
            "wizard.tools.download.prompt",
            DEFAULT_TOOLS_DOWNLOAD_FOLDER,
        )?;

        if offline_mode {
            // copy content dist from offline_archive_dir
            copy_dir_contents(
                &offline_archive_dir.as_ref().unwrap().path().join("dist"),
                &tool_download_directory,
            )
            .map_err(|err| t!("wizard.error.copy_dist_directory", error = err.to_string()))?;
        }

        // Setup install directory
        let tool_install_directory = setup_directory(
            config.wizard_all_questions,
            &paths.version_installation_path,
            &mut config.tool_install_folder_name,
            "wizard.tools.install.prompt",
            DEFAULT_TOOLS_INSTALL_FOLDER,
        )?;

        idf_im_lib::add_path_to_path(tool_install_directory.to_str().unwrap());

        // tools_json_file

        let tools_json_file = get_tools_json_path(&mut config, &paths.idf_path);
        let validated_file = tools_json_file.to_string_lossy().to_string();

        debug!(
            "{}",
            t!(
                "wizard.debug.tools_json_file",
                path = tools_json_file.display()
            )
        );

        let mut tools = idf_im_lib::idf_tools::read_and_parse_tools_file(&validated_file)
            .map_err(|err| format!("{}: {}", t!("wizard.tools_json.unparsable"), err))?;
        ////////////////////// IMPORTANT MODIFY CLANG TOOL TO ALWAYS BE INSTALLED //////////////////////
        // This is needed because the IDEs expect clang to be always installed
        // ninja is included as without it the users are not able to actually build the projects
        ///////////////////////////////////////////////////////////////////////////////////////////////
        for t in tools.tools.iter_mut() {
            if t.name.contains("clang") || t.name.contains("ninja") {
                t.install = "always".to_string();
                debug!("{}: {}", t!("wizard.tools_json.modify_clang"), t.name);
            }
        }
        if let Some(ref per_version) = config.idf_tools_per_version {
            if let Some(selected_tool_names) = per_version.get(&idf_version) {
                info!(
                    "{}: {}",
                    t!("wizard.tools.filtering.selected_tools"),
                    selected_tool_names.join(", ")
                );
                tools.tools.retain(|tool| {
                    // Always include "always" install tools
                    tool.install == "always" ||
                        // Include user-selected optional tools
                        selected_tool_names.contains(&tool.name)
                });

                info!(
                    "Filtered to {} tools based on user selection for {}",
                    tools.tools.len(),
                    idf_version
                );
            }
        } else {
            tools.tools.retain(|tool| {
                tool.install == "always" ||
                // Include user-selected optional tools
                selected_tools.iter().any(|t| t.name == tool.name)
            });
        }

        if tools
            .tools
            .iter()
            .find(|&x| x.name.contains("qemu"))
            .is_some()
        {
            let qemu_prereqs = idf_im_lib::system_dependencies::check_qemu_prerequisites();
            match qemu_prereqs {
                Ok(prereqs) if !prereqs.is_empty() => {
                    error!("{}: {:?}", t!("wizard.qemu.prerequisites.missing"), prereqs);
                    telemetry::note_missing_prerequisites(
                        "missing qemu prerequisites",
                        prereqs.iter().copied(),
                    );
                    return Err(t!("wizard.qemu.prerequisites.unmet").to_string());
                }
                Err(err) => {
                    error!("{}: {}", t!("wizard.qemu.prerequisites.check_error"), err);
                    telemetry::note_failure_kind(
                        ErrorKind::PrerequisiteCheckFailed,
                        Some(FailureStage::Prerequisites),
                        format!("qemu prerequisite check could not run: {}", err),
                    );
                    return Err(t!("wizard.qemu.prerequisites.unmet").to_string());
                }
                Ok(_) => { /* All good, continue. */ }
            }
        }
        debug!(
            "{}: {}",
            t!("wizard.tools.to_install"),
            tools
                .tools
                .iter()
                .map(|t| t.name.clone())
                .collect::<Vec<String>>()
                .join(", ")
        );

        let installed_tools_list = match download_and_extract_tools(
            &config,
            &tools,
            &tool_download_directory,
            &tool_install_directory,
        )
        .await
        {
            Ok(list) => {
                info!(
                    "{}: {}",
                    t!("wizard.tools.downloaded"),
                    tools_json_file.display()
                );
                list
            }
            Err(err) => {
                error!("Failed to download and extract tools: {}", err);
                return Err(err.to_string());
            }
        };
        if config.cleanup.unwrap_or(false) {
            // remove tool download directory
            match fs::remove_dir_all(&tool_download_directory) {
                Ok(_) => {
                    info!(
                        "{}: {}",
                        t!("wizard.tools.cleanup.success"),
                        tool_download_directory.display()
                    );
                }
                Err(err) => {
                    warn!(
                        "{}: {}. {}",
                        t!("wizard.tools.cleanup.failure"),
                        tool_download_directory.display(),
                        err
                    );
                }
            }
        }

        // `None` means the default, which is to upgrade (see `install_python_env`).
        if config.force_python_env_upgrade.unwrap_or(true) {
            info!("{}", t!("wizard.python.reusing_env_upgrade"));
        } else {
            info!("{}", t!("wizard.python.reusing_env"));
        }
        let python_env_options = PythonEnvOptions {
            pypi_mirror: &config.pypi_mirror,
            force_upgrade: config.force_python_env_upgrade,
            python_executable: selected_python_executable(config.python_executable.as_deref()),
        };
        match idf_im_lib::python_utils::install_python_env(
            &paths,
            &paths.actual_version,
            &tool_install_directory,
            &features_names,
            if offline_mode {
                Some(offline_archive_dir.as_ref().unwrap().path())
            } else {
                None
            },
            &python_env_options,
        )
        .await
        {
            Ok(_) => {
                info!("{}", t!("wizard.python.env_installed"));
            }
            Err(err) => {
                error!("Failed to install Python environment: {}", err);
                return Err(err.to_string());
            }
        };

        ensure_path(paths.python_venv_path.to_str().unwrap())
            .map_err(|err| t!("wizard.error.create_python_env", error = err.to_string()))?;

        let export_paths = idf_im_lib::idf_tools::get_tools_export_paths_from_list(
            tools.clone(),
            installed_tools_list.clone(),
            tool_install_directory.to_str().unwrap(),
        )
        .into_iter()
        .map(|p| {
            if std::env::consts::OS == "windows" {
                idf_im_lib::replace_unescaped_spaces_win(&p)
            } else {
                p
            }
        })
        .collect();
        let export_vars = get_tools_export_vars_from_list(
            tools,
            installed_tools_list,
            tool_install_directory.to_str().unwrap(),
        );
        let skip_component_installation =
            offline_mode || config.skip_components_download == Some(true);
        idf_im_lib::single_version_post_install(
            paths.activation_script_path.to_str().unwrap(),
            paths.idf_path.to_str().unwrap(),
            &paths.actual_version,
            tool_install_directory.to_str().unwrap(),
            export_paths,
            paths.python_venv_path.to_str(),
            Some(export_vars),
            &paths.python_path.to_string_lossy(),
            config.create_bat_activation_script.unwrap_or(false),
            skip_component_installation,
            false, // is_gui
        )
    }
    save_config_if_desired(&config)?;
    let ide_conf_path_tmp = PathBuf::from(&config.esp_idf_json_path.clone().unwrap_or_default());
    debug!(
        "{}",
        t!(
            "wizard.debug.ide_config_path",
            path = ide_conf_path_tmp.display()
        )
    );
    match ensure_path(ide_conf_path_tmp.to_str().unwrap()) {
        Ok(_) => (),
        Err(err) => {
            error!("Failed to create IDE configuration directory: {}", err);
            return Err(err.to_string());
        }
    }
    match config.save_esp_ide_json() {
        Ok(_) => debug!("{}", t!("wizard.debug.ide_config_saved")),
        Err(err) => {
            error!("Failed to save IDE configuration: {}", err);
            return Err(err.to_string());
        }
    };

    match std::env::consts::OS {
        "windows" => {
            println!("{}", t!("wizard.windows.finish_steps.line_1"));
            println!("{}", t!("wizard.windows.finish_steps.line_2"));
        }
        _ => {
            println!("{}", t!("wizard.posix.finish_steps.line_1"));
            println!("{}", t!("wizard.posix.finish_steps.line_2"));
            println!("{}", t!("wizard.posix.finish_steps.line_3"));
            println!("============================================");
            println!("{}:", t!("wizard.posix.finish_steps.line_4"));
            for idf_version in config.idf_versions.clone().unwrap() {
                let paths = config.get_version_paths(&idf_version).map_err(|err| {
                    error!("Failed to get version paths: {}", err);
                    err.to_string()
                })?;
                println!(
                    "       {} \"{}\"",
                    t!("wizard.posix.finish_steps.line_5"),
                    paths.activation_script.display()
                );
            }
            println!("============================================");
        }
    }
    Ok(())
}
