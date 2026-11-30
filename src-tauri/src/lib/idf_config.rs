use anyhow::{anyhow, Context, Result};
use base64::Engine;
use log::{debug, warn};
use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use uuid::Uuid;

const CONFIG_LOCK_TIMEOUT: Duration = Duration::from_secs(10);
const CONFIG_LOCK_RETRY: Duration = Duration::from_millis(10);
const CONFIG_LOCK_STALE_AGE: Duration = Duration::from_secs(30);
const WINDOWS_RENAME_RETRIES: u32 = 10;

fn config_parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn sibling_path(path: &Path, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(IDF_CONFIG_FILE_NAME);
    config_parent_dir(path).join(format!(".{name}.{suffix}"))
}

struct ConfigFileLock(PathBuf);

impl ConfigFileLock {
    fn acquire(config_path: &Path) -> Result<Self> {
        Self::acquire_with_options(config_path, CONFIG_LOCK_TIMEOUT, CONFIG_LOCK_STALE_AGE)
    }

    fn acquire_with_options(
        config_path: &Path,
        timeout: Duration,
        stale_age: Duration,
    ) -> Result<Self> {
        let lock_path = sibling_path(config_path, "lock");
        let start = Instant::now();
        loop {
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    return Ok(Self(lock_path));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    if remove_stale_lock(&lock_path, stale_age) {
                        continue;
                    }
                }
                Err(e)
                    if e.kind() == io::ErrorKind::PermissionDenied
                        && env::consts::OS == "windows" => {}
                Err(e) => {
                    return Err(e).with_context(|| anyhow!("creating lock {}", lock_path.display()))
                }
            }
            if start.elapsed() >= timeout {
                return Err(anyhow!(
                    "Timed out waiting for lock {}",
                    lock_path.display()
                ));
            }
            thread::sleep(CONFIG_LOCK_RETRY);
        }
    }
}

impl Drop for ConfigFileLock {
    fn drop(&mut self) {
        if let Err(err) = fs::remove_file(&self.0) {
            if err.kind() != io::ErrorKind::NotFound {
                warn!("Failed to remove lock {}: {}", self.0.display(), err);
            }
        }
    }
}

fn remove_stale_lock(lock_path: &Path, stale_age: Duration) -> bool {
    let modified = match fs::metadata(lock_path).and_then(|m| m.modified()) {
        Ok(time) => time,
        Err(err) => return err.kind() == io::ErrorKind::NotFound,
    };
    if !SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= stale_age)
    {
        return false;
    }
    warn!("Removing stale config lock {}", lock_path.display());
    fs::remove_file(lock_path)
        .map(|()| true)
        .unwrap_or_else(|err| err.kind() == io::ErrorKind::NotFound)
}

