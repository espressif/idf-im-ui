use log::{debug, warn};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

use crate::{
    git_tools::get_raw_file_url,
    idf_tools::{
        apply_platform_overrides, filter_tools_by_target, get_platform_identification, Tool,
        ToolsFile,
    },
};

/// Information about a tool for selection purposes
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ToolSelectionInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// "always", "on_request", or "never"
    pub install: String,
    /// Whether the user can toggle this tool
    pub editable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub supported_targets: Option<Vec<String>>,
}

/// Tools information for a specific IDF version
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct VersionToolsInfo {
    pub version: String,
    pub tools: Vec<ToolSelectionInfo>,
}

#[derive(Debug)]
pub enum ToolSelectionError {
    HttpError(String),
    IoError(String),
    JsonError(String),
    PlatformError(String),
}

impl std::fmt::Display for ToolSelectionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolSelectionError::HttpError(e) => write!(f, "HTTP error: {}", e),
            ToolSelectionError::IoError(e) => write!(f, "I/O error: {}", e),
            ToolSelectionError::JsonError(e) => write!(f, "JSON parsing error: {}", e),
            ToolSelectionError::PlatformError(e) => write!(f, "Platform error: {}", e),
        }
    }
}

impl std::error::Error for ToolSelectionError {}

/// Get the URL for tools.json file for a specific IDF version
pub fn get_tools_json_url(repository: Option<&str>, version: &str, mirror: Option<&str>) -> String {
    get_raw_file_url(repository, version, mirror, "tools/tools.json")
}

/// Fetch tools.json from URL (blocking)
pub fn fetch_tools_file(url: &str) -> Result<ToolsFile, ToolSelectionError> {
    let response: reqwest::blocking::Response = reqwest::blocking::get(url)
        .map_err(|e: reqwest::Error| ToolSelectionError::HttpError(e.to_string()))?;

    let text = response
        .text()
        .map_err(|e: reqwest::Error| ToolSelectionError::HttpError(e.to_string()))?;

    parse_tools_file(&text)
}

/// Read tools.json from a local file, e.g. from an ESP-IDF checkout that already exists.
///
/// Prefer this over [`fetch_tools_file`] whenever the checkout is available: the remote file
/// belongs to whatever version name the installation is keyed by (which, for an existing
/// checkout, may be an unrelated release), while the local file describes the tools the
/// checkout actually uses.
pub fn read_tools_file(path: &Path) -> Result<ToolsFile, ToolSelectionError> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| ToolSelectionError::IoError(format!("{}: {}", path.display(), e)))?;

    parse_tools_file(&text)
}

/// Default location of tools.json inside an ESP-IDF checkout.
pub const DEFAULT_TOOLS_JSON_LOCATION: &str = "tools/tools.json";

