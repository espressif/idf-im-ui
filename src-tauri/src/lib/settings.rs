use anyhow::{anyhow, Result};
use config::{Config, ConfigError};
use log::warn;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use struct_iterable::Iterable;
use uuid::Uuid;

use crate::file_lock;
use crate::idf_config::{
    Base64Bytes, IdfConfig, IdfInstallation, InstallationStatus, IDF_CONFIG_FILE_NAME,
    IDF_CONFIG_FILE_VERSION,
};
use crate::system_dependencies::PYTHON_NAME_TO_INSTALL;
use crate::utils::{get_git_path, is_valid_idf_directory};

/// Empty `eim_idf.json` contents used when the file does not exist yet.
fn new_idf_config(git_path: String) -> IdfConfig {
    IdfConfig {
        git_path,
        idf_selected_id: String::new(),
        idf_installed: Vec::new(),
        eim_path: None,
        version: Some(IDF_CONFIG_FILE_VERSION.to_string()),
    }
}

macro_rules! merge_fields {
    ($self:expr, $other:expr, $($field:ident),*) => {
        $(
            $self.$field = $other.$field.or_else(|| $self.$field.clone());
        )*
    };
}

/// Zero bytes appended when decoding an `installation_config` blob that predates newly
/// added trailing fields. Each missing `Option` field needs one byte.
const INSTALLATION_CONFIG_PADDING: usize = 64;

// Using derive macro for Iterable
#[derive(Debug, Deserialize, Serialize, Clone, Iterable)]
#[serde(default)]
pub struct Settings {
    pub path: Option<PathBuf>,
    pub idf_path: Option<PathBuf>, // TODO: Consider removing or making computed property
    pub esp_idf_json_path: Option<String>,
    pub tool_download_folder_name: Option<String>,
    pub tool_install_folder_name: Option<String>,
    pub target: Option<Vec<String>>,
    pub idf_versions: Option<Vec<String>>,
    pub tools_json_file: Option<String>,
    pub config_file: Option<PathBuf>,
    pub config_file_save_path: Option<PathBuf>,
    pub non_interactive: Option<bool>,
    pub wizard_all_questions: Option<bool>,
    pub mirror: Option<String>,
    pub idf_mirror: Option<String>,
    pub pypi_mirror: Option<String>,
    pub recurse_submodules: Option<bool>,
    pub install_all_prerequisites: Option<bool>,
    pub idf_features: Option<Vec<String>>,
    pub idf_features_per_version: Option<HashMap<String, Vec<String>>>,
    pub idf_tools: Option<Vec<String>>,
    pub idf_tools_per_version: Option<HashMap<String, Vec<String>>>,
    pub repo_stub: Option<String>,
    pub skip_prerequisites_check: Option<bool>,
    pub version_name: Option<String>,
    pub cleanup: Option<bool>,
    pub skip_components_download: Option<bool>,
    pub python_env_folder_name: Option<String>,
    pub use_local_archive: Option<PathBuf>, // Path to a local archive for offline installation
    pub activation_script_path_override: Option<String>, // Optional override for activation script path
    pub python_version_override: Option<String>, // Optional override for Python version to install when installing prerequisites
    pub create_bat_activation_script: Option<bool>, // Whether to create a .bat activation script on Windows
    // NOTE: `Settings` is stored with bincode (positional). Only append new `Option` fields
    // here, after the last stored field, so old blobs stay readable via
    // `Settings::from_installation_config`.
    pub force_python_env_upgrade: Option<bool>,
    /// Maps version name → pre-generated installation ID, set during create_pending_esp_ide_json.
    /// Skipped during serialization so it never lands in config files.
    #[serde(skip)]
    pub pending_installation_ids: Option<HashMap<String, String>>,
}

#[derive(Debug, Clone)]
pub struct VersionPaths {
    pub idf_path: PathBuf,
    pub version_installation_path: PathBuf,
    pub tool_download_directory: PathBuf,
    pub tool_install_directory: PathBuf,
    pub python_venv_path: PathBuf,
    pub python_path: PathBuf,
    pub activation_script: PathBuf,
    pub activation_script_path: PathBuf, // Path to the activation script
    pub actual_version: String,          // This might be different from input if using existing IDF
    pub using_existing_idf: bool,        // Indicates if the IDF directory already exists
}