fn atomic_write_file(path: &Path, contents: &[u8]) -> Result<()> {
    let temp_path = sibling_path(path, &format!("{}.tmp", Uuid::new_v4()));
    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(contents)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        // std::fs::rename replaces an existing target on Unix and Windows.
        for attempt in 0..=WINDOWS_RENAME_RETRIES {
            match fs::rename(&temp_path, path) {
                Ok(()) => return Ok(()),
                Err(e)
                    if e.kind() == io::ErrorKind::PermissionDenied
                        && env::consts::OS == "windows"
                        && attempt < WINDOWS_RENAME_RETRIES =>
                {
                    thread::sleep(CONFIG_LOCK_RETRY);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_result.with_context(|| anyhow!("writing to file {} failed", path.display()))
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
#[derive(Default)]
pub enum InstallationStatus {
    InProgress,
    Failed,
    #[default]
    Finished,
    BeingRepaired,
    Broken,
}

#[derive(Debug, Clone)]
pub struct Base64Bytes(pub Vec<u8>);

impl Base64Bytes {
    pub fn new(data: Vec<u8>) -> Self {
        Base64Bytes(data)
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.0
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

impl Serialize for Base64Bytes {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let encoded = base64::engine::general_purpose::STANDARD.encode(&self.0);
        serializer.serialize_str(&encoded)
    }
}

/// Deserialize Base64Bytes from either a base64 string OR a sequence of integers
pub fn deserialize_base64_bytes<'de, D>(deserializer: D) -> Result<Option<Base64Bytes>, D::Error>
where
    D: Deserializer<'de>,
{
    // Use serde_json::Value to handle both formats flexibly
    let value = serde_json::Value::deserialize(deserializer)?;

    match value {
        // New format: base64 string
        serde_json::Value::String(s) => base64::engine::general_purpose::STANDARD
            .decode(&s)
            .map(|v| Some(Base64Bytes(v)))
            .map_err(|e| DeError::custom(format!("Invalid base64: {}", e))),
        // Null or missing
        serde_json::Value::Null => Ok(None),
        // Unexpected type
        _ => Err(DeError::custom(
            "Expected base64 string or array of integers",
        )),
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct IdfInstallation {
    #[serde(
        rename = "activationScript",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub activation_script: Option<String>,
    pub id: String,
    #[serde(rename = "idfToolsPath")]
    pub idf_tools_path: String,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    #[serde(
        rename = "installationConfig",
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_base64_bytes"
    )]
    pub installation_config: Option<Base64Bytes>,
    #[serde(default)]
    pub status: InstallationStatus,
}

pub const IDF_CONFIG_FILE_NAME: &str = "eim_idf.json";
pub const IDF_CONFIG_FILE_VERSION: &str = "3.0";

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct IdfConfig {
    #[serde(rename = "gitPath")]
    pub git_path: String,
    #[serde(rename = "idfInstalled")]
    pub idf_installed: Vec<IdfInstallation>,
    #[serde(rename = "idfSelectedId")]
    pub idf_selected_id: String,
    #[serde(rename = "eimPath")]
    pub eim_path: Option<String>,
    #[serde(rename = "version")]
    pub version: Option<String>,
}

impl IdfConfig {
    /// Saves the configuration to a file.
    ///
    /// # Arguments
    ///
    /// * `path` - The path where to save the configuration file
    /// * `pretty` - If true, the JSON will be pretty-printed
    ///
    /// # Returns
    ///
    /// Returns `io::Result<()>` which is Ok if the file was successfully written
    ///
    /// # Examples
    ///
    /// ```rust
    /// use idf_im_lib::idf_config::IdfConfig;
    /// let config = IdfConfig { ... };
    /// config.to_file("eim_idf.json", true)?;
    /// ```
    pub fn to_file<P: AsRef<Path>>(&mut self, path: P, pretty: bool, append: bool) -> Result<()> {
        let path = path.as_ref();
        let parent = config_parent_dir(path);
        fs::create_dir_all(parent)
            .with_context(|| anyhow!("Failed to create directory {}", parent.display()))?;

        let _lock = ConfigFileLock::acquire(path)?;
        self.write_locked(path, pretty, append)
    }

    fn write_locked(&mut self, path: &Path, pretty: bool, append: bool) -> Result<()> {
        if path.exists() && append {
            debug!("Config file already exists, appending to it");
            let existing_config = IdfConfig::from_file(path)?;
            let existing_version = existing_config.idf_installed;

            let new_identities = self
                .idf_installed
                .iter()
                .map(|i| {
                    let normalized_path = match std::env::consts::OS {
                        "windows" => i.path.to_lowercase(),
                        _ => i.path.clone(),
                    };
                    let normalized_tools_path = match std::env::consts::OS {
                        "windows" => i.idf_tools_path.to_lowercase(),
                        _ => i.idf_tools_path.clone(),
                    };
                    (normalized_path, i.name.clone(), normalized_tools_path)
                })
                .collect::<Vec<_>>();

            let mut merged_version = existing_version
                .iter()
                .filter(|i| {
                    let normalized_path = match std::env::consts::OS {
                        "windows" => i.path.to_lowercase(),
                        _ => i.path.clone(),
                    };
                    let normalized_tools_path = match std::env::consts::OS {
                        "windows" => i.idf_tools_path.to_lowercase(),
                        _ => i.idf_tools_path.clone(),
                    };
                    !new_identities.contains(&(
                        normalized_path,
                        i.name.clone(),
                        normalized_tools_path,
                    ))
                })
                .cloned()
                .collect::<Vec<_>>();
            for install in self.idf_installed.iter() {
                if !merged_version.iter().any(|i| i.id == install.id) {
                    merged_version.push(install.clone());
                }
            }
            self.idf_installed = merged_version;
            debug!("Merged existing config with new installations");
        } else {
            debug!("Creating new ide config file");
        }
        if self.eim_path.is_none() {
            self.eim_path = match env::current_exe() {
                Ok(path) => Some(path.to_str().unwrap().to_string()),
                Err(_) => None,
            };
        } else {
            debug!(
                "eim_path already set to {}",
                self.eim_path.as_ref().unwrap()
            );
            match env::current_exe() {
                Ok(path) => {
                    let path = path.to_str().unwrap().to_string();
                    if self.eim_path.as_ref().unwrap() != &path {
                        // Update the eim_path if it is different
                        self.eim_path = Some(path);
                    }
                }
                Err(_) => debug!("Failed to get current executable path"),
            };
        }
        self.version = Some(IDF_CONFIG_FILE_VERSION.to_string());

        // Convert to JSON string
        let json_string = if pretty {
            serde_json::to_string_pretty(self)
        } else {
            serde_json::to_string(self)
        }
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

        atomic_write_file(path, json_string.as_bytes())
    }

    /// Reads and parses an IDF configuration from a file.
    ///
    /// # Arguments
    ///
    /// * `path` - A value that can be converted into a Path, representing the location of the configuration file.
    ///
    /// # Returns
    ///
    /// Returns a `Result` containing the parsed `IdfConfig` if successful, or an error if the file
    /// cannot be read or parsed.
    ///
    /// # Errors
    ///
    /// This function will return an error if:
    /// - The file cannot be read
    /// - The file contents cannot be parsed as valid JSON
    /// - The JSON structure does not match the `IdfConfig` structure
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let content = fs::read_to_string(path)?;
        let config: IdfConfig = serde_json::from_str(&content)?;
        Ok(config)
    }

    // Helper method to get the currently selected installation
    pub fn get_selected_installation(&self) -> Option<&IdfInstallation> {
        self.idf_installed
            .iter()
            .find(|install| install.id == self.idf_selected_id)
    }

    /// Updates the name of an IDF installation in the configuration.
    ///
    /// This function searches for an installation matching the given identifier
    /// (either by ID or name) and updates its name to the provided new name.
    ///
    /// # Arguments
    ///
    /// * `identifier` - A string slice that holds the ID or current name of the installation to update.
    /// * `new_name` - A String that will be set as the new name for the matched installation.
    ///
    /// # Returns
    ///
    /// Returns a boolean:
    /// * `true` if an installation was found and its name was updated.
    /// * `false` if no matching installation was found.
    pub fn update_installation_name(&mut self, identifier: &str, new_name: String) -> bool {
        if let Some(installation) = self
            .idf_installed
            .iter_mut()
            .find(|install| install.id == identifier || install.name == identifier)
        {
            installation.name = new_name;
            true
        } else {
            false
        }
    }

    /// Selects an IDF installation in the configuration.
    ///
    /// This function searches for an installation matching the given identifier
    /// (by ID, name, or path) and sets it as the selected installation.
    /// Path matching supports expansion of ~ and converts to absolute paths for comparison.
    ///
    /// # Arguments
    ///
    /// * `identifier` - A string slice that holds the ID, name, or path of the installation to select.
    ///
    /// # Returns
    ///
    /// Returns a boolean:
    /// * `true` if a matching installation was found and selected.
    /// * `false` if no matching installation was found.
    pub fn select_installation(&mut self, identifier: &str) -> bool {
        if let Some(installation) = self.idf_installed.iter().find(|install| {
            install.id == identifier || install.name == identifier || {
                let normalized_identifier = crate::utils::normalize_path_for_comparison(identifier);
                normalized_identifier.is_some()
                    && normalized_identifier
                        == crate::utils::normalize_path_for_comparison(&install.path)
            }
        }) {
            self.idf_selected_id = installation.id.clone();
            true
        } else {
            false
        }
    }

    /// Removes an IDF installation from the configuration.
    ///
    /// This function searches for an installation matching the given identifier
    /// (either by ID or name) and removes it from the list of installed IDFs.
    /// If the removed installation was the currently selected one, it clears the selection.
    ///
    /// # Arguments
    ///
    /// * `identifier` - A string slice that holds the ID or name of the installation to remove.
    ///
    /// # Returns
    ///
    /// Returns a boolean:
    /// * `true` if a matching installation was found and removed.
    /// * `false` if no matching installation was found.
    pub fn remove_installation(&mut self, identifier: &str) -> bool {
        if let Some(index) = self
            .idf_installed
            .iter()
            .position(|install| install.id == identifier || install.name == identifier)
        {
            // If we're removing the currently selected installation, clear the selection
            if self.idf_selected_id == self.idf_installed[index].id {
                self.idf_selected_id.clear();
                // TODO: prompt user to select a new installation if there are any left
            }

            // Remove the installation
            self.idf_installed.remove(index);
            true
        } else {
            false
        }
    }

    pub fn is_path_in_config(self, path: String) -> bool {
        self.idf_installed.iter().find(|i| i.path == path).is_some()
    }

    /// Updates the status of an installation identified by ID, name, or path.
    pub fn update_installation_status(
        &mut self,
        identifier: &str,
        status: InstallationStatus,
    ) -> bool {
        if let Some(installation) = self
            .idf_installed
            .iter_mut()
            .find(|i| i.id == identifier || i.name == identifier || i.path == identifier)
        {
            installation.status = status;
            true
        } else {
            false
        }
    }

    /// Marks an installation as complete: sets activation_script, python,
    /// optionally updates installation_config, and sets status to Finished.
    /// Looks up the installation by ID first, then name, then path.
    pub fn complete_installation(
        &mut self,
        identifier: &str,
        activation_script: String,
        python: String,
        installation_config: Option<Base64Bytes>,
    ) -> bool {
        if let Some(installation) = self
            .idf_installed
            .iter_mut()
            .find(|i| i.id == identifier || i.name == identifier || i.path == identifier)
        {
            installation.activation_script = Some(activation_script);
            installation.python = Some(python);
            if installation_config.is_some() {
                installation.installation_config = installation_config;
            }
            installation.status = InstallationStatus::Finished;
            true
        } else {
            false
        }
    }

    /// Returns references to all installations that are not in the Finished state.
    pub fn get_incomplete_installations(&self) -> Vec<&IdfInstallation> {
        self.idf_installed
            .iter()
            .filter(|i| i.status != InstallationStatus::Finished)
            .collect()
    }

    /// Convenience: reads the config file, updates a status, and writes it back.
    pub fn update_status_in_file<P: AsRef<Path>>(
        config_path: P,
        identifier: &str,
        status: InstallationStatus,
    ) -> Result<()> {
        let path = config_path.as_ref();
        let _lock = ConfigFileLock::acquire(path)?;
        let mut config = IdfConfig::from_file(path)?;
        config.update_installation_status(identifier, status);
        config.write_locked(path, true, false)
    }
}

pub fn parse_idf_config<P: AsRef<Path>>(path: P) -> Result<IdfConfig> {
    IdfConfig::from_file(path)
}

#[cfg(test)]
mod tests {
    use crate::idf_config::InstallationStatus::Finished;

    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn create_test_config() -> IdfConfig {
        IdfConfig {
            git_path: String::from("/opt/homebrew/bin/git"),
            idf_installed: vec![
                IdfInstallation {
                    activation_script: Some(String::from("/tmp/esp-new/activate_idf_v5.4.sh")),
                    id: String::from("esp-idf-5705c12db93b4d1a8b084c6986173c1b"),
                    idf_tools_path: String::from("/tmp/esp-new/v5.4/tools"),
                    name: String::from("ESP-IDF v5.4"),
                    path: String::from("/tmp/esp-new/v5.4/esp-idf"),
                    python: Some(String::from("/tmp/esp-new/v5.4/tools/python/bin/python3")),
                    installation_config: None,
                    status: InstallationStatus::Finished,
                },
                IdfInstallation {
                    activation_script: Some(String::from("/tmp/esp-new/activate_idf_v5.1.5.sh")),
                    id: String::from("esp-idf-5f014e6764904e4c914eeb365325bfcd"),
                    idf_tools_path: String::from("/tmp/esp-new/v5.1.5/tools"),
                    name: String::from("v5.1.5"),
                    path: String::from("/tmp/esp-new/v5.1.5/esp-idf"),
                    python: Some(String::from("/tmp/esp-new/v5.1.5/tools/python/bin/python3")),
                    installation_config: None,
                    status: InstallationStatus::Finished,
                },
            ],
            idf_selected_id: String::from("esp-idf-5705c12db93b4d1a8b084c6986173c1b"),
            eim_path: None,
            version: Some("3.0".to_string()),
        }
    }

    fn create_test_config_with_installation_config() -> IdfConfig {
        let settings = crate::settings::Settings::default();
        let settings_binary = bincode::serialize(&settings).unwrap();

        IdfConfig {
            git_path: String::from("/opt/homebrew/bin/git"),
            idf_installed: vec![
                IdfInstallation {
                    activation_script: Some(String::from("/tmp/esp-new/activate_idf_v5.4.sh")),
                    id: String::from("esp-idf-5705c12db93b4d1a8b084c6986173c1b"),
                    idf_tools_path: String::from("/tmp/esp-new/v5.4/tools"),
                    name: String::from("ESP-IDF v5.4"),
                    path: String::from("/tmp/esp-new/v5.4/esp-idf"),
                    python: Some(String::from("/tmp/esp-new/v5.4/tools/python/bin/python3")),
                    installation_config: Some(Base64Bytes::new(settings_binary.clone())),
                    status: InstallationStatus::Finished,
                },
                IdfInstallation {
                    activation_script: Some(String::from("/tmp/esp-new/activate_idf_v5.1.5.sh")),
                    id: String::from("esp-idf-5f014e6764904e4c914eeb365325bfcd"),
                    idf_tools_path: String::from("/tmp/esp-new/v5.1.5/tools"),
                    name: String::from("v5.1.5"),
                    path: String::from("/tmp/esp-new/v5.1.5/esp-idf"),
                    python: Some(String::from("/tmp/esp-new/v5.1.5/tools/python/bin/python3")),
                    installation_config: Some(Base64Bytes::new(settings_binary)),
                    status: InstallationStatus::Finished,
                },
            ],
            idf_selected_id: String::from("esp-idf-5705c12db93b4d1a8b084c6986173c1b"),
            eim_path: None,
            version: Some(IDF_CONFIG_FILE_VERSION.to_string()),
        }
    }

    #[test]
    fn test_get_selected_installation() {
        let config = create_test_config();
        let selected = config.get_selected_installation().unwrap();
        assert_eq!(selected.id, "esp-idf-5705c12db93b4d1a8b084c6986173c1b");
        assert_eq!(selected.name, "ESP-IDF v5.4");
    }

    #[test]
    fn test_update_installation_name() {
        let mut config = create_test_config();

        // Test updating by ID
        assert!(config.update_installation_name(
            "esp-idf-5705c12db93b4d1a8b084c6986173c1b",
            String::from("New Name")
        ));
        assert_eq!(config.idf_installed[0].name, "New Name");

        // Test updating by name
        assert!(config.update_installation_name("v5.1.5", String::from("Updated v5.1.5")));
        assert_eq!(config.idf_installed[1].name, "Updated v5.1.5");

        // Test updating non-existent installation
        assert!(!config.update_installation_name("non-existent", String::from("Invalid")));
    }

    #[test]
    fn test_select_installation() {
        let mut config = create_test_config();

        // Test selecting by ID
        assert!(config.select_installation("esp-idf-5f014e6764904e4c914eeb365325bfcd"));
        assert_eq!(
            config.idf_selected_id,
            "esp-idf-5f014e6764904e4c914eeb365325bfcd"
        );

        // Test selecting by name
        assert!(config.select_installation("ESP-IDF v5.4"));
        assert_eq!(
            config.idf_selected_id,
            "esp-idf-5705c12db93b4d1a8b084c6986173c1b"
        );

        // Test selecting non-existent installation
        assert!(!config.select_installation("non-existent"));
    }

    #[test]
    fn test_remove_installation() {
        let mut config = create_test_config();

        // Test removing by ID
        assert!(config.remove_installation("esp-idf-5705c12db93b4d1a8b084c6986173c1b"));
        assert_eq!(config.idf_installed.len(), 1);
        assert!(config.idf_selected_id.is_empty()); // Should clear selection when removing selected installation

        // Test removing by name
        assert!(config.remove_installation("v5.1.5"));
        assert!(config.idf_installed.is_empty());

        // Test removing non-existent installation
        assert!(!config.remove_installation("non-existent"));
    }

    #[test]
    fn test_file_operations() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("test_config.json");
        let mut config = create_test_config();

        // Test writing config to file
        config.to_file(&config_path, true, false)?;
        assert!(config_path.exists());

        // Test reading config from file
        let read_config = IdfConfig::from_file(&config_path)?;
        assert_eq!(read_config.git_path, config.git_path);
        assert_eq!(read_config.idf_selected_id, config.idf_selected_id);
        assert_eq!(read_config.idf_installed.len(), config.idf_installed.len());

        // Test appending to existing config
        let new_installation = IdfInstallation {
            activation_script: Some(String::from("/esp/idf/v5.1/export.sh")),
            id: String::from("5.1"),
            idf_tools_path: String::from("/home/user/.espressif/tools"),
            name: String::from("ESP-IDF v5.1"),
            path: String::from("/esp/idf/v5.1.0"),
            python: Some(String::from("/usr/bin/python3")),
            installation_config: None,
            status: InstallationStatus::Finished,
        };

        config.idf_installed = vec![new_installation.clone()];
        config.to_file(&config_path, true, true)?;

        let updated_config = IdfConfig::from_file(&config_path)?;
        assert!(updated_config
            .idf_installed
            .iter()
            .any(|install| install.id == "5.1"));
        assert!(updated_config
            .idf_installed
            .iter()
            .any(|install| install.id == "esp-idf-5705c12db93b4d1a8b084c6986173c1b"));

        Ok(())
    }

    #[test]
    fn test_parse_idf_config() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("parse_test_config.json");
        let config = create_test_config();

        // Write test config to file
        let json = serde_json::to_string_pretty(&config)?;
        fs::write(&config_path, json)?;

        // Test parsing
        let parsed_config = parse_idf_config(&config_path)?;
        assert_eq!(parsed_config.git_path, config.git_path);
        assert_eq!(parsed_config.idf_selected_id, config.idf_selected_id);
        assert_eq!(
            parsed_config.idf_installed.len(),
            config.idf_installed.len()
        );

        Ok(())
    }

    #[test]
    fn test_eim_path_auto_set() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("eim_path_test_config.json");
        let mut config = create_test_config();

        // Ensure eim_path is None
        config.eim_path = None;

        // Save config to file
        config.to_file(&config_path, true, false)?;

        // Read the config back
        let read_config = IdfConfig::from_file(&config_path)?;

        // Check that eim_path is now set to the current executable path
        assert!(read_config.eim_path.is_some());

        // Get current executable path to compare
        let current_exe = env::current_exe()?;
        let current_exe_str = current_exe.to_str().unwrap();

        // Compare paths
        assert_eq!(read_config.eim_path.unwrap(), current_exe_str);

        Ok(())
    }

    #[test]
    fn test_append_with_same_identity_replacement() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("same_identity_test_config.json");

        // Create initial config with two installations
        let mut initial_config = create_test_config();

        // Save initial config to file
        initial_config.to_file(&config_path, true, false)?;

        // Create new config with an installation that has the same path, name AND
        // idf_tools_path as one already in initial_config (only the id and other
        // details differ) - this represents re-installing/fixing that same named
        // version, and should replace the existing entry.
        let mut new_config = IdfConfig {
            git_path: String::from("/usr/bin/git"),
            idf_installed: vec![IdfInstallation {
                activation_script: Some(String::from("/tmp/esp/v5.0/updated-export.sh")),
                id: String::from("esp-idf-new-id"),
                idf_tools_path: String::from("/tmp/esp-new/v5.1.5/tools"), // Same idf tools path as the second installation in initial_config
                name: String::from("v5.1.5"), // Same name as the second installation in initial_config
                path: String::from("/tmp/esp-new/v5.1.5/esp-idf"), // Same path as the second installation in initial_config
                python: Some(String::from(
                    "/tmp/esp/v5.0/updated-tools/python/bin/python3",
                )),
                installation_config: None,
                status: Finished,
            }],
            idf_selected_id: String::from("esp-idf-new-id"),
            eim_path: None,
            version: Some(IDF_CONFIG_FILE_VERSION.to_string()),
        };

        // Append new config to existing file (should replace installation with same identity)
        new_config.to_file(&config_path, true, true)?;

        // Read the resulting config
        let result_config = IdfConfig::from_file(&config_path)?;

        // Verify the result still has 2 installations (replaced, not added)
        assert_eq!(result_config.idf_installed.len(), 2);

        let v5_1_5_install = result_config
            .idf_installed
            .iter()
            .find(|i| i.path == "/tmp/esp-new/v5.1.5/esp-idf")
            .expect("Installation with path /tmp/esp-new/v5.1.5/esp-idf not found");

        // Verify it's the updated one, not the original
        assert_eq!(v5_1_5_install.id, "esp-idf-new-id");
        assert_eq!(v5_1_5_install.name, "v5.1.5");
        assert_eq!(
            v5_1_5_install.activation_script,
            Some("/tmp/esp/v5.0/updated-export.sh".to_string())
        );

        // Verify the unique installation is still there unchanged
        let v5_4_install = result_config
            .idf_installed
            .iter()
            .find(|i| i.path == "/tmp/esp-new/v5.4/esp-idf")
            .expect("Installation with path /tmp/esp-new/v5.4/esp-idf not found");
        assert_eq!(v5_4_install.id, "esp-idf-5705c12db93b4d1a8b084c6986173c1b");

        Ok(())
    }

    #[test]
    fn test_append_with_same_path_different_name_kept() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("same_path_different_name_test_config.json");

        // Create initial config with two installations
        let mut initial_config = create_test_config();

        // Save initial config to file
        initial_config.to_file(&config_path, true, false)?;

        // Create new config with an installation that shares a path with an
        // existing one but has a different name (e.g. a named-version install
        // registered against an already-installed IDF checkout). Since the name
        // differs, this must be kept as a distinct entry rather than replacing
        // the existing one.
        let mut new_config = IdfConfig {
            git_path: String::from("/usr/bin/git"),
            idf_installed: vec![IdfInstallation {
                activation_script: Some(String::from("/tmp/esp/v5.0/named-export.sh")),
                id: String::from("esp-idf-named-id"),
                idf_tools_path: String::from("/tmp/esp-new/v5.1.5/tools"), // Same idf tools path as the second installation in initial_config
                name: String::from("my-named-idf"), // Different name than the second installation in initial_config
                path: String::from("/tmp/esp-new/v5.1.5/esp-idf"), // Same path as the second installation in initial_config
                python: Some(String::from("/tmp/esp/v5.0/named-tools/python/bin/python3")),
                installation_config: None,
                status: InstallationStatus::Finished,
            }],
            idf_selected_id: String::from("esp-idf-named-id"),
            eim_path: None,
            version: Some(IDF_CONFIG_FILE_VERSION.to_string()),
        };

        // Append new config to existing file (should keep both installations)
        new_config.to_file(&config_path, true, true)?;

        // Read the resulting config
        let result_config = IdfConfig::from_file(&config_path)?;

        // Verify the result now has 3 installations (nothing replaced)
        assert_eq!(result_config.idf_installed.len(), 3);

        let names: Vec<&str> = result_config
            .idf_installed
            .iter()
            .map(|i| i.name.as_str())
            .collect();
        assert!(names.contains(&"ESP-IDF v5.4"));
        assert!(names.contains(&"v5.1.5"));
        assert!(names.contains(&"my-named-idf"));

        // Both entries sharing the path should still point at it
        let sharing_path_count = result_config
            .idf_installed
            .iter()
            .filter(|i| i.path == "/tmp/esp-new/v5.1.5/esp-idf")
            .count();
        assert_eq!(sharing_path_count, 2);

        Ok(())
    }

    #[test]
    fn test_read_v1_config_without_installation_config() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("v1_config.json");

        // Create a v1.0 config manually (without installationConfig field)
        let v1_json = r#"{
      "gitPath": "/usr/bin/git",
      "idfInstalled": [
        {
          "activationScript": "/tmp/esp/activate.sh",
          "id": "esp-idf-v1-test",
          "idfToolsPath": "/tmp/esp/tools",
          "name": "ESP-IDF v1.0",
          "path": "/tmp/esp/v1.0/esp-idf",
          "python": "/tmp/esp/tools/python/bin/python3"
        }
      ],
      "idfSelectedId": "esp-idf-v1-test",
      "eimPath": "/usr/bin/eim",
      "version": "1.0"
    }"#;

        fs::write(&config_path, v1_json)?;

        // Read the v1 config
        let config = IdfConfig::from_file(&config_path)?;

        assert_eq!(config.git_path, "/usr/bin/git");
        assert_eq!(config.version, Some("1.0".to_string()));
        assert_eq!(config.idf_installed.len(), 1);

        let installation = &config.idf_installed[0];
        assert_eq!(installation.id, "esp-idf-v1-test");
        assert_eq!(installation.name, "ESP-IDF v1.0");
        // installation_config should be None since it didn't exist in v1
        assert!(installation.installation_config.is_none());

        Ok(())
    }

    #[test]
    fn test_write_and_read_v2_config_with_installation_config() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("v2_config.json");

        // Create a config with installation_config
        let mut config = create_test_config_with_installation_config();
        config.to_file(&config_path, true, false)?;

        // Read it back
        let read_config = IdfConfig::from_file(&config_path)?;

        assert_eq!(read_config.version, Some("3.0".to_string()));
        assert_eq!(read_config.idf_installed.len(), 2);

        // Verify installation_config is preserved
        for installation in &read_config.idf_installed {
            assert!(installation.installation_config.is_some());

            // Verify we can deserialize the binary data back to Settings
            let settings_bytes = installation.installation_config.as_ref().unwrap();
            let settings: crate::settings::Settings =
                bincode::deserialize(settings_bytes.as_slice())?;
            assert!(settings.path.is_some());
        }

        Ok(())
    }

    #[test]
    fn test_roundtrip_v1_to_v2_migration() -> Result<()> {
        let dir = tempdir()?;
        let v1_path = dir.path().join("v1_migration.json");
        let v2_path = dir.path().join("v2_migration.json");

        // Create a v1 config file
        let v1_json = r#"{
      "gitPath": "/usr/bin/git",
      "idfInstalled": [
        {
          "activationScript": "/tmp/esp/activate.sh",
          "id": "esp-idf-v1-migration",
          "idfToolsPath": "/tmp/esp/tools",
          "name": "ESP-IDF v1.0",
          "path": "/tmp/esp/v1.0/esp-idf",
          "python": "/tmp/esp/tools/python/bin/python3"
        }
      ],
      "idfSelectedId": "esp-idf-v1-migration",
      "eimPath": "/usr/bin/eim",
      "version": "1.0"
    }"#;

        fs::write(&v1_path, v1_json)?;

        // Read v1 and write as v2
        let mut v2_config = IdfConfig::from_file(&v1_path)?;
        v2_config.to_file(&v2_path, true, false)?;

        // Verify the v2 file
        let final_config = IdfConfig::from_file(&v2_path)?;
        assert_eq!(final_config.version, Some("3.0".to_string()));
        assert_eq!(final_config.idf_installed.len(), 1);
        assert!(final_config.idf_installed[0].installation_config.is_none()); // No installation_config since original didn't have it

        Ok(())
    }

    #[test]
    fn test_installation_config_preserved_after_append() -> Result<()> {
        let dir = tempdir()?;
        let config_path = dir.path().join("append_preserves_config.json");

        // Create initial config with installation_config
        let mut config = create_test_config_with_installation_config();
        config.to_file(&config_path, true, false)?;

        // Read it back to verify
        let read_config = IdfConfig::from_file(&config_path)?;
        assert_eq!(read_config.idf_installed.len(), 2);
        for install in &read_config.idf_installed {
            assert!(install.installation_config.is_some());
        }

        // Now append a new installation (without installation_config)
        let new_installation = IdfInstallation {
            activation_script: Some(String::from("/new/esp/activate.sh")),
            id: String::from("esp-idf-new"),
            idf_tools_path: String::from("/new/esp/tools"),
            name: String::from("ESP-IDF New"),
            path: String::from("/new/esp/new/esp-idf"),
            python: Some(String::from("/new/esp/tools/python/bin/python3")),
            installation_config: None,
            status: InstallationStatus::Finished,
        };

        config.idf_installed.push(new_installation);
        config.to_file(&config_path, true, true)?;

        // Verify all installations preserved
        let final_config = IdfConfig::from_file(&config_path)?;
        assert_eq!(final_config.idf_installed.len(), 3);

        // Check original installations still have their installation_config
        for (i, install) in final_config.idf_installed.iter().enumerate() {
            if i < 2 {
                assert!(
                    install.installation_config.is_some(),
                    "Installation {} should have installation_config",
                    i
                );
            } else {
                assert!(
                    install.installation_config.is_none(),
                    "New installation should not have installation_config"
                );
            }
        }

        Ok(())
    }

    #[test]
    fn test_parallel_append_and_status_updates_preserve_valid_json() -> Result<()> {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Barrier;

        let dir = tempdir()?;
        let config_path = dir.path().join(IDF_CONFIG_FILE_NAME);
        create_test_config().to_file(&config_path, true, false)?;

        let workers = 8usize;
        let barrier = Barrier::new(workers + 1);
        let stop_reader = AtomicBool::new(false);
        let (path_ref, barrier_ref, stop_ref) = (&config_path, &barrier, &stop_reader);
        thread::scope(|scope| -> Result<()> {
            let reader = scope.spawn(move || -> Result<usize> {
                barrier_ref.wait();
                let mut reads = 0usize;
                loop {
                    assert!(IdfConfig::from_file(path_ref)?.idf_installed.len() >= 2);
                    reads += 1;
                    if stop_ref.load(Ordering::Relaxed) {
                        return Ok(reads);
                    }
                }
            });
            let writers: Vec<_> = (0..workers)
                .map(|i| {
                    scope.spawn(move || -> Result<()> {
                        let id = format!("esp-idf-worker-{i}");
                        let mut cfg = create_test_config();
                        cfg.idf_installed.truncate(1);
                        let item = &mut cfg.idf_installed[0];
                        item.id = id.clone();
                        item.name = format!("ESP-IDF worker {i}");
                        item.path = format!("/tmp/esp/worker-{i}/esp-idf");
                        item.status = InstallationStatus::InProgress;
                        cfg.idf_selected_id = id.clone();
                        barrier_ref.wait();
                        cfg.to_file(path_ref, true, true)?;
                        IdfConfig::update_status_in_file(path_ref, &id, Finished)
                    })
                })
                .collect();
            for handle in writers {
                handle.join().unwrap()?;
            }
            stop_ref.store(true, Ordering::Relaxed);
            assert!(reader.join().unwrap()? > 0);
            Ok(())
        })?;

        let final_config = IdfConfig::from_file(&config_path)?;
        assert_eq!(final_config.idf_installed.len(), 2 + workers);
        assert!(final_config
            .idf_installed
            .iter()
            .all(|item| item.status == Finished));
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        Ok(())
    }

    #[test]
    fn test_lock_timeout_and_stale_lock_recovery() -> Result<()> {
        use filetime::{set_file_mtime, FileTime};

        let dir = tempdir()?;
        let config_path = dir.path().join(IDF_CONFIG_FILE_NAME);
        let lock_path = sibling_path(&config_path, "lock");
        fs::write(&lock_path, "999999\n")?;

        let stale = CONFIG_LOCK_STALE_AGE;
        assert!(ConfigFileLock::acquire_with_options(
            &config_path,
            Duration::from_millis(30),
            stale
        )
        .is_err());
        let past = FileTime::from_system_time(SystemTime::now() - Duration::from_secs(60));
        set_file_mtime(&lock_path, past)?;
        let recovered =
            ConfigFileLock::acquire_with_options(&config_path, Duration::from_millis(200), stale)?;
        assert!(lock_path.exists());
        drop(recovered);
        assert!(!lock_path.exists());
        Ok(())
    }
}