/// Reads the tools of an ESP-IDF checkout that already exists, for tool selection.
///
/// When installing into an existing checkout, the selection has to be validated against the
/// checkout's own tools.json: the remote file belongs to the version name the installation is
/// keyed by, which for an existing checkout defaults to the latest release and can be unrelated
/// to it, so anything the checkout has but that release lacks (e.g. a newly added tool) would
/// be silently dropped from the selection.
///
/// `tools_json_file` is the tools.json location relative to the checkout
/// ([`DEFAULT_TOOLS_JSON_LOCATION`] if `None`). Returns `None`, after a warning, if the file
/// cannot be read, so that the caller can fall back to the remote file.
pub fn read_local_tools_file(idf_path: &Path, tools_json_file: Option<&str>) -> Option<ToolsFile> {
    let path = idf_path.join(tools_json_file.unwrap_or(DEFAULT_TOOLS_JSON_LOCATION));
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

/// Parse tools.json content and apply the overrides for the current platform.
fn parse_tools_file(text: &str) -> Result<ToolsFile, ToolSelectionError> {
    let tools_file: ToolsFile = serde_json::from_str(text)
        .map_err(|e: serde_json::Error| ToolSelectionError::JsonError(e.to_string()))?;

    let platform = get_platform_identification().map_err(ToolSelectionError::PlatformError)?;

    Ok(apply_platform_overrides(tools_file, &platform))
}

/// Fetch tools.json from URL (async)
pub async fn fetch_tools_file_async(url: &str) -> Result<ToolsFile, ToolSelectionError> {
    let response: reqwest::Response = reqwest::get(url)
        .await
        .map_err(|e: reqwest::Error| ToolSelectionError::HttpError(e.to_string()))?;

    let text: String = response
        .text()
        .await
        .map_err(|e: reqwest::Error| ToolSelectionError::HttpError(e.to_string()))?;

    parse_tools_file(&text)
}

/// Convert Tool to ToolSelectionInfo for UI display
fn tool_to_selection_info(tool: &Tool) -> ToolSelectionInfo {
    ToolSelectionInfo {
        name: tool.name.clone(),
        description: Some(tool.description.clone()),
        install: tool.install.clone(),
        editable: tool.install == "on_request",
        supported_targets: tool.supported_targets.clone(),
    }
}

/// Get tools available for selection for a specific version
/// Filters by platform and optionally by target
pub fn get_tools_for_selection(
    tools_file: &ToolsFile,
    targets: Option<&[String]>,
) -> Result<Vec<ToolSelectionInfo>, ToolSelectionError> {
    let platform = get_platform_identification().map_err(ToolSelectionError::PlatformError)?;

    // Filter tools that have downloads for current platform
    let mut filtered_tools: Vec<Tool> = tools_file
        .tools
        .iter()
        .filter(|tool| {
            // Check if tool has a download for current platform or "any"
            tool.versions.iter().any(|version| {
                version.downloads.contains_key(&platform) || version.downloads.contains_key("any")
            })
        })
        .cloned()
        .collect();

    // Filter by target if specified
    if let Some(targets) = targets {
        if !targets.is_empty() && !targets.iter().any(|t| t == "all") {
            filtered_tools = filter_tools_by_target(filtered_tools, targets);
        }
    }

    // Convert to selection info, excluding "never" install tools from display
    // but they can still be set via config
    let selection_info: Vec<ToolSelectionInfo> = filtered_tools
        .iter()
        .filter(|tool| tool.install != "never")
        .map(tool_to_selection_info)
        .collect();

    Ok(selection_info)
}

/// Get required tools (install = "always")
pub fn get_required_tools(tools: &[ToolSelectionInfo]) -> Vec<&ToolSelectionInfo> {
    tools.iter().filter(|t| t.install == "always").collect()
}

/// Get optional tools (install = "on_request")
pub fn get_optional_tools(tools: &[ToolSelectionInfo]) -> Vec<&ToolSelectionInfo> {
    tools.iter().filter(|t| t.install == "on_request").collect()
}

/// Validate selected tools against available tools
pub fn validate_tool_selection(
    selected: &[String],
    available: &[ToolSelectionInfo],
) -> Result<Vec<String>, String> {
    let available_names: Vec<&str> = available.iter().map(|t| t.name.as_str()).collect();
    let mut validated = Vec::new();
    let mut invalid = Vec::new();

    for name in selected {
        if available_names.contains(&name.as_str()) {
            validated.push(name.clone());
        } else {
            invalid.push(name.clone());
        }
    }

    if !invalid.is_empty() {
        warn!("Invalid tool names ignored: {:?}", invalid);
    }

    // Ensure required tools are always included
    for tool in available {
        if tool.install == "always" && !validated.contains(&tool.name) {
            validated.push(tool.name.clone());
        }
    }

    Ok(validated)
}

/// Get tools for a version, considering settings
pub fn get_tools_for_version(
    tools_file: &ToolsFile,
    version: &str,
    settings_tools: Option<&HashMap<String, Vec<String>>>,
    targets: Option<&[String]>,
) -> Result<Vec<String>, ToolSelectionError> {
    let available = get_tools_for_selection(tools_file, targets)?;

    // Check if we have pre-selected tools from settings
    if let Some(per_version) = settings_tools {
        if let Some(selected) = per_version.get(version) {
            // Validate and return
            return validate_tool_selection(selected, &available)
                .map_err(ToolSelectionError::JsonError);
        }
    }

    // Default to required tools only
    Ok(get_required_tools(&available)
        .iter()
        .map(|t| t.name.clone())
        .collect())
}

/// Get tool names from ToolSelectionInfo vector
pub fn get_tool_names(tools: &[ToolSelectionInfo]) -> Vec<String> {
    tools.iter().map(|t| t.name.clone()).collect()
}

/// Get required tool names from ToolSelectionInfo vector
pub fn get_required_tool_names(tools: &[ToolSelectionInfo]) -> Vec<String> {
    tools
        .iter()
        .filter(|t| t.install == "always")
        .map(|t| t.name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_tool(name: &str, install: &str) -> ToolSelectionInfo {
        ToolSelectionInfo {
            name: name.to_string(),
            description: Some(format!("Description for {}", name)),
            install: install.to_string(),
            editable: install == "on_request",
            supported_targets: Some(vec!["all".to_string()]),
        }
    }

    #[test]
    fn test_get_required_tools() {
        let tools = vec![
            create_test_tool("tool1", "always"),
            create_test_tool("tool2", "on_request"),
            create_test_tool("tool3", "always"),
        ];

        let required = get_required_tools(&tools);
        assert_eq!(required.len(), 2);
        assert!(required.iter().any(|t| t.name == "tool1"));
        assert!(required.iter().any(|t| t.name == "tool3"));
    }

    #[test]
    fn test_get_optional_tools() {
        let tools = vec![
            create_test_tool("tool1", "always"),
            create_test_tool("tool2", "on_request"),
            create_test_tool("tool3", "on_request"),
        ];

        let optional = get_optional_tools(&tools);
        assert_eq!(optional.len(), 2);
        assert!(optional.iter().any(|t| t.name == "tool2"));
        assert!(optional.iter().any(|t| t.name == "tool3"));
    }

    #[test]
    fn test_validate_tool_selection() {
        let available = vec![
            create_test_tool("tool1", "always"),
            create_test_tool("tool2", "on_request"),
        ];

        let selected = vec!["tool2".to_string(), "nonexistent".to_string()];
        let validated = validate_tool_selection(&selected, &available).unwrap();

        // Should include tool2 (selected) and tool1 (required)
        assert!(validated.iter().any(|t| t == "tool1"));
        assert!(validated.iter().any(|t| t == "tool2"));
        assert!(!validated.iter().any(|t| t == "nonexistent"));
    }

    #[test]
    fn test_read_tools_file_local() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tools.json");
        std::fs::write(
            &path,
            r#"{
                "version": 2,
                "tools": [
                    {
                        "name": "esp-emu",
                        "description": "Emulator for Espressif chips",
                        "export_paths": [[""]],
                        "export_vars": {},
                        "info_url": "https://github.com/espressif/esp-emulator",
                        "install": "on_request",
                        "license": "Apache-2.0",
                        "supported_targets": ["esp32c3"],
                        "version_cmd": ["esp-emu", "--version"],
                        "version_regex": "esp-emu ([0-9.]+)",
                        "versions": [{
                            "name": "1.2.0",
                            "status": "recommended",
                            "any": {
                                "sha256": "560236344fd69dc8d74bc862c79aea01f7a69ac626ae3f54b1b0946bbce078c1",
                                "size": 8126249,
                                "url": "https://example.com/esp-emu-1.2.0.tar.gz"
                            }
                        }]
                    }
                ]
            }"#,
        )
        .unwrap();

        let tools_file = read_tools_file(&path).unwrap();
        let available = get_tools_for_selection(&tools_file, None).unwrap();
        assert!(available.iter().any(|t| t.name == "esp-emu"));
    }

    #[test]
    fn test_read_tools_file_missing() {
        let dir = tempfile::tempdir().unwrap();
        let err = read_tools_file(&dir.path().join("missing.json")).unwrap_err();
        assert!(matches!(err, ToolSelectionError::IoError(_)));
    }
}