impl Default for Settings {
    fn default() -> Self {
        let tool_install_folder_name_value = match std::env::consts::OS {
            "windows" => "C:\\Espressif\\tools".to_string(),
            _ => dirs::home_dir()
                .unwrap()
                .join(".espressif")
                .join("tools")
                .to_str()
                .unwrap()
                .to_string(),
        };
        let tool_download_folder_name_value =
            match PathBuf::from(&tool_install_folder_name_value).parent() {
                Some(parent) => parent.join("dist").to_str().unwrap().to_string(),
                None => PathBuf::from(&tool_install_folder_name_value)
                    .join("tmp_dist")
                    .to_str()
                    .unwrap()
                    .to_string(),
            };

        let default_esp_idf_json_path_value = tool_install_folder_name_value.clone();
        let default_activation_script_path_override = tool_install_folder_name_value.clone();
        let default_path_value = if std::env::consts::OS == "windows" {
            PathBuf::from(r"C:\esp")
        } else {
            PathBuf::from(format!(
                "{}/.espressif",
                dirs::home_dir().unwrap().display()
            ))
        };
        Self {
            path: Some(default_path_value),
            idf_path: None,
            esp_idf_json_path: Some(default_esp_idf_json_path_value),
            tool_download_folder_name: Some(tool_download_folder_name_value),
            tool_install_folder_name: Some(tool_install_folder_name_value),
            target: Some(vec!["all".to_string()]),
            idf_versions: None,
            tools_json_file: Some("tools/tools.json".to_string()),
            config_file: None,
            config_file_save_path: Some(PathBuf::from("eim_config.toml")),
            non_interactive: Some(true),
            wizard_all_questions: Some(false),
            mirror: Some(
                crate::get_idf_tools_mirrors_list()
                    .first()
                    .unwrap()
                    .to_string(),
            ),
            idf_mirror: Some(crate::get_idf_mirrors_list().first().unwrap().to_string()),
            pypi_mirror: Some(crate::get_pypi_mirrors_list().first().unwrap().to_string()),
            recurse_submodules: Some(true),
            install_all_prerequisites: Some(false),
            idf_features: None,
            idf_features_per_version: None,
            idf_tools: None,
            idf_tools_per_version: None,
            repo_stub: None,
            skip_prerequisites_check: Some(false),
            version_name: None,
            cleanup: Some(false),
            skip_components_download: Some(false),
            python_env_folder_name: Some("python".to_string()),
            use_local_archive: None,
            activation_script_path_override: Some(default_activation_script_path_override),
            python_version_override: Some(PYTHON_NAME_TO_INSTALL.to_string()),
            create_bat_activation_script: Some(false),
            force_python_env_upgrade: Some(true),
            pending_installation_ids: None,
        }
    }
}

impl Settings {
    pub fn new(
        config_path: Option<PathBuf>,
        cli_settings: impl IntoIterator<Item = (String, Option<config::Value>)>,
    ) -> Result<Self, ConfigError> {
        // Start with default settings
        let mut settings = Self::default();

        // If a config file is provided, load it
        if let Some(config_path) = config_path.clone() {
            if config_path.exists() {
                log::info!("Loading config from file: {:?}", config_path);
                match settings.load(config_path.to_str().unwrap_or_default()) {
                    Ok(_) => log::info!("Config loaded successfully"),
                    Err(e) => log::warn!("Failed to load config from file: {}", e),
                }
            } else {
                log::warn!("Config file does not exist: {:?}", config_path);
            }
        }
        log::debug!("Settings after file load {:?}", settings);

        log::debug!(
            "Settings after config load - idf_features: {:?}",
            settings.idf_features
        );

        settings.apply_cli_overrides(cli_settings)?;

        // Set the config file field if not already set
        if settings.config_file.is_none() {
            settings.config_file = config_path;
        }
        log::debug!("Final settings: {:?}", settings);

        Ok(settings)
    }

