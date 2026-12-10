use log::{debug, warn};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

use crate::git_tools::get_raw_file_url;

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RequirementsMetadata {
    pub version: u32,
    pub features: Vec<FeatureInfo>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct FeatureInfo {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub optional: bool,
    pub requirement_path: String,
}

#[derive(Debug)]
pub enum ParseError {
    JsonError(serde_json::Error),
    IoError(std::io::Error),
    HttpError(String),
}

impl From<serde_json::Error> for ParseError {
    fn from(err: serde_json::Error) -> Self {
        ParseError::JsonError(err)
    }
}

impl From<std::io::Error> for ParseError {
    fn from(err: std::io::Error) -> Self {
        ParseError::IoError(err)
    }
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ParseError::JsonError(e) => write!(f, "JSON parsing error: {}", e),
            ParseError::IoError(e) => write!(f, "IO error: {}", e),
            ParseError::HttpError(e) => write!(f, "HTTP error: {}", e),
        }
    }
}

impl std::error::Error for ParseError {}

impl RequirementsMetadata {
    /// Parse from a JSON string
    pub fn parse(json_str: &str) -> Result<Self, ParseError> {
        let metadata: RequirementsMetadata = serde_json::from_str(json_str)?;
        Ok(metadata)
    }

    /// Parse from a file path
    pub fn from_file<P: AsRef<Path>>(path: P) -> Result<Self, ParseError> {
        let contents = fs::read_to_string(path)?;
        Self::parse(&contents)
    }

    /// Parse from a URL
    pub fn from_url(url: &str) -> Result<Self, ParseError> {
        let response = reqwest::blocking::get(url)
            .map_err(|e: reqwest::Error| ParseError::HttpError(e.to_string()))?;

        let text = response
            .text()
            .map_err(|e: reqwest::Error| ParseError::HttpError(e.to_string()))?;

        Self::parse(&text)
    }

    /// Parse from a URL (async version)
    pub async fn from_url_async(url: &str) -> Result<Self, ParseError> {
        let response: reqwest::Response = reqwest::get(url)
            .await
            .map_err(|e: reqwest::Error| ParseError::HttpError(e.to_string()))?;

        let text: String = response
            .text()
            .await
            .map_err(|e: reqwest::Error| ParseError::HttpError(e.to_string()))?;

        Self::parse(&text)
    }

    /// Get all required features
    pub fn required_features(&self) -> Vec<&FeatureInfo> {
        self.features.iter().filter(|f| !f.optional).collect()
    }

    /// Get all optional features
    pub fn optional_features(&self) -> Vec<&FeatureInfo> {
        self.features.iter().filter(|f| f.optional).collect()
    }

    /// Find a feature by name
    pub fn find_feature(&self, name: &str) -> Option<&FeatureInfo> {
        self.features.iter().find(|f| f.name == name)
    }
}

pub fn get_requirements_json_url(
    repository: Option<&str>,
    version: &str,
    mirror: Option<&str>,
) -> String {
    get_raw_file_url(repository, version, mirror, "tools/requirements.json")
}

/// Reads the features of an ESP-IDF checkout that already exists from its
/// `tools/requirements.json`, for feature selection.
///
/// When installing into an existing checkout, the selection has to be validated against the
/// checkout's own file: the remote file belongs to the version name the installation is keyed
/// by, which for an existing checkout defaults to the latest release and can be unrelated to
/// it, so anything the checkout has but that release lacks would be silently dropped.
///
/// Returns `None`, after a warning, if the file cannot be read, so that the caller can fall
/// back to the remote file.
pub fn read_local_requirements(idf_path: &Path) -> Option<RequirementsMetadata> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_read_local_requirements() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("tools")).unwrap();
        std::fs::write(
            dir.path().join("tools").join("requirements.json"),
            EXAMPLE_JSON,
        )
        .unwrap();

        let metadata = read_local_requirements(dir.path()).unwrap();
        assert!(metadata.find_feature("gdbgui").is_some());
    }

    #[test]
    fn test_read_local_requirements_missing() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_local_requirements(dir.path()).is_none());
    }

    const EXAMPLE_JSON: &str = r#"{
    "version": 1,
    "features": [
        {
            "name": "core",
            "description": "Core packages necessary for ESP-IDF",
            "optional": false,
            "requirement_path": "tools/requirements/requirements.core.txt"
        },
        {
            "name": "gdbgui",
            "description": "Packages for supporting debugging from web browser",
            "optional": true,
            "requirement_path": "tools/requirements/requirements.gdbgui.txt"
        }
    ]
}"#;

    #[test]
    fn test_parse_from_str() {
        let metadata = RequirementsMetadata::parse(EXAMPLE_JSON).unwrap();
        assert_eq!(metadata.version, 1);
        assert_eq!(metadata.features.len(), 2);
        assert_eq!(metadata.features[0].name, "core");
        assert!(!metadata.features[0].optional);
    }

    #[test]
    fn test_required_features() {
        let metadata = RequirementsMetadata::parse(EXAMPLE_JSON).unwrap();
        let required = metadata.required_features();
        assert_eq!(required.len(), 1);
        assert_eq!(required[0].name, "core");
    }

    #[test]
    fn test_optional_features() {
        let metadata = RequirementsMetadata::parse(EXAMPLE_JSON).unwrap();
        let optional = metadata.optional_features();
        assert_eq!(optional.len(), 1);
        assert_eq!(optional[0].name, "gdbgui");
    }

    #[test]
    fn test_find_feature() {
        let metadata = RequirementsMetadata::parse(EXAMPLE_JSON).unwrap();
        let feature = metadata.find_feature("gdbgui");
        assert!(feature.is_some());
        assert_eq!(feature.unwrap().name, "gdbgui");

        let not_found = metadata.find_feature("nonexistent");
        assert!(not_found.is_none());
    }
}