    /// Applies explicitly-provided CLI values on top of the current settings, overriding
    /// whatever was there before (defaults, a loaded config file, or a recovered installation
    /// config). Fields absent from `cli_settings` (i.e. not explicitly passed on the CLI) are
    /// left untouched.
    pub fn apply_cli_overrides(
        &mut self,
        cli_settings: impl IntoIterator<Item = (String, Option<config::Value>)>,
    ) -> Result<(), ConfigError> {
        // Collect CLI settings and track which were EXPLICITLY provided (not None)
        let cli_items: Vec<_> = cli_settings.into_iter().collect();
        let mut cli_overrides: std::collections::HashSet<String> = std::collections::HashSet::new();

        let mut cli_config = Config::builder();
        for (key, value) in &cli_items {
            if let Some(v) = value {
                let v_str = v.to_string();
                // Only track as override if value is not empty and not the config key itself
                if !v_str.is_empty() && key != "config" {
                    cli_config = cli_config.set_override(key, v.clone())?;
                    cli_overrides.insert(key.clone());
                    log::debug!("CLI override detected: {} = {}", key, v_str);
                }
            }
        }

        log::debug!("CLI overrides: {:?}", cli_overrides);

        let cli_config = cli_config.build()?;
        if let Ok(cli_settings_struct) = cli_config.try_deserialize::<Settings>() {
            macro_rules! apply_if_overridden {
            ($($field:ident),*) => {
              $(
                if cli_overrides.contains(stringify!($field)) {
                  log::debug!("Applying CLI override for {}: {:?}", stringify!($field), cli_settings_struct.$field);
                  self.$field = cli_settings_struct.$field.clone();
                }
              )*
            };
          }

            apply_if_overridden!(
                path,
                idf_path,
                esp_idf_json_path,
                tool_download_folder_name,
                tool_install_folder_name,
                target,
                idf_versions,
                tools_json_file,
                config_file_save_path,
                non_interactive,
                wizard_all_questions,
                mirror,
                idf_mirror,
                pypi_mirror,
                recurse_submodules,
                install_all_prerequisites,
                idf_features,
                idf_tools,
                repo_stub,
                skip_prerequisites_check,
                version_name,
                cleanup,
                skip_components_download,
                python_env_folder_name,
                use_local_archive,
                activation_script_path_override,
                python_version_override,
                create_bat_activation_script,
                force_python_env_upgrade
            );

            if cli_overrides.contains("idf_tools") {
                self.idf_tools_per_version = None;
            }
            if cli_overrides.contains("idf_features") {
                self.idf_features_per_version = None;
            }
        }

        Ok(())
    }

    pub fn save(&self) -> Result<(), ConfigError> {
        let save_path = self
            .config_file_save_path
            .clone()
            .unwrap_or_else(|| PathBuf::from("eim_config.toml"));

        let final_path = if save_path.is_dir() {
            save_path.join("eim_config.toml")
        } else {
            save_path
        };

        if let Some(parent) = final_path.parent() {
            if !parent.exists() {
                fs::create_dir_all(parent).unwrap();
            }
        }

        let toml_value = toml::to_string(self).map_err(|e| ConfigError::Message(e.to_string()))?;
        file_lock::write_atomic(&final_path, toml_value.as_bytes())
            .map_err(|e| ConfigError::Message(e.to_string()))
    }

    pub fn load(&mut self, config_path: &str) -> Result<()> {
        let config_string = std::fs::read_to_string(config_path)?;
        let loaded_settings = toml::from_str::<Settings>(&config_string)?;
        self.merge_from(loaded_settings);

        Ok(())
    }

    fn merge_from(&mut self, other: Settings) {
        merge_fields!(
            self,
            other,
            path,
            idf_path,
            esp_idf_json_path,
            tool_download_folder_name,
            tool_install_folder_name,
            target,
            idf_versions,
            tools_json_file,
            config_file,
            config_file_save_path,
            non_interactive,
            wizard_all_questions,
            mirror,
            idf_mirror,
            pypi_mirror,
            recurse_submodules,
            install_all_prerequisites,
            idf_features,
            idf_features_per_version,
            idf_tools,
            idf_tools_per_version,
            repo_stub,
            skip_prerequisites_check,
            version_name,
            cleanup,
            skip_components_download,
            python_env_folder_name,
            use_local_archive,
            activation_script_path_override,
            python_version_override,
            create_bat_activation_script,
            force_python_env_upgrade
        );
    }

    pub fn is_default(&self, field: &str) -> bool {
        let default_settings = Settings::default();

        self.iter()
            .find(|(key, _)| *key == field)
            .map(|(_, value)| {
                default_settings
                    .iter()
                    .find(|(key, _)| *key == field)
                    .map(|(_, default_value)| {
                        // Handle type-specific comparisons
                        if let Some(val) = value.downcast_ref::<Option<PathBuf>>() {
                            if let Some(def) = default_value.downcast_ref::<Option<PathBuf>>() {
                                return val == def;
                            }
                        }
                        if let Some(val) = value.downcast_ref::<Option<String>>() {
                            if let Some(def) = default_value.downcast_ref::<Option<String>>() {
                                return val == def;
                            }
                        }
                        if let Some(val) = value.downcast_ref::<Option<Vec<String>>>() {
                            if let Some(def) = default_value.downcast_ref::<Option<Vec<String>>>() {
                                return val == def;
                            }
                        }
                        if let Some(val) = value.downcast_ref::<Option<bool>>() {
                            if let Some(def) = default_value.downcast_ref::<Option<bool>>() {
                                return val == def;
                            }
                        }
                        false // Return false if types don't match or can't be compared
                    })
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    /// Creates pending (InProgress) entries in eim_idf.json at the start of installation.
    /// Generates IDs for each version and stores them in `self.pending_installation_ids`.
    /// Existing finished entries are preserved; any entry at the same path is replaced.
    /// Call this at install start; call `save_esp_ide_json` on success.
    pub fn create_pending_esp_ide_json(&mut self) -> Result<()> {
        let json_path = PathBuf::from(self.esp_idf_json_path.clone().unwrap_or_default())
            .join(IDF_CONFIG_FILE_NAME);

        let git_path = get_git_path().map_err(|e| anyhow!("Failed to get git path: {}", e))?;

        // Load existing config under the lock so finished entries are not clobbered
        let pending_ids = IdfConfig::update_file_or_new(
            &json_path,
            true,
            || new_idf_config(git_path),
            |config| {
                let mut pending_ids = HashMap::new();
                for version in self.idf_versions.iter().flatten() {
                    let paths = self.get_version_paths(version)?;
                    let pending_path = paths.idf_path.to_string_lossy().into_owned();
                    let id = format!("esp-idf-{}", Uuid::new_v4().to_string().replace("-", ""));

                    pending_ids.insert(paths.actual_version.clone(), id.clone());

                    // Replace any existing entry at the same path; otherwise append
                    config.idf_installed.retain(|e| e.path != pending_path);
                    config.idf_installed.push(IdfInstallation {
                        id,
                        name: paths.actual_version,
                        path: pending_path,
                        idf_tools_path: paths.tool_install_directory.to_string_lossy().into_owned(),
                        activation_script: None,
                        python: None,
                        installation_config: None,
                        status: InstallationStatus::InProgress,
                    });
                }
                Ok(pending_ids)
            },
        )?;

        self.pending_installation_ids = Some(pending_ids);
        Ok(())
    }

    /// Decodes `Settings` from the bincode blob stored as `installation_config`.
    ///
    /// bincode is not self-describing: fields are read by position, and a blob written
    /// before a field was appended fails with an unexpected-EOF error instead of falling
    /// back to a default. Every `Settings` field is an `Option`, and `None` is encoded as
    /// a single `0x00` byte, so a blob that ends early is padded with zero bytes and
    /// decoded again.
    ///
    /// The padded decode is accepted only if the stored bytes are a complete record of
    /// an older layout: the padding must have been consumed as whole trailing `None`
    /// fields (so the stored bytes end exactly on a field boundary), and at least one
    /// field must come from stored data. Empty blobs and blobs
    /// truncated inside a field are rejected, so callers can fall back to defaults.
    ///
    /// This keeps old blobs readable as long as new fields are `Option`s appended at the
    /// end of the struct. Reordering, removing or inserting fields mid-struct, or adding
    /// a non-`Option` field, still breaks decoding of stored blobs.
    pub fn from_installation_config(bytes: &[u8]) -> Result<Settings> {
        if bytes.is_empty() {
            return Err(anyhow!("Installation settings are empty"));
        }
        let first_err = match bincode::deserialize::<Settings>(bytes) {
            Ok(settings) => return Ok(settings),
            Err(e) => e,
        };
        let reject = || anyhow!("Failed to deserialize installation settings: {}", first_err);

        let mut padded = bytes.to_vec();
        padded.resize(bytes.len() + INSTALLATION_CONFIG_PADDING, 0);
        let mut cursor = std::io::Cursor::new(padded.as_slice());
        let settings =
            bincode::deserialize_from::<_, Settings>(&mut cursor).map_err(|_| reject())?;
        let consumed = usize::try_from(cursor.position()).map_err(|_| reject())?;
        let missing = consumed.saturating_sub(bytes.len());
        if missing == 0 {
            return Err(reject());
        }

        // The `missing` padding bytes must be `missing` whole trailing `None` fields
        // (one byte each), and some field must have come from the stored bytes.
        let names = Self::serialized_field_names();
        if missing >= names.len() {
            return Err(reject());
        }
        let value = serde_json::to_value(&settings).map_err(|_| reject())?;
        let trailing_all_none = names[names.len() - missing..]
            .iter()
            .all(|name| value.get(*name).is_some_and(|v| v.is_null()));
        if !trailing_all_none {
            return Err(reject());
        }
        Ok(settings)
    }

    /// Names of the fields bincode writes, in declaration order (skipped fields excluded).
    fn serialized_field_names() -> Vec<&'static str> {
        Settings::default()
            .iter()
            .map(|(name, _)| name)
            .filter(|name| *name != "pending_installation_ids")
            .collect()
    }

    pub fn save_esp_ide_json(&self) -> Result<()> {
        let json_path = PathBuf::from(self.esp_idf_json_path.clone().unwrap_or_default())
            .join(IDF_CONFIG_FILE_NAME);

        // Serialize the Settings itself to binary using bincode for installation_config
        let settings_binary =
            bincode::serialize(self).map_err(|e| anyhow!("Failed to serialize settings: {}", e))?;

        let Some(versions) = &self.idf_versions else {
            return Ok(());
        };
        let new_config = || new_idf_config(get_git_path().unwrap_or_default());
        IdfConfig::update_file_or_new(&json_path, true, new_config, |idf_config| {
            for version in versions {
                let paths = self.get_version_paths(version)?;
                let installation_config = Some(Base64Bytes::new(settings_binary.clone()));

                // Look up pending ID if available, otherwise generate a new one
                let id = self
                    .pending_installation_ids
                    .as_ref()
                    .and_then(|ids| ids.get(&paths.actual_version))
                    .cloned();

                if let Some(ref existing_id) = id {
                    if idf_config.complete_installation(
                        existing_id,
                        paths.activation_script.to_string_lossy().into_owned(),
                        paths.python_path.to_string_lossy().into_owned(),
                        installation_config.clone(),
                    ) {
                        // Update selected ID to the first completed installation
                        if idf_config.idf_selected_id.is_empty() {
                            idf_config.idf_selected_id = existing_id.clone();
                        }
                        continue;
                    }
                }

                // Fallback: no pending entry found — replace same-path entry or append
                let new_id = id.unwrap_or_else(|| {
                    format!("esp-idf-{}", Uuid::new_v4().to_string().replace("-", ""))
                });
                if idf_config.idf_selected_id.is_empty() {
                    idf_config.idf_selected_id = new_id.clone();
                }
                let install_path = paths.idf_path.to_string_lossy().into_owned();
                idf_config.idf_installed.retain(|e| e.path != install_path);
                idf_config.idf_installed.push(IdfInstallation {
                    id: new_id,
                    name: paths.actual_version,
                    path: install_path,
                    idf_tools_path: paths.tool_install_directory.to_string_lossy().into_owned(),
                    activation_script: Some(paths.activation_script.to_string_lossy().into_owned()),
                    python: Some(paths.python_path.to_string_lossy().into_owned()),
                    installation_config,
                    status: InstallationStatus::Finished,
                });
            }
            Ok(())
        })
    }

    pub fn initialize_esp_ide_json(&self) -> Result<()> {
        let json_path = PathBuf::from(self.esp_idf_json_path.clone().unwrap_or_default());
        let file_path = json_path.join(IDF_CONFIG_FILE_NAME);

        if file_path.exists() {
            log::info!("ESP-IDF JSON file already exists at: {:?}", file_path);
            return Ok(());
        }

        self.save_esp_ide_json()?;

        Ok(())
    }

    /// Constructs all necessary paths for a given IDF version
    pub fn get_version_paths(&self, version: &str) -> Result<VersionPaths> {
        let base_path = self
            .path
            .as_ref()
            .ok_or_else(|| anyhow!("Base path not set"))?;

        let tool_install_folder = self
            .tool_install_folder_name
            .as_ref()
            .ok_or_else(|| anyhow!("Tool install folder name not set"))?;

        let tool_download_folder = self
            .tool_download_folder_name
            .as_ref()
            .ok_or_else(|| anyhow!("Tool download folder name not set"))?;

        let using_existing_idf = is_valid_idf_directory(base_path.to_str().unwrap_or_default());

        let (idf_path, version_installation_path, actual_version) = if using_existing_idf {
            // Using existing IDF directory
            let idf_path = base_path.clone();
            let actual_version = match self.version_name {
                Some(ref name) => name.to_string(),
                None => match crate::utils::get_commit_hash(idf_path.to_str().unwrap()) {
                    Ok(hash) => hash,
                    Err(err) => {
                        warn!("Failed to get commit hash: {}", err);
                        version.to_string()
                    }
                },
            };
            (idf_path.clone(), idf_path, actual_version)
        } else {
            // New installation
            let actual_version = match self.version_name {
                Some(ref name) => name.to_string(),
                None => version.to_string(),
            };
            let version_installation_path = base_path.join(&actual_version);
            let idf_path = version_installation_path.join("esp-idf");
            (idf_path, version_installation_path, actual_version)
        };

        let tool_download_directory = version_installation_path.join(tool_download_folder);
        let tool_install_directory = version_installation_path.join(tool_install_folder);

        let python_venv_path = tool_install_directory
            .join(self.python_env_folder_name.clone().unwrap_or_default())
            .join(&actual_version)
            .join("venv");

        let python_path = match std::env::consts::OS {
            "windows" => python_venv_path.join("Scripts").join("python.exe"),
            _ => python_venv_path.join("bin").join("python"),
        };

        let activation_script_path = PathBuf::from(
            self.activation_script_path_override
                .clone()
                .unwrap_or_default(),
        );

        let activation_script = match std::env::consts::OS {
            "windows" => activation_script_path.join(format!(
                "Microsoft.{}.PowerShell_profile.ps1",
                actual_version
            )),
            _ => activation_script_path.join(format!("activate_idf_{}.sh", actual_version)),
        };

        Ok(VersionPaths {
            idf_path,
            version_installation_path,
            tool_download_directory,
            tool_install_directory,
            python_venv_path,
            python_path,
            activation_script,
            activation_script_path,
            actual_version,
            using_existing_idf,
        })
    }

    /// Get features for a version only if explicitly set (doesn't fall back to global)
    /// Used to check if we need to prompt for selection
    pub fn get_features_for_version_if_set(&self, version: &str) -> Option<Vec<String>> {
        // First check per-version
        if let Some(per_version) = &self.idf_features_per_version {
            if let Some(features) = per_version.get(version) {
                return Some(features.clone());
            }
        }

        // Then check global (from CLI --idf-features)
        // If global is set, it applies to all versions
        if self.idf_features.is_some() {
            return self.idf_features.clone();
        }

        None // No features set, need to prompt
    }

    /// Get features for a version with fallback to required-only
    pub fn get_features_for_version(&self, version: &str) -> Vec<String> {
        self.get_features_for_version_if_set(version)
            .unwrap_or_default()
    }
    /// Get tools for a version only if explicitly set (doesn't fall back to global)
    /// Used to check if we need to prompt for selection
    pub fn get_tools_for_version_if_set(&self, version: &str) -> Option<Vec<String>> {
        // First check per-version
        if let Some(per_version) = &self.idf_tools_per_version {
            if let Some(tools) = per_version.get(version) {
                return Some(tools.clone());
            }
        }

        // Then check global (from CLI --idf-tools)
        // If global is set, it applies to all versions
        if self.idf_tools.is_some() {
            return self.idf_tools.clone();
        }

        None // No tools set, need to prompt or use defaults
    }

    /// Get tools for a version with fallback to empty (required tools will be added during installation)
    pub fn get_tools_for_version(&self, version: &str) -> Vec<String> {
        self.get_tools_for_version_if_set(version)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod installation_config_tests {
    use super::*;

    #[test]
    fn current_blob_roundtrips() {
        let settings = Settings {
            force_python_env_upgrade: Some(false),
            ..Default::default()
        };
        let bytes = bincode::serialize(&settings).unwrap();
        let decoded = Settings::from_installation_config(&bytes).unwrap();
        assert_eq!(decoded.force_python_env_upgrade, Some(false));
    }

    #[test]
    fn blob_missing_trailing_fields_decodes_with_none() {
        let settings = Settings {
            target: Some(vec!["esp32".to_string()]),
            idf_tools: Some(vec!["cmake".to_string()]),
            force_python_env_upgrade: None, // encoded as one 0x00 byte
            ..Default::default()
        };
        let mut bytes = bincode::serialize(&settings).unwrap();
        // Simulate a blob saved before the last field existed.
        bytes.pop();
        assert!(bincode::deserialize::<Settings>(&bytes).is_err());

        let decoded = Settings::from_installation_config(&bytes).unwrap();
        assert_eq!(decoded.target, Some(vec!["esp32".to_string()]));
        assert_eq!(decoded.idf_tools, Some(vec!["cmake".to_string()]));
        assert_eq!(decoded.force_python_env_upgrade, None);
    }

    #[test]
    fn legacy_blob_with_multiple_map_entries_decodes() {
        let per_version = |prefix: &str| -> HashMap<String, Vec<String>> {
            (0..8)
                .map(|i| (format!("v{}", i), vec![format!("{}{}", prefix, i)]))
                .collect()
        };
        let settings = Settings {
            idf_features_per_version: Some(per_version("feat")),
            idf_tools_per_version: Some(per_version("tool")),
            force_python_env_upgrade: None,
            ..Default::default()
        };
        let mut bytes = bincode::serialize(&settings).unwrap();
        bytes.pop(); // saved before the last field existed
        assert!(bincode::deserialize::<Settings>(&bytes).is_err());

        let decoded = Settings::from_installation_config(&bytes).unwrap();
        assert_eq!(
            decoded.idf_features_per_version,
            settings.idf_features_per_version
        );
        assert_eq!(
            decoded.idf_tools_per_version,
            settings.idf_tools_per_version
        );
        assert_eq!(decoded.force_python_env_upgrade, None);
    }

    #[test]
    fn empty_blob_is_rejected() {
        assert!(Settings::from_installation_config(&[]).is_err());
    }

    #[test]
    fn blob_truncated_inside_a_field_is_rejected() {
        let settings = Settings {
            path: Some(PathBuf::from("/some/long/path")),
            ..Default::default()
        };
        let bytes = bincode::serialize(&settings).unwrap();
        // Cut inside the first field's string payload.
        assert!(Settings::from_installation_config(&bytes[..6]).is_err());
        // Cut right after the `Some` tag of the first field.
        assert!(Settings::from_installation_config(&bytes[..1]).is_err());
    }

    #[test]
    fn serialized_field_names_match_encoding() {
        // Guards the field-name list used to validate padded decodes.
        let value = serde_json::to_value(Settings::default()).unwrap();
        let names = Settings::serialized_field_names();
        assert_eq!(value.as_object().unwrap().len(), names.len());
        assert!(names.iter().all(|n| value.get(*n).is_some()));
    }

    #[test]
    fn garbage_blob_is_rejected() {
        assert!(Settings::from_installation_config(&[0xff, 0xff, 0xff]).is_err());
    }
}

#[cfg(test)]
mod file_write_tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn save_writes_config_file_that_loads_back() -> Result<()> {
        let dir = tempdir()?;
        let settings = Settings {
            config_file_save_path: Some(dir.path().to_path_buf()),
            target: Some(vec!["esp32s3".to_string()]),
            ..Default::default()
        };
        settings.save()?;
        settings.save()?;

        let saved = fs::read_to_string(dir.path().join("eim_config.toml"))?;
        let loaded: Settings = toml::from_str(&saved)?;
        assert_eq!(loaded.target, settings.target);
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn pending_then_saved_installation_keeps_id_and_finishes() -> Result<()> {
        let dir = tempdir()?;
        let json_dir = dir.path().join("tools");
        let mut settings = Settings {
            path: Some(dir.path().join("esp")),
            esp_idf_json_path: Some(json_dir.to_string_lossy().into_owned()),
            idf_versions: Some(vec!["v5.4".to_string()]),
            ..Default::default()
        };
        settings.create_pending_esp_ide_json()?;
        settings.save_esp_ide_json()?;

        let config = IdfConfig::from_file(json_dir.join(IDF_CONFIG_FILE_NAME))?;
        assert_eq!(config.idf_installed.len(), 1);
        let installation = &config.idf_installed[0];
        assert_eq!(installation.status, InstallationStatus::Finished);
        let pending_id = settings
            .pending_installation_ids
            .as_ref()
            .and_then(|ids| ids.values().next());
        assert_eq!(pending_id, Some(&installation.id));
        assert_eq!(config.idf_selected_id, installation.id);
        Ok(())
    }
}
