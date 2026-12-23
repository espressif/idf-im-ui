use anyhow::Result;
use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use log::{error, info, trace, warn};
#[cfg(feature = "userustpython")]
use rustpython_vm::literal::char;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::ffi::OsStr;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Seek;
use system_dependencies::copy_openocd_rules;
use tar::Archive;
use tempfile::TempDir;
use thiserror::Error;
use utils::find_directories_by_name;
use zip::ZipArchive;

/// Simple template renderer - replaces {{variable}} placeholders with values
/// This is a lightweight replacement for tera, using only std library
pub fn render_template(template: &str, variables: &[(&str, String)]) -> String {
    let mut result = template.to_string();
    for (key, value) in variables {
        let placeholder = format!("{{{{{}}}}}", key);
        result = result.replace(&placeholder, value);
    }
    result
}
pub mod command_executor;
pub mod git_tools;
pub mod idf_config;
pub mod idf_features;
pub mod idf_tools;
pub mod idf_versions;
pub mod logging;
pub mod offline_installer;
pub mod python_utils;
pub mod settings;
pub mod system_dependencies;
pub mod telemetry;
pub mod tool_selection;
pub mod utils;
pub mod version_manager;
use std::fs::{set_permissions, File};
use std::{
    env, fs,
    io::{self, BufReader, Read, Write},
    path::{Path, PathBuf},
    sync::mpsc::Sender,
};

use crate::version_manager::{
    run_command_using_activation_script, run_command_using_activation_script_headless,
};

/// Creates an executable shell script with the given content and file path.
///
/// # Parameters
///
/// * `file_path`: A string representing the path where the shell script should be created.
/// * `content`: A string representing the content of the shell script.
///
/// # Return
///
/// * `Result<(), String>`: On success, returns `Ok(())`. On error, returns `Err(String)` containing the error message.
fn create_executable_shell_script(file_path: &str, content: &str) -> Result<(), String> {
    if std::env::consts::OS == "windows" {
        unimplemented!("create_executable_shell_script not implemented for Windows")
    } else {
        // Create and write to the file
        let mut file = File::create(file_path).map_err(|e| e.to_string())?;
        file.write_all(content.as_bytes())
            .map_err(|e| e.to_string())?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Set the file as executable (mode 0o755)
            let permissions = PermissionsExt::from_mode(0o755);
            set_permissions(Path::new(file_path), permissions).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// Formats a vector of key-value pairs into a bash-compatible format for environment variables.
///
/// # Parameters
///
/// * `pairs` - A reference to a vector of tuples, where each tuple contains a key (String) and a value (String).
///
/// # Return
///
/// * A String representing the formatted environment variable pairs in bash-compatible format.
///   Each pair is enclosed in double quotes and separated by a newline.
///
fn format_bash_env_pairs(pairs: &[(String, String)]) -> String {
    let formatted_pairs: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("{}:{}", key, value))
        .collect();

    format!(
        "get_env_var_pairs() {{
cat << 'EOF'
{}
EOF
}}",
        formatted_pairs.join("\n")
    )
}

/// Formats a vector of key-value pairs into a fish shell-compatible format for environment variables.
fn format_fish_env_pairs(pairs: &[(String, String)]) -> String {
    // Fish uses semicolon-separated list for easy parsing
    pairs
        .iter()
        .map(|(key, value)| format!("{}:{}", key, value))
        .collect::<Vec<_>>()
        .join(";")
}

/// Formats a vector of key-value pairs into a PowerShell-compatible format for environment variables.
///
/// # Parameters
///
/// * `pairs`: A reference to a vector of tuples, where each tuple contains a key-value pair.
///
/// # Return
///
/// * A string representing the formatted environment variables in PowerShell-compatible format.
///
fn format_powershell_env_pairs(pairs: &[(String, String)]) -> String {
    let formatted_pairs: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("    \"{}\" = \"{}\"", key, value))
        .collect();

    format!("$env_var_pairs = @{{\n{}\n}}", formatted_pairs.join("\n"))
}

/// Formats a vector of key-value pairs into a batch file-compatible format for environment variables.
/// Common parameters for profile script creation
struct ProfileParams<'a> {
    pub idf_path: &'a str,
    pub idf_tools_path: &'a str,
    pub idf_python_env_path: Option<&'a str>,
    pub idf_version: &'a str,
    pub export_paths: Vec<String>,
    pub env_var_pairs: Vec<(String, String)>,
    pub python_bin_path: &'a str,
    pub activate_script_path: Option<String>,
    pub deactivate_script_path: Option<String>,
}

/// Builds the template variables for batch profile
fn build_batch_variables(params: &ProfileParams) -> Vec<(&'static str, String)> {
    let activate_script_path = params.activate_script_path.clone().unwrap_or_else(|| {
        format!(
            "{}\\Microsoft.{}_profile.bat",
            params.idf_tools_path, params.idf_version
        )
    });
    let deactivate_script_path = params.deactivate_script_path.clone().unwrap_or_else(|| {
        format!(
            "{}\\Microsoft.{}_deactivate.bat",
            params.idf_tools_path, params.idf_version
        )
    });

    vec![
        ("idf_path", replace_unescaped_spaces_win(params.idf_path)),
        ("idf_version", params.idf_version.to_string()),
        (
            "env_var_pairs",
            format_batch_env_pairs(&params.env_var_pairs),
        ),
        (
            "env_var_pairs_print",
            format_batch_env_pairs_print(&params.env_var_pairs),
        ),
        (
            "idf_tools_path",
            replace_unescaped_spaces_win(params.idf_tools_path),
        ),
        (
            "idf_python_env_path",
            replace_unescaped_spaces_win(
                params
                    .idf_python_env_path
                    .unwrap_or(&format!("{}\\python", params.idf_tools_path)),
            ),
        ),
        ("add_paths_extras", params.export_paths.join(";")),
        ("current_system_path", env::var("PATH").unwrap_or_default()),
        (
            "python_bin_path",
            replace_unescaped_spaces_win(params.python_bin_path),
        ),
        ("activate_script_path", activate_script_path),
        ("deactivate_script_path", deactivate_script_path),
    ]
}

/// Builds the template variables for PowerShell profile
fn build_powershell_variables(params: &ProfileParams) -> Vec<(&'static str, String)> {
    let activate_script_path = params.activate_script_path.clone().unwrap_or_else(|| {
        format!(
            "{}\\Microsoft.{}.PowerShell_profile.ps1",
            params.idf_tools_path, params.idf_version
        )
    });
    let deactivate_script_path = params.deactivate_script_path.clone().unwrap_or_else(|| {
        format!(
            "{}\\Microsoft.{}.PowerShell_deactivate.ps1",
            params.idf_tools_path, params.idf_version
        )
    });

    vec![
        ("idf_path", replace_unescaped_spaces_win(params.idf_path)),
        ("idf_version", params.idf_version.to_string()),
        (
            "env_var_pairs",
            format_powershell_env_pairs(&params.env_var_pairs),
        ),
        (
            "idf_tools_path",
            replace_unescaped_spaces_win(params.idf_tools_path),
        ),
        (
            "idf_python_env_path",
            replace_unescaped_spaces_win(
                params
                    .idf_python_env_path
                    .unwrap_or(&format!("{}\\python", params.idf_tools_path)),
            ),
        ),
        ("add_paths_extras", params.export_paths.join(";")),
        ("current_system_path", env::var("PATH").unwrap_or_default()),
        (
            "python_bin_path",
            replace_unescaped_spaces_win(params.python_bin_path),
        ),
        ("activate_script_path", activate_script_path),
        ("deactivate_script_path", deactivate_script_path),
    ]
}

/// Renders a profile template and writes it to a file
fn render_and_write_profile(
    profile_path: &str,
    _template_name: &str,
    template_content: &str,
    variables: Vec<(&str, String)>,
    filename: &str,
) -> Result<String, std::io::Error> {
    ensure_path(profile_path).expect("Unable to create directory");

    let mut rendered = render_template(template_content, &variables);

    if std::env::consts::OS == "windows" {
        rendered = rendered.replace("\r\n", "\n").replace("\n", "\r\n");
    }

    let mut filepath = PathBuf::from(profile_path);
    filepath.push(filename);
    fs::write(&filepath, rendered).expect("Unable to write file");
    Ok(filepath.display().to_string())
}

fn format_batch_env_pairs(pairs: &[(String, String)]) -> String {
    let formatted_pairs: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("set {}={}", key, value))
        .collect();

    formatted_pairs.join("\n")
}

/// Formats env var pairs for printing in batch file -e mode
fn format_batch_env_pairs_print(pairs: &[(String, String)]) -> String {
    let formatted_pairs: Vec<String> = pairs
        .iter()
        .map(|(key, value)| format!("echo {}={}", key, value))
        .collect();

    formatted_pairs.join("\n")
}

/// Creates an activation shell script for the ESP-IDF toolchain.
///
/// # Parameters
///
/// * `file_path`: A string representing the path where the activation script should be created.
/// * `idf_path`: A string representing the path to the ESP-IDF installation.
/// * `idf_tools_path`: A string representing the path to the ESP-IDF tools installation.
/// * `idf_version`: A string representing the version of the ESP-IDF toolchain.
/// * `export_paths`: A vector of strings representing additional paths to be added to the shell's PATH environment variable.
///
/// # Return
///
/// * `Result<(), String>`: On success, returns `Ok(())`. On error, returns `Err(String)` containing the error message.
///
/// Common parameters for Unix shell activation/deactivation scripts
struct UnixShellParams<'a> {
    pub idf_path: &'a str,
    pub idf_tools_path: &'a str,
    pub idf_python_env_path: Option<&'a str>,
    pub idf_version: &'a str,
    pub export_paths: Vec<String>,
    pub env_var_pairs: Vec<(String, String)>,
    pub python_bin_path: &'a str,
    pub activate_script_path: Option<String>,
    pub deactivate_script_path: Option<String>,
}

/// Builds template variables for Unix shell scripts (bash/fish)
fn build_unix_shell_variables(params: &UnixShellParams) -> Vec<(&'static str, String)> {
    let env_var_pairs_str = format_bash_env_pairs(&params.env_var_pairs);
    let fish_env_var_pairs_str = format_fish_env_pairs(&params.env_var_pairs);
    let idf_python_env_path_val = match params.idf_python_env_path {
        Some(path) => path.to_string(),
        None => format!("{}/python", params.idf_tools_path),
    };

    let addition_to_path = params.export_paths.join(":");
    let current_system_path = env::var("PATH").unwrap_or_default();
    let activate_script_path = params.activate_script_path.clone().unwrap_or_else(|| {
        format!(
            "{}/activate_idf_{}.sh",
            params.idf_tools_path, params.idf_version
        )
    });
    let deactivate_script_path = params.deactivate_script_path.clone().unwrap_or_else(|| {
        format!(
            "{}/deactivate_idf_{}.sh",
            params.idf_tools_path, params.idf_version
        )
    });

    vec![
        ("env_var_pairs", env_var_pairs_str),
        ("fish_env_var_pairs", fish_env_var_pairs_str),
        ("idf_path", params.idf_path.to_string()),
        (
            "idf_path_escaped",
            replace_unescaped_spaces_posix(params.idf_path),
        ),
        ("idf_tools_path", params.idf_tools_path.to_string()),
        (
            "idf_tools_path_escaped",
            replace_unescaped_spaces_posix(params.idf_tools_path),
        ),
        ("idf_version", params.idf_version.to_string()),
        ("addition_to_path", addition_to_path),
        ("current_system_path", current_system_path),
        ("python_bin_path", params.python_bin_path.to_string()),
        ("idf_python_env_path", idf_python_env_path_val.clone()),
        (
            "idf_python_env_path_escaped",
            replace_unescaped_spaces_posix(&idf_python_env_path_val),
        ),
        ("activate_script_path", activate_script_path.clone()),
        (
            "activate_script_path_escaped",
            replace_unescaped_spaces_posix(&activate_script_path),
        ),
        ("deactivate_script_path", deactivate_script_path.clone()),
        (
            "deactivate_script_path_escaped",
            replace_unescaped_spaces_posix(&deactivate_script_path),
        ),
    ]
}

/// Creates a bash shell activation script for the ESP-IDF toolchain.
#[allow(clippy::too_many_arguments)]
pub fn create_activation_shell_script(
    file_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<(), String> {
    ensure_path(file_path).map_err(|e| e.to_string())?;
    let mut filename = PathBuf::from(file_path);
    let activate_path = filename
        .join(format!("activate_idf_{}.sh", idf_version))
        .to_string_lossy()
        .into_owned();
    filename.push(format!("activate_idf_{}.sh", idf_version));
    let template = include_str!("../../bash_scripts/activate_idf_template.sh");

    let params = UnixShellParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_path),
        deactivate_script_path: None,
    };
    let variables = build_unix_shell_variables(&params);
    let rendered = render_template(template, &variables);

    create_executable_shell_script(filename.to_str().unwrap(), &rendered)?;
    Ok(())
}

/// Creates a fish shell activation script for the ESP-IDF toolchain.
#[allow(clippy::too_many_arguments)]
pub fn create_fish_script(
    file_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<(), String> {
    ensure_path(file_path).map_err(|e| e.to_string())?;
    let mut filename = PathBuf::from(file_path);
    let activate_path = filename
        .join(format!("activate_idf_{}.fish", idf_version))
        .to_string_lossy()
        .into_owned();
    filename.push(format!("activate_idf_{}.fish", idf_version));
    let template = include_str!("../../bash_scripts/activate_idf_template.fish");

    let params = UnixShellParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_path),
        deactivate_script_path: None,
    };
    let variables = build_unix_shell_variables(&params);
    let rendered = render_template(template, &variables);

    create_executable_shell_script(filename.to_str().unwrap(), &rendered)?;
    Ok(())
}

/// Creates a bash shell deactivation script for the ESP-IDF toolchain.
///
/// The deactivation script is the inverse of `create_activation_shell_script`:
/// it unsets the same env vars, strips the IDF PATH prefixes, drops the IDF
/// shell functions/completions, and runs the Python venv's `deactivate`.
#[allow(clippy::too_many_arguments)]
pub fn create_deactivation_shell_script(
    file_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<(), String> {
    ensure_path(file_path).map_err(|e| e.to_string())?;
    let mut filename = PathBuf::from(file_path);
    let deactivate_path = filename
        .join(format!("deactivate_idf_{}.sh", idf_version))
        .to_string_lossy()
        .into_owned();
    let activate_path = filename
        .join(format!("activate_idf_{}.sh", idf_version))
        .to_string_lossy()
        .into_owned();
    filename.push(format!("deactivate_idf_{}.sh", idf_version));
    let template = include_str!("../../bash_scripts/deactivate_idf_template.sh");

    let params = UnixShellParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_path),
        deactivate_script_path: Some(deactivate_path),
    };
    let variables = build_unix_shell_variables(&params);
    let rendered = render_template(template, &variables);

    create_executable_shell_script(filename.to_str().unwrap(), &rendered)?;
    Ok(())
}

/// Creates a fish shell deactivation script for the ESP-IDF toolchain.
#[allow(clippy::too_many_arguments)]
pub fn create_deactivation_fish_script(
    file_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<(), String> {
    ensure_path(file_path).map_err(|e| e.to_string())?;
    let mut filename = PathBuf::from(file_path);
    let deactivate_path = filename
        .join(format!("deactivate_idf_{}.fish", idf_version))
        .to_string_lossy()
        .into_owned();
    let activate_path = filename
        .join(format!("activate_idf_{}.fish", idf_version))
        .to_string_lossy()
        .into_owned();
    filename.push(format!("deactivate_idf_{}.fish", idf_version));
    let template = include_str!("../../bash_scripts/deactivate_idf_template.fish");

    let params = UnixShellParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_path),
        deactivate_script_path: Some(deactivate_path),
    };
    let variables = build_unix_shell_variables(&params);
    let rendered = render_template(template, &variables);

    create_executable_shell_script(filename.to_str().unwrap(), &rendered)?;
    Ok(())
}

// TODO: unify the replace_unescaped_spaces functions
pub fn replace_unescaped_spaces_posix(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&' ') {
            // If we see a backslash followed by a space, keep them as-is
            result.push(ch);
            result.push(chars.next().unwrap());
        } else if ch == ' ' {
            // If we see a space not preceded by a backslash, replace it
            result.push_str(r"\ ");
        } else {
            // For all other characters, just add them to the result
            result.push(ch);
        }
    }

    result
}

pub fn replace_unescaped_spaces_win(input: &str) -> String {
    let mut result = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '`' && chars.peek() == Some(&' ') {
            result.push(ch);
            result.push(chars.next().unwrap());
        } else if ch == ' ' {
            result.push_str(r"` ");
        } else {
            result.push(ch);
        }
    }

    result
}

/// Runs a PowerShell script and captures its output.
/// TODO: fix documentation
///
/// # Parameters
///
/// * `script`: A string containing the PowerShell script to be executed.
///
/// # Returns
///
/// * `Ok(String)`: If the PowerShell script executes successfully, the function returns a `Result` containing the script's output as a string.
/// * `Err(Box<dyn std::error::Error>)`: If an error occurs during the execution of the PowerShell script, the function returns a `Result` containing the error.
pub fn run_powershell_script(script: &str) -> Result<String, std::io::Error> {
    match std::env::consts::OS {
        "windows" => match command_executor::get_executor().run_script_from_string(script) {
            Ok(output) => {
                if output.status.success() {
                    trace!("stdout: {}", String::from_utf8_lossy(&output.stdout));
                    trace!("stderr: {}", String::from_utf8_lossy(&output.stderr));
                    String::from_utf8(output.stdout).map_err(std::io::Error::other)
                } else {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    error!("PowerShell script failed with status: {}\nPowerShell started, but the script failed. The script output follows. If it says running scripts is disabled, see EIM-E801.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e801", output.status);
                    error!("stderr: {}", stderr);
                    Err(std::io::Error::other(format!(
                        "PowerShell script failed: {}\nPowerShell started, but the script failed. Read the script output above. If it says running scripts is disabled, see EIM-E801.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e801",
                        stderr
                    )))
                }
            }
            Err(err) => Err(err),
        },
        _ => {
            let error_message = "run_powershell_script is only supported on Windows.";
            error!("{}", error_message);
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                error_message,
            ))
        }
    }
}

/// Gets the Windows Terminal settings file path.
///
/// # Returns
///
/// * `Result<PathBuf, std::io::Error>` - Path to settings.json
fn get_windows_terminal_settings_path() -> Result<PathBuf, std::io::Error> {
    let local_app_data = std::env::var("LOCALAPPDATA").map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "LOCALAPPDATA environment variable not found",
        )
    })?;

    let settings_path = PathBuf::from(local_app_data)
        .join("Packages")
        .join("Microsoft.WindowsTerminal_8wekyb3d8bbwe")
        .join("LocalState")
        .join("settings.json");

    Ok(settings_path)
}

/// Generates a deterministic GUID from a string (for ESP-IDF version).
///
/// # Parameters
///
/// * `input` - String to generate GUID from (e.g., "esp-idf-5.4.2")
///
/// # Returns
///
/// * `String` - A valid GUID string
fn generate_guid_from_string(input: &str) -> String {
    let mut hasher = DefaultHasher::new();
    input.hash(&mut hasher);
    let hash = hasher.finish();

    // Create a deterministic GUID-like string from the hash
    // Format: xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx
    format!(
        "{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}",
        (hash & 0xFFFFFFFF) as u32,
        ((hash >> 32) & 0xFFFF) as u16,
        ((hash >> 48) & 0xFFF) as u16,
        ((hash >> 16) & 0xFFFF) as u16 | 0x8000, // Set variant bits
        hash & 0xFFFFFFFFFFFF
    )
}

/// Creates a Windows Terminal profile entry for ESP-IDF.
///
/// # Parameters
///
/// * `profile_script_path` - Path to the PowerShell profile script to source
/// * `idf_version` - ESP-IDF version string
/// * `icon_path` - Optional path to icon file
///
/// # Returns
///
/// * `Value` - JSON object representing the Windows Terminal profile
fn create_terminal_profile(
    profile_script_path: &str,
    idf_version: &str,
    icon_path: Option<&str>,
) -> Value {
    // Generate a valid GUID based on the version string
    let guid = format!(
        "{{{}}}",
        generate_guid_from_string(&format!("esp-idf-{}", idf_version))
    );
    let name = format!("ESP-IDF {}", idf_version);

    let mut profile = json!({
        "guid": guid,
        "name": name,
        "commandline": format!(
            "\"{}\" -NoExit -ExecutionPolicy Bypass -NoProfile -Command \"& {{. '{}' }}\"",
            command_executor::find_powershell().display(),
            profile_script_path.replace("\\", "\\\\")
        ),
        "hidden": false,
        "startingDirectory": "%USERPROFILE%\\Desktop"
    });

    if let Some(icon) = icon_path {
        profile["icon"] = json!(icon);
    }

    profile
}

/// Adds or updates an ESP-IDF profile in Windows Terminal settings.
///
/// # Parameters
///
/// * `profile_script_path` - Path to the PowerShell profile script
/// * `idf_version` - ESP-IDF version string
/// * `icon_path` - Optional path to icon file
///
/// # Returns
///
/// * `Result<String, std::io::Error>` - Success message
pub fn add_windows_terminal_profile(
    profile_script_path: &str,
    idf_version: &str,
    icon_path: Option<&str>,
) -> Result<String, std::io::Error> {
    let settings_path = get_windows_terminal_settings_path()?;

    if !settings_path.exists() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Windows Terminal settings.json not found. Is Windows Terminal installed?",
        ));
    }

    // Read existing settings
    let settings_content = fs::read_to_string(&settings_path)?;
    let mut settings: Value = serde_json::from_str(&settings_content).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Failed to parse settings.json: {}", e),
        )
    })?;

    // Get or create profiles list
    if settings.get("profiles").is_none() {
        settings["profiles"] = json!({ "list": [] });
    }

    let profiles_list = settings["profiles"]["list"].as_array_mut().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "profiles.list is not an array",
        )
    })?;

    // Create new profile
    let new_profile = create_terminal_profile(profile_script_path, idf_version, icon_path);
    let profile_guid = new_profile["guid"].as_str().unwrap();

    // Check if profile already exists and remove it
    profiles_list.retain(|p| {
        p.get("guid")
            .and_then(|g| g.as_str())
            .map(|g| g != profile_guid)
            .unwrap_or(true)
    });

    // Add new profile
    profiles_list.push(new_profile);

    // Write back to file with pretty formatting
    let formatted = serde_json::to_string_pretty(&settings)
        .map_err(|e| std::io::Error::other(format!("Failed to serialize settings: {}", e)))?;

    fs::write(&settings_path, formatted)?;

    Ok(format!(
        "Windows Terminal profile 'ESP-IDF {}' added successfully.\nRestart Windows Terminal to see the new profile in the dropdown.",
        idf_version
    ))
}

/// Removes an ESP-IDF profile from Windows Terminal settings.
///
/// # Parameters
///
/// * `idf_version` - ESP-IDF version string
///
/// # Returns
///
/// * `Result<String, std::io::Error>` - Success message
pub fn remove_windows_terminal_profile(idf_version: &str) -> Result<String, std::io::Error> {
    let settings_path = get_windows_terminal_settings_path()?;

    if !settings_path.exists() {
        return Ok("Windows Terminal settings.json not found.".to_string());
    }

    // Read existing settings
    let settings_content = fs::read_to_string(&settings_path)?;
    let mut settings: Value = serde_json::from_str(&settings_content).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Failed to parse settings.json: {}", e),
        )
    })?;

    let profile_guid = format!(
        "{{{}}}",
        generate_guid_from_string(&format!("esp-idf-{}", idf_version))
    );

    // Get profiles list
    let profiles_list = settings["profiles"]["list"].as_array_mut().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "profiles.list is not an array",
        )
    })?;

    let initial_count = profiles_list.len();

    // Remove profile with matching GUID
    profiles_list.retain(|p| {
        p.get("guid")
            .and_then(|g| g.as_str())
            .map(|g| g != profile_guid)
            .unwrap_or(true)
    });

    if profiles_list.len() == initial_count {
        return Ok(format!(
            "Windows Terminal profile 'ESP-IDF {}' not found.",
            idf_version
        ));
    }

    // Write back to file
    let formatted = serde_json::to_string_pretty(&settings)
        .map_err(|e| std::io::Error::other(format!("Failed to serialize settings: {}", e)))?;

    fs::write(&settings_path, formatted)?;

    Ok(format!(
        "Windows Terminal profile 'ESP-IDF {}' removed successfully.",
        idf_version
    ))
}

/// Checks if an ESP-IDF profile exists in Windows Terminal settings.
///
/// # Parameters
///
/// * `idf_version` - ESP-IDF version string
///
/// # Returns
///
/// * `Result<bool, std::io::Error>` - True if profile exists
pub fn is_windows_terminal_profile_installed(idf_version: &str) -> Result<bool, std::io::Error> {
    let settings_path = get_windows_terminal_settings_path()?;

    if !settings_path.exists() {
        return Ok(false);
    }

    let settings_content = fs::read_to_string(&settings_path)?;
    let settings: Value = serde_json::from_str(&settings_content).map_err(|e| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("Failed to parse settings.json: {}", e),
        )
    })?;

    let profile_guid = format!(
        "{{{}}}",
        generate_guid_from_string(&format!("esp-idf-{}", idf_version))
    );

    if let Some(profiles) = settings["profiles"]["list"].as_array() {
        for profile in profiles {
            if let Some(guid) = profile.get("guid").and_then(|g| g.as_str()) {
                if guid == profile_guid {
                    return Ok(true);
                }
            }
        }
    }

    Ok(false)
}

/// Creates a PowerShell profile script and adds it to Windows Terminal.
/// This combines profile creation with Windows Terminal integration.
///
/// # Parameters
///
/// * `profile_path` - Directory where to create the profile script
/// * `idf_path` - Path to ESP-IDF
/// * `idf_version` - ESP-IDF version
/// * `idf_tools_path` - Path to ESP-IDF tools
/// * `idf_python_env_path` - Optional Python environment path
/// * `export_paths` - Paths to add to PATH
/// * `env_var_pairs` - Environment variables to set
/// * `icon_path` - Optional icon path for Windows Terminal
///
/// # Returns
///
/// * `Result<String, std::io::Error>` - Success message
#[allow(clippy::too_many_arguments)]
pub fn create_windows_terminal_idf_profile(
    profile_path: &str,
    idf_path: &str,
    idf_version: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    icon_path: Option<&str>,
    python_bin_path: &str,
) -> Result<String, std::io::Error> {
    // First create the PowerShell profile script
    // (reuse your existing create_powershell_profile function)
    let profile_script_path = create_powershell_profile(
        profile_path,
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
    )?;

    // Then add it to Windows Terminal
    let result = add_windows_terminal_profile(&profile_script_path, idf_version, icon_path)?;

    Ok(format!(
        "Profile script created: {}\n{}",
        profile_script_path, result
    ))
}

/// Creates a PowerShell profile script for the ESP-IDF tools.
///
/// # Parameters
///
/// * `profile_path` - A string representing the path where the PowerShell profile script should be created.
/// * `idf_path` - A string representing the path to the ESP-IDF repository.
/// * `idf_tools_path` - A string representing the path to the ESP-IDF tools directory.
///
/// # Returns
///
/// * `Result<String, std::io::Error>` - On success, returns the path to the created PowerShell profile script.
///   On error, returns an `std::io::Error` indicating the cause of the error.
#[allow(clippy::too_many_arguments)]
fn create_powershell_profile(
    profile_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<String, std::io::Error> {
    let profile_template = include_str!("../../powershell_scripts/idf_tools_profile_template.ps1");
    let activate_script_path = format!(
        "{}\\Microsoft.{}.PowerShell_profile.ps1",
        profile_path, idf_version
    );
    let params = ProfileParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_script_path),
        deactivate_script_path: None,
    };
    let variables = build_powershell_variables(&params);
    render_and_write_profile(
        profile_path,
        "powershell_profile",
        profile_template,
        variables,
        &format!("Microsoft.{}.PowerShell_profile.ps1", idf_version),
    )
}

/// Creates a PowerShell deactivation script for the ESP-IDF tools.
///
/// Mirrors the matching `Microsoft.<ver>.PowerShell_profile.ps1`:
/// unsets the same env vars, strips toolchain PATH prefixes, removes
/// the IDF functions/aliases, and deactivates the Python venv.
#[allow(clippy::too_many_arguments)]
fn create_powershell_deactivate_profile(
    profile_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<String, std::io::Error> {
    let profile_template =
        include_str!("../../powershell_scripts/idf_tools_profile_deactivate_template.ps1");
    let activate_script_path = format!(
        "{}\\Microsoft.{}.PowerShell_profile.ps1",
        profile_path, idf_version
    );
    let deactivate_script_path = format!(
        "{}\\Microsoft.{}.PowerShell_deactivate.ps1",
        profile_path, idf_version
    );
    let params = ProfileParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_script_path),
        deactivate_script_path: Some(deactivate_script_path),
    };
    let variables = build_powershell_variables(&params);
    render_and_write_profile(
        profile_path,
        "powershell_deactivate_profile",
        profile_template,
        variables,
        &format!("Microsoft.{}.PowerShell_deactivate.ps1", idf_version),
    )
}

/// Creates a batch file profile script for the ESP-IDF tools.
///
/// # Parameters
///
/// * `profile_path` - A string representing the path where the batch profile script should be created.
/// * `idf_path` - A string representing the path to the ESP-IDF repository.
/// * `idf_tools_path` - A string representing the path to the ESP-IDF tools directory.
///
/// # Returns
///
/// * `Result<String, std::io::Error>` - On success, returns the path to the created batch profile script.
///   On error, returns an `std::io::Error` indicating the cause of the error.
#[allow(clippy::too_many_arguments)]
fn create_batch_profile(
    profile_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<String, std::io::Error> {
    let profile_template = include_str!("../../powershell_scripts/idf_tools_profile_template.bat");
    let activate_script_path = format!("{}\\Microsoft.{}_profile.bat", profile_path, idf_version);
    let params = ProfileParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_script_path),
        deactivate_script_path: None,
    };
    let variables = build_batch_variables(&params);
    render_and_write_profile(
        profile_path,
        "batch_profile",
        profile_template,
        variables,
        &format!("Microsoft.{}_profile.bat", idf_version),
    )
}

/// Creates a CMD batch deactivation script for the ESP-IDF tools.
///
/// Mirrors the matching `Microsoft.<ver>_profile.bat`: unsets the same
/// env vars, strips toolchain PATH prefixes, removes the IDF doskey
/// aliases, and deactivates the Python venv.
#[allow(clippy::too_many_arguments)]
fn create_batch_deactivate_profile(
    profile_path: &str,
    idf_path: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    idf_version: &str,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<String, std::io::Error> {
    let profile_template =
        include_str!("../../powershell_scripts/idf_tools_profile_deactivate_template.bat");
    let activate_script_path = format!("{}\\Microsoft.{}_profile.bat", profile_path, idf_version);
    let deactivate_script_path =
        format!("{}\\Microsoft.{}_deactivate.bat", profile_path, idf_version);
    let params = ProfileParams {
        idf_path,
        idf_tools_path,
        idf_python_env_path,
        idf_version,
        export_paths,
        env_var_pairs,
        python_bin_path,
        activate_script_path: Some(activate_script_path),
        deactivate_script_path: Some(deactivate_script_path),
    };
    let variables = build_batch_variables(&params);
    render_and_write_profile(
        profile_path,
        "batch_deactivate_profile",
        profile_template,
        variables,
        &format!("Microsoft.{}_deactivate.bat", idf_version),
    )
}

/// Creates a desktop shortcut for the IDF tools using PowerShell on Windows.
///
/// # Parameters
///
/// * `idf_path` - A string representing the path to the ESP-IDF repository.
/// * `idf_tools_path` - A string representing the path to the IDF tools directory.
///
/// # Return Value
///
/// * `Result<String, std::io::Error>` - On success, returns a string indicating the output of the PowerShell script.
///   On error, returns an `std::io::Error` indicating the cause of the error.
#[allow(clippy::too_many_arguments)]
pub fn create_desktop_shortcut(
    profile_path: &str,
    idf_path: &str,
    idf_version: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<String, std::io::Error> {
    match std::env::consts::OS {
        "windows" => {
            let filename = match create_powershell_profile(
                profile_path,
                idf_path,
                idf_tools_path,
                idf_python_env_path,
                idf_version,
                export_paths,
                env_var_pairs,
                python_bin_path,
            ) {
                Ok(filename) => filename,
                Err(err) => {
                    error!("Failed to create PowerShell profile: {}\nFix: Check free space and write permission on the install path.\nDocs: EIM-E501 or EIM-E502 in the EIM troubleshooting guide", err);
                    return Err(err);
                }
            };
            let icon = include_bytes!("../../icons/eim.ico");
            let mut home = dirs::home_dir().unwrap();
            home.push("Icons");
            let _ = ensure_path(home.to_str().unwrap());
            home.push("eim.ico");
            fs::write(&home, icon).expect("Unable to write file");
            let powershell_script_template =
                include_str!("../../powershell_scripts/create_desktop_shortcut_template.ps1");

            let variables = vec![
                ("custom_profile_filename", filename.clone()),
                ("name", idf_version.to_string()),
                (
                    "powershell_path",
                    command_executor::find_powershell().display().to_string(),
                ),
            ];
            let rendered = render_template(powershell_script_template, &variables);

            let output = match run_powershell_script(&rendered) {
                Ok(o) => o,
                Err(err) => {
                    error!("Failed to execute PowerShell script: {}", err);
                    return Err(std::io::Error::other("Failed to execute PowerShell script"));
                }
            };

            Ok(output)
        }
        _ => {
            warn!("Creating desktop shortcut is only supported on Windows.");
            Ok("Unimplemented on this platform.".to_string())
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn create_desktop_shortcut_and_terminal_profile(
    profile_path: &str,
    idf_path: &str,
    idf_version: &str,
    idf_tools_path: &str,
    idf_python_env_path: Option<&str>,
    export_paths: Vec<String>,
    env_var_pairs: Vec<(String, String)>,
    python_bin_path: &str,
) -> Result<String, std::io::Error> {
    // Create desktop shortcut (your existing code)
    let shortcut_result = create_desktop_shortcut(
        profile_path,
        idf_path,
        idf_version,
        idf_tools_path,
        idf_python_env_path,
        export_paths.clone(),
        env_var_pairs.clone(),
        python_bin_path,
    )?;

    // Get icon path
    let mut icon_path = dirs::home_dir().unwrap();
    icon_path.push("Icons");
    icon_path.push("eim.ico");

    // Add to Windows Terminal
    let terminal_result = create_windows_terminal_idf_profile(
        profile_path,
        idf_path,
        idf_version,
        idf_tools_path,
        idf_python_env_path,
        export_paths,
        env_var_pairs,
        Some(icon_path.to_str().unwrap()),
        python_bin_path,
    )?;

    Ok(format!("{}\n\n{}", shortcut_result, terminal_result))
}

/// Retrieves the path to the local data directory for storing logs.
///
/// This function uses the `dirs` crate to find the appropriate directory for storing logs.
/// If the local data directory is found, it creates a subdirectory named "logs" within it.
/// If the directory creation fails, it returns an error.
///
/// # Returns
///
/// * `Some(PathBuf)` if the local data directory and log directory are successfully created.
/// * `None` if the local data directory cannot be determined.
///
pub fn get_log_directory() -> Option<PathBuf> {
    // Use the dirs crate to find the local data directory
    dirs::data_local_dir().map(|data_dir| {
        // Create a subdirectory named "logs" within the local data directory
        let log_dir = data_dir.join("eim").join("logs");

        // Attempt to create the log directory
        std::fs::create_dir_all(&log_dir).expect("Failed to create log directory");

        // Return the path to the log directory
        log_dir
    })
}
/// Verifies the SHA256 checksum of a file against an expected checksum.
///
/// # Arguments
///
/// * `expected_checksum` - A string representing the expected SHA256 checksum.
/// * `file_path` - A string representing the path to the file to be verified.
///
/// # Returns
///
/// * `Ok(true)` if the file's checksum matches the expected checksum.
/// * `Ok(false)` if the file does not exist or its checksum does not match the expected checksum.
/// * `Err(io::Error)` if an error occurs while opening or reading the file.
pub fn verify_file_checksum(expected_checksum: &str, file_path: &str) -> Result<bool, io::Error> {
    if !Path::new(file_path).exists() {
        return Ok(false);
    }

    let mut file = File::open(file_path)?;

    let mut hasher = Sha256::new();

    let mut buffer = [0; 1024];
    loop {
        let bytes_read = file.read(&mut buffer)?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }

    // Get the final hash
    let result = hasher.finalize();

    // Convert the hash to a hexadecimal string
    let computed_checksum = format!("{:x}", result);

    // Compare the computed checksum with the expected checksum
    Ok(computed_checksum == expected_checksum)
}

/// Sets up the environment variables required for the ESP-IDF build system.
///
/// # Parameters
///
/// * `tool_install_directory`: A reference to a `PathBuf` representing the directory where the ESP-IDF tools are installed.
/// * `idf_path`: A reference to a `PathBuf` representing the path to the ESP-IDF framework directory.
///
/// # Return
///
/// * `Result<Vec<(String, String)>, String>`:
///   - On success, returns a `Vec` of tuples containing the environment variable names and their corresponding values.
///   - On error, returns a `String` describing the error.
///
pub fn setup_environment_variables(
    tool_install_directory: &Path,
    idf_path: &Path,
) -> Result<Vec<(String, String)>, String> {
    let mut env_vars = vec![];

    let instal_dir_string = tool_install_directory.to_str().unwrap().to_string();
    env_vars.push(("IDF_TOOLS_PATH".to_string(), instal_dir_string));
    env_vars.push((
        "IDF_COMPONENT_LOCAL_STORAGE_URL".to_string(),
        format!("file://{}", tool_install_directory.to_str().unwrap()),
    ));
    let idf_path_string = idf_path.to_str().unwrap().to_string();
    env_vars.push(("IDF_PATH".to_string(), idf_path_string));
    env_vars.push((
        "ESP_ROM_ELF_DIR".to_string(),
        get_elf_rom_dir(tool_install_directory)
            .unwrap()
            .to_str()
            .unwrap()
            .to_string(),
    ));
    env_vars.push((
        "OPENOCD_SCRIPTS".to_string(),
        get_openocd_scripts_folder(tool_install_directory).unwrap(),
    ));

    Ok(env_vars)
}

/// Retrieves the path to the ELF (Executable and Linkable Format) ROM directory.
///
/// # Parameters
///
/// * `idf_tools_path` - A reference to a `PathBuf` representing the path to the IDF tools directory.
///
/// # Return
///
/// * `Result<PathBuf, std::io::Error>` - On success, returns a `PathBuf` representing the path to the ELF ROM directory.
///   On error, returns a `std::io::Error` indicating the cause of the error.
fn get_elf_rom_dir(idf_tools_path: &Path) -> Result<PathBuf, std::io::Error> {
    let elf_rom_dir = idf_tools_path.join("esp-rom-elfs");
    if elf_rom_dir.exists() {
        let mut subdirs = vec![];
        // Read the entries in the elf_rom_dir
        for entry in fs::read_dir(&elf_rom_dir)? {
            let entry = entry?;
            let path = entry.path();

            // Check if the entry is a directory and add it to the vector
            if path.is_dir() {
                subdirs.push(path);
            }
        }

        // Sort the subdirectories
        subdirs.sort();
        if let Some(last_subdir) = subdirs.last() {
            log::info!("ELF ROM directory found: {}", last_subdir.display());
            return Ok(last_subdir.clone());
        } else {
            log::warn!("No ELF ROM directories found in {}", elf_rom_dir.display());
        }
    } else {
        log::warn!("No ELF ROM directories found in {}", elf_rom_dir.display());
    }
    Ok(elf_rom_dir)
}

/// Retrieves the path to the OpenOCD scripts folder within the IDF tools directory.
///
/// # Parameters
///
/// * `idf_tools_path` - A reference to a `PathBuf` representing the path to the IDF tools directory.
///
/// # Return
///
/// * `Result<PathBuf, std::io::Error>` - On success, returns a `PathBuf` representing the path to the OpenOCD scripts folder.
///   On error, returns a `std::io::Error` indicating the cause of the error.
fn get_openocd_scripts_folder(idf_tools_path: &Path) -> Result<String, std::io::Error> {
    let search_path = idf_tools_path.join("openocd-esp32");

    let result = find_directories_by_name(&search_path, "scripts");

    if result.is_empty() {
        log::warn!("No OpenOCD scripts found in {}", search_path.display());
        return Ok(String::new());
    } else if result.len() > 1 {
        log::warn!(
            "Multiple OpenOCD scripts found in {}, using the first one",
            search_path.display()
        );
    }

    Ok(result[0].clone())
}

pub enum DownloadProgress {
    Start(String),
    Progress(u64, u64), // (downloaded, total)
    Downloaded(String),
    Verified(String),
    Extracted(String, String), // (url, destination_path)
    Indeterminate(u64),        // downloaded
    Complete,
    Error(String),
}
pub async fn download_file(
    url: &str,
    destination_path: &str,
    progress_sender: Option<Sender<DownloadProgress>>,
) -> Result<(), std::io::Error> {
    download_file_and_rename(
        url,
        destination_path,
        progress_sender,
        None, // No new name provided
        3,
    )
    .await
}

/// Retries can reuse a partial response with a known length and a strong ETag.
/// Only bytes written during this call are eligible for reuse.
pub async fn download_file_and_rename(
    url: &str,
    destination_path: &str,
    progress_sender: Option<Sender<DownloadProgress>>,
    new_name: Option<&str>,
    max_retries: u32,
) -> Result<(), std::io::Error> {
    let client: reqwest::Client = reqwest::Client::new();
    let retries = max_retries.max(1); // At least one attempt

    let filename = if let Some(new_name) = new_name {
        new_name.to_string()
    } else {
        Path::new(&url)
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or("file")
            .to_string()
    };

    let file_path = Path::new(destination_path).join(&filename);

    download_with_retries(&client, url, &file_path, progress_sender, retries).await
}

async fn download_with_retries(
    client: &reqwest::Client,
    url: &str,
    file_path: &Path,
    progress_sender: Option<Sender<DownloadProgress>>,
    retries: u32,
) -> Result<(), std::io::Error> {
    let mut partial = None;
    for attempt in 1..=retries {
        if attempt > 1 {
            let delay = std::time::Duration::from_secs(2u64.pow(attempt - 1)); // 2s, 4s, 8s, 16s...
            log::info!(
                "Retry {}/{} for {} in {:.1}s",
                attempt,
                retries,
                url,
                delay.as_secs_f64()
            );
            tokio::time::sleep(delay).await;
        }

        let result = attempt_download(client, url, file_path, &progress_sender, &mut partial).await;

        match result {
            Ok(()) => return Ok(()),
            Err(e) => {
                log::warn!(
                    "Download attempt {}/{} failed for {}: {}\nEIM is still retrying. If the command fails after the retries, run it again with --mirror, --idf-mirror, or --pypi-mirror. If it keeps failing, use an offline archive (--use-local-archive).\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e302",
                    attempt,
                    retries,
                    url,
                    e
                );

                if attempt == retries {
                    if let Some(sender) = &progress_sender {
                        let _ = sender.send(DownloadProgress::Error(format!(
                            "All {} attempts failed for {}: {}",
                            retries, url, e
                        )));
                    }
                    return Err(e);
                }
            }
        }
    }

    unreachable!()
}

// Keep the open handle so a retry never appends to an unrelated cached file.
struct PartialDownload {
    file: File,
    etag: reqwest::header::HeaderValue,
    total: u64,
    written: u64,
}

async fn attempt_download(
    client: &reqwest::Client,
    url: &str,
    file_path: &Path,
    progress_sender: &Option<Sender<DownloadProgress>>,
    partial: &mut Option<PartialDownload>,
) -> Result<(), std::io::Error> {
    use reqwest::header::{
        ACCEPT_ENCODING, CONTENT_ENCODING, CONTENT_RANGE, ETAG, IF_RANGE, RANGE,
    };
    use reqwest::StatusCode;

    let mut request = client.get(url).header(ACCEPT_ENCODING, "identity");
    if let Some(saved) = partial.as_ref() {
        request = request
            .header(RANGE, format!("bytes={}-", saved.written))
            .header(IF_RANGE, saved.etag.clone());
    }
    let mut response = request.send().await.map_err(std::io::Error::other)?;

    let mut downloaded = 0;
    let mut total_size = response.content_length();
    let mut file;
    let validator;
    if response.status() == StatusCode::PARTIAL_CONTENT {
        let previous = partial
            .take()
            .ok_or_else(|| std::io::Error::other("Unexpected 206"))?;
        let expected = format!(
            "bytes {}-{}/{}",
            previous.written,
            previous.total - 1,
            previous.total
        );
        let headers = response.headers();
        if headers.get_all(CONTENT_RANGE).iter().count() != 1
            || headers.get_all(ETAG).iter().count() > 1
            || headers.get(CONTENT_RANGE).map(|v| v.as_bytes()) != Some(expected.as_bytes())
            // A server honoring If-Range may omit the ETag on a 206.
            || headers.get(ETAG).is_some_and(|tag| tag != previous.etag)
            || headers.contains_key(CONTENT_ENCODING)
            || total_size.is_some_and(|n| n != previous.total - previous.written)
        {
            return Err(std::io::Error::other("Invalid resume response"));
        }
        total_size = Some(previous.total);
        downloaded = previous.written;
        validator = Some(previous.etag);
        file = previous.file;
    } else if response.status() == StatusCode::OK {
        // If-Range no longer matches, or ranges are unsupported. Replace the prefix.
        *partial = None;
        if response.headers().contains_key(CONTENT_RANGE) {
            return Err(std::io::Error::other(
                "Unexpected Content-Range on full response",
            ));
        }
        validator = response
            .headers()
            .get(ETAG)
            .filter(|tag| {
                let bytes = tag.as_bytes();
                bytes.len() >= 2
                    && bytes.starts_with(b"\"")
                    && bytes.ends_with(b"\"")
                    && bytes[1..bytes.len() - 1]
                        .iter()
                        .all(|&b| b >= 0x21 && b != b'"' && b != 0x7f)
                    && response.headers().get_all(ETAG).iter().count() == 1
                    && !response.headers().contains_key(CONTENT_ENCODING)
            })
            .cloned();
        file = File::create(file_path)?;
    } else {
        if response.status() == StatusCode::RANGE_NOT_SATISFIABLE {
            *partial = None;
        }
        return Err(std::io::Error::other(format!(
            "HTTP error: {}",
            response.status()
        )));
    }

    if total_size.is_none() {
        log::debug!(
            "No Content-Length header for {}; progress will be indeterminate",
            url
        );
    }

    log::debug!("Downloading {} to {}", url, file_path.display());

    loop {
        let chunk = match response.chunk().await {
            Ok(Some(chunk)) => chunk,
            Ok(None) if total_size.is_none_or(|total| downloaded == total) => break,
            result => {
                if let (Some(etag), Some(total)) = (validator, total_size) {
                    if downloaded > 0 && downloaded < total {
                        *partial = Some(PartialDownload {
                            file,
                            etag,
                            total,
                            written: downloaded,
                        });
                    }
                }
                return Err(result
                    .err()
                    .map(std::io::Error::other)
                    .unwrap_or_else(|| std::io::Error::other("Incomplete download")));
            }
        };
        downloaded += chunk.len() as u64;
        if total_size.is_some_and(|total| downloaded > total) {
            return Err(std::io::Error::other("Download exceeded expected size"));
        }
        file.write_all(&chunk)?;

        if let Some(sender) = progress_sender {
            let progress = if let Some(total) = total_size {
                DownloadProgress::Progress(downloaded, total)
            } else {
                DownloadProgress::Indeterminate(downloaded)
            };
            if let Err(e) = sender.send(progress) {
                return Err(std::io::Error::other(format!(
                    "Failed to send progress: {}",
                    e
                )));
            }
        }
    }

    if let Some(sender) = progress_sender {
        if let Err(e) = sender.send(DownloadProgress::Complete) {
            log::warn!("Failed to send completion: {}", e);
        }
    }

    Ok(())
}

#[cfg(test)]
mod resume_tests {
    use super::{download_with_retries, DownloadProgress};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    const INTERRUPTED: &str = "200 OK\r\nETag: \"v1\"\r\nContent-Length: 6\r\n\r\nabc";
    const REMAINDER: &str =
        "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\ndef";

    // Each response gets its own connection so closing it can simulate a truncated body.
    async fn check_download(
        steps: Vec<(&'static str, Option<u64>)>,
        expected: &str,
        success: bool,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/archive", listener.local_addr().unwrap());
        let attempts = steps.len();
        let server = std::thread::spawn(move || {
            for (response, offset) in steps {
                let (mut socket, _) = listener.accept().unwrap();
                let headers = BufReader::new(&socket)
                    .lines()
                    .map(|line| line.unwrap().to_ascii_lowercase())
                    .take_while(|line| !line.is_empty())
                    .collect::<Vec<_>>();
                assert!(headers.iter().any(|h| h == "accept-encoding: identity"));
                if let Some(offset) = offset {
                    assert!(headers.contains(&format!("range: bytes={offset}-")));
                    assert!(headers.iter().any(|h| h == "if-range: \"v1\""));
                } else {
                    assert!(!headers
                        .iter()
                        .any(|h| h.starts_with("range:") || h.starts_with("if-range:")));
                }
                write!(socket, "HTTP/1.1 {response}").unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let (tx, rx) = mpsc::channel();
        let result = download_with_retries(&client, &url, &path, Some(tx), attempts as u32).await;
        assert_eq!(result.is_ok(), success, "{result:?}");
        server.join().unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), expected);
        let events = rx.try_iter().collect::<Vec<_>>();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, DownloadProgress::Complete))
                .count(),
            usize::from(success)
        );
        if success {
            let size = expected.len() as u64;
            assert!(
                matches!(events.as_slice(), [.., DownloadProgress::Progress(n, total), DownloadProgress::Complete] if *n == size && *total == size)
            );
        }
    }

    #[tokio::test]
    async fn resume_after_multiple_interruptions() {
        let short =
            "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 3\r\n\r\nd";
        let tail = "206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes 4-5/6\r\nContent-Length: 2\r\n\r\nef";
        check_download(
            vec![(INTERRUPTED, None), (short, Some(3)), (tail, Some(4))],
            "abcdef",
            true,
        )
        .await;
    }

    #[tokio::test]
    async fn validate_range_before_appending() {
        for (response, expected, success) in [
            (REMAINDER, "abcdef", true),
            (
                "200 OK\r\nETag: \"v2\"\r\nContent-Length: 3\r\n\r\ndef",
                "def",
                true,
            ),
            (
                "206 Partial Content\r\nContent-Range: bytes 2-4/6\r\nContent-Length: 3\r\n\r\ndef",
                "abc",
                false,
            ),
            (
                "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nETag: \"v2\"\r\n\r\ndef",
                "abc",
                false,
            ),
            (
                "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Length: 2\r\n\r\nde",
                "abc",
                false,
            ),
            (
                "206 Partial Content\r\nContent-Range: bytes 3-5/6\r\nContent-Range: bytes 0-2/6\r\n\r\ndef",
                "abc",
                false,
            ),
        ] {
            check_download(
                vec![(INTERRUPTED, None), (response, Some(3))],
                expected,
                success,
            )
            .await;
        }
    }

    #[tokio::test]
    async fn restart_after_range_rejection() {
        check_download(
            vec![
                (INTERRUPTED, None),
                (
                    "416 Range Not Satisfiable\r\nContent-Length: 0\r\n\r\n",
                    Some(3),
                ),
                ("200 OK\r\nContent-Length: 3\r\n\r\nxyz", None),
            ],
            "xyz",
            true,
        )
        .await;
    }

    #[tokio::test]
    async fn restart_without_a_strong_validator() {
        for first in [
            "200 OK\r\nContent-Length: 6\r\n\r\nabc",
            "200 OK\r\nETag: W/\"v1\"\r\nContent-Length: 6\r\n\r\nabc",
            "200 OK\r\nETag: \"v1\", \"v2\"\r\nContent-Length: 6\r\n\r\nabc",
        ] {
            check_download(
                vec![
                    (first, None),
                    ("200 OK\r\nContent-Length: 3\r\n\r\nxyz", None),
                ],
                "xyz",
                true,
            )
            .await;
        }
    }
}

#[derive(Error, Debug)]
pub enum DecompressionError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("Zip error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("Unsupported archive format")]
    UnsupportedFormat,
}

/// Decompresses an archive file into the specified destination directory.
///
/// # Parameters
///
/// * `archive_path`: A string representing the path to the archive file to be decompressed.
/// * `destination_path`: A string representing the path to the directory where the archive should be decompressed.
///
/// # Returns
///
/// * `Ok(())` if the decompression is successful.
/// * `Err(DecompressionError)` if an error occurs during the decompression process.
///
/// # Errors
///
/// This function can return the following errors:
///
/// * `DecompressionError::Io`: An error occurred while performing I/O operations.
/// * `DecompressionError::Zip`: An error occurred while decompressing a ZIP archive.
/// * `DecompressionError::UnsupportedFormat`: The specified archive format is not supported.
pub fn decompress_archive(
    archive_path: &str,
    destination_path: &str,
) -> Result<(), DecompressionError> {
    let archive_path = Path::new(&archive_path);
    let destination_path = Path::new(&destination_path);

    if !destination_path.exists() {
        std::fs::create_dir_all(destination_path)?;
    }

    let result = match archive_path.extension().and_then(|ext| ext.to_str()) {
        Some("zip") | Some("ZIP") => decompress_zip(archive_path, destination_path),
        Some("tar") | Some("TAR") => decompress_tar(archive_path, destination_path),
        Some("gz") | Some("tgz") | Some("GZ") | Some("TGZ") => {
            if archive_path.to_str().unwrap_or("").ends_with(".tar.gz")
                || archive_path.extension().unwrap() == "tgz"
            {
                decompress_tar_gz(archive_path, destination_path)
            } else {
                Err(DecompressionError::UnsupportedFormat)
            }
        }
        Some("xz") => {
            if archive_path.to_str().unwrap_or("").ends_with(".tar.xz") {
                decompress_tar_xz(archive_path, destination_path)
            } else {
                Err(DecompressionError::UnsupportedFormat)
            }
        }
        Some("bz2") => {
            if archive_path.to_str().unwrap_or("").ends_with(".tar.bz2") {
                decompress_tar_bz2(archive_path, destination_path)
            } else {
                Err(DecompressionError::UnsupportedFormat)
            }
        }
        _ => Err(DecompressionError::UnsupportedFormat),
    };
    // Check the result of the decompression
    // if the file already exists, skip the decompression
    match result {
        Ok(_) => {
            log::info!("Decompression completed successfully.");
            Ok(())
        }
        Err(e) => match e {
            DecompressionError::Io(err) => {
                if err.kind() == io::ErrorKind::AlreadyExists {
                    info!("File already exists, skipping decompression.");
                    return Ok(());
                }
                log::error!("I/O error: {}", err);
                Err(DecompressionError::Io(err))
            }
            DecompressionError::Zip(err) => {
                log::error!("ZIP error: {}", err);
                Err(DecompressionError::Zip(err))
            }
            DecompressionError::UnsupportedFormat => {
                log::error!("Unsupported archive format.");
                Err(DecompressionError::UnsupportedFormat)
            }
        },
    }
}

fn decompress_zip(archive_path: &Path, destination_path: &Path) -> Result<(), DecompressionError> {
    log::info!(
        "Decompressing {} to {}",
        archive_path.display(),
        destination_path.display()
    );

    if !Path::new(archive_path).exists() {
        log::error!("File does not exist.");
        return Err(DecompressionError::Io(io::Error::new(
            io::ErrorKind::NotFound,
            "Archive file not found",
        )));
    }

    // First, try using ZipArchive for all platforms
    let zip_result = (|| {
        let file = File::open(archive_path)?;
        let mut archive = ZipArchive::new(file)?;

        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            let outpath = match file.enclosed_name() {
                Some(path) => destination_path.join(path),
                None => continue,
            };

            if file.name().ends_with('/') {
                std::fs::create_dir_all(&outpath)?;
            } else {
                if let Some(p) = outpath.parent() {
                    if !p.exists() {
                        std::fs::create_dir_all(p)?;
                    }
                }
                let mut outfile = File::create(&outpath)?;
                io::copy(&mut file, &mut outfile)?;
            }
        }
        Ok(())
    })();

    // If ZipArchive failed and we're on Windows, fall back to PowerShell
    if let Err(err) = zip_result {
        if std::env::consts::OS == "windows" {
            log::warn!(
                "ZipArchive decompression failed: {}. Falling back to PowerShell approach.",
                err
            );

            let executor = crate::command_executor::get_executor();
            let archive_path_str = archive_path.to_string_lossy().to_string();
            let destination_path_str = destination_path.to_string_lossy().to_string();

            // Create a separate thread to run the PowerShell command
            let handle = std::thread::spawn(move || {
                let script = format!(
                    "Expand-Archive -Path '{}' -DestinationPath '{}' -Force",
                    archive_path_str, destination_path_str
                );

                executor.run_script_from_string(&script)
            });

            // Wait for the thread to complete
            match handle.join() {
                Ok(result) => match result {
                    Ok(output) => {
                        if !output.status.success() {
                            let error_message = String::from_utf8_lossy(&output.stderr);
                            log::error!("PowerShell decompression failed: {}", error_message);
                            return Err(DecompressionError::Io(io::Error::other(format!(
                                "PowerShell decompression failed: {}",
                                error_message
                            ))));
                        }
                        Ok(())
                    }
                    Err(e) => {
                        log::error!("Failed to execute PowerShell command: {}", e);
                        Err(DecompressionError::Io(e))
                    }
                },
                Err(e) => {
                    log::error!("Thread panicked: {:?}", e);
                    Err(DecompressionError::Io(io::Error::other(
                        "Thread panicked during decompression",
                    )))
                }
            }
        } else {
            // On non-Windows platforms, just return the original error
            Err(err)
        }
    } else {
        // ZipArchive succeeded
        Ok(())
    }
}

/// Decompresses a TAR archive into the specified destination directory.
///
/// # Parameters
///
/// * `archive_path`: A reference to a `Path` representing the path to the TAR archive.
/// * `destination_path`: A reference to a `Path` representing the destination directory where the archive should be decompressed.
///
/// # Return Value
///
/// * `Result<(), DecompressionError>`: On success, returns `Ok(())`. On error, returns a `DecompressionError` indicating the cause of the error.
fn decompress_tar(archive_path: &Path, destination_path: &Path) -> Result<(), DecompressionError> {
    let file = File::open(archive_path)?;
    let mut archive = Archive::new(file);
    archive.unpack(destination_path)?;
    Ok(())
}

/// Decompresses a TAR.GZ archive into the specified destination directory.
///
/// # Parameters
///
/// * `archive_path`: A reference to a `Path` representing the path to the TAR.GZ archive.
/// * `destination_path`: A reference to a `Path` representing the destination directory where the archive should be decompressed.
///
/// # Return Value
///
/// * `Result<(), DecompressionError>`: On success, returns `Ok(())`. On error, returns a `DecompressionError` indicating the cause of the error.
fn decompress_tar_gz(
    archive_path: &Path,
    destination_path: &Path,
) -> Result<(), DecompressionError> {
    let file = File::open(archive_path)?;
    let gz = GzDecoder::new(file);
    let mut archive = Archive::new(gz);
    archive.unpack(destination_path)?;
    Ok(())
}

/// Decompresses a TAR.XZ archive into the specified destination directory.
///
/// # Parameters
///
/// * `archive_path`: A reference to a `Path` representing the path to the TAR.XZ archive.
/// * `destination_path`: A reference to a `Path` representing the destination directory where the archive should be decompressed.
///
/// # Returns
///
/// * `Result<(), DecompressionError>`: On success, returns `Ok(())`. On error, returns a `DecompressionError` indicating the cause of the error.
fn decompress_tar_xz(
    archive_path: &Path,
    destination_path: &Path,
) -> Result<(), DecompressionError> {
    let file = File::open(archive_path)?;
    let mut reader = BufReader::new(file);

    let mut temp = tempfile::tempfile()?;
    lzma_rs::xz_decompress(&mut reader, &mut temp).map_err(std::io::Error::other)?;

    temp.seek(std::io::SeekFrom::Start(0))?;
    let mut archive = Archive::new(BufReader::new(temp));
    archive.unpack(destination_path)?;

    Ok(())
}

/// Decompresses a TAR.BZ2 archive into the specified destination directory.
///
/// # Parameters
///
/// * `archive_path`: A reference to a `Path` representing the path to the TAR.BZ2 archive.
/// * `destination_path`: A reference to a `Path` representing the destination directory where the archive should be decompressed.
///
/// # Returns
///
/// * `Result<(), DecompressionError>`: On success, returns `Ok(())`. On error, returns a `DecompressionError` indicating the cause of the error.
fn decompress_tar_bz2(
    archive_path: &Path,
    destination_path: &Path,
) -> Result<(), DecompressionError> {
    log::info!(
        "Decompressing {} to {}",
        archive_path.display(),
        destination_path.display()
    );

    let file = File::open(archive_path)?;
    let bz = BzDecoder::new(file);
    let mut archive = Archive::new(bz);

    // Try to unpack, but if it fails on special files on Windows, just log and continue
    match archive.unpack(destination_path) {
        Ok(_) => Ok(()),
        Err(e) => {
            // On Windows, special files like dev/fd may cause errors - log and return success if extraction succeeded partially
            if std::env::consts::OS == "windows" {
                log::warn!("tar unpack had issues on Windows (likely special files): {}. Continuing anyway.", e);
                Ok(())
            } else {
                log::error!("Failed to unpack tar.bz2 archive: {}", e);
                Err(DecompressionError::Io(io::Error::other(format!(
                    "Failed to unpack tar.bz2 archive: {}",
                    e
                ))))
            }
        }
    }
}

/// Ensures that a directory exists at the specified path.
/// If the directory does not exist, it will be created.
///
/// # Arguments
///
/// * `directory_path` - A string representing the path to the directory to be ensured.
///
/// # Returns
///
/// * `Ok(())` if the directory was successfully created or already exists.
/// * `Err(std::io::Error)` if an error occurred while creating the directory.
pub fn ensure_path(directory_path: &str) -> std::io::Result<()> {
    let path = Path::new(directory_path);
    if !path.exists() {
        // If the directory does not exist, create it
        fs::create_dir_all(directory_path)?;
    }
    Ok(())
}

/// Adds a directory to the system's PATH environment variable.
/// If the directory is already present in the PATH, it will not be added again.
///
/// # Arguments
///
/// * `directory_path` - A string representing the path of the directory to be added to the PATH.
///
/// # Example
///
/// ```rust
/// use idf_im_lib::add_path_to_path;
///
/// add_path_to_path("/usr/local/bin");
/// ```
pub fn add_path_to_path(directory_path: &str) {
    // Retrieve the current PATH environment variable.
    // If it does not exist, use an empty string as the default value.
    let current_path = env::var("PATH").unwrap_or_default();

    // Check if the directory path is already present in the PATH.
    // If it is not present, construct a new PATH string with the directory path added.
    if !current_path.contains(directory_path) {
        let new_path = if current_path.is_empty() {
            directory_path.to_owned()
        } else {
            match std::env::consts::OS {
                "windows" => format!("{};{}", current_path, directory_path),
                _ => format!("{}:{}", current_path, directory_path),
            }
        };

        // Set the new PATH environment variable.
        env::set_var("PATH", new_path);
    }
}

// This function is not used right now  because of limited scope of the POC
// It gets specific fork of rustpython with build in libraries needed for IDF
#[cfg(feature = "userustpython")]
pub fn get_rustpython_fork(
    custom_path: &str,
    tx: std::sync::mpsc::Sender<ProgressMessage>,
) -> Result<String, git2::Error> {
    let output = shallow_clone(
        "https://github.com/Hahihula/RustPython.git",
        custom_path,
        Some("test-rust-build"),
        None,
        tx,
        false,
    );
    match output {
        Ok(repo) => Ok(repo.path().to_str().unwrap().to_string()),
        Err(e) => Err(e),
    }
}

// kept for pure reference how the IDF tools shouldc be ran using rustpython
pub fn run_idf_tools_using_rustpython(custom_path: &str) -> Result<String, std::io::Error> {
    let script_path = "esp-idf/tools/idf_tools.py";
    // env::set_var("RUSTPYTHONPATH", "/tmp/test-directory/RustPython/Lib"); // this is not needed as the standard library is backend into the binary
    let output = std::process::Command::new("rustpython") // this works only on my machine (needs to point to the rustpython executable)
        .current_dir(custom_path)
        .arg(script_path)
        .arg("--idf-path")
        .arg(format!("{}/esp-idf", custom_path))
        .arg("--tools-json")
        .arg(format!("{}/esp-idf/tools/tools.json", custom_path))
        .arg("install")
        .arg("--targets")
        .arg("all")
        .arg("all")
        .output();
    match output {
        Ok(out) => {
            if out.status.success() {
                Ok(std::str::from_utf8(&out.stdout).unwrap().to_string())
            } else {
                Ok(std::str::from_utf8(&out.stderr).unwrap().to_string())
            }
        }
        Err(e) => Err(e),
    }
}

/// Expands a tilde (~) in a given path to the user's home directory.
///
/// This function takes a reference to a `Path` and returns a `PathBuf` representing the expanded path.
/// If the input path starts with a tilde (~), the function replaces the tilde with the user's home directory.
/// If the input path does not start with a tilde, the function returns the input path as is.
///
/// # Parameters
///
/// * `path`: A reference to a `Path` representing the path to be expanded.
///
/// # Return Value
///
/// * A `PathBuf` representing the expanded path.
///
pub fn expand_tilde(path: &Path) -> PathBuf {
    if path.starts_with("~") {
        if let Some(home_dir) = dirs::home_dir() {
            if path.to_str().unwrap() == "~" {
                home_dir
            } else {
                home_dir.join(path.strip_prefix("~").unwrap())
            }
        } else {
            path.to_path_buf()
        }
    } else {
        path.to_path_buf()
    }
}

/// Converts a relative or absolute path to an absolute path.
//////
/// This function takes a string representing a path and returns a `PathBuf`
/// representing the absolute path. If the input path is already absolute, it will return it as is.
/// If the input path is relative, it will resolve it against the current working directory.
////// # Parameters
/// * `path`: A string slice representing the path to be converted.
////// # Return Value
/// * `Ok(String)` if the conversion is successful.
/// * `Err(Box<dyn std::error::Error>)` if an error occurs during the conversion, such as if the path does not exist or cannot be resolved.
pub fn to_absolute_path(path: &str) -> Result<String, Box<dyn std::error::Error>> {
    let expanded_path = expand_tilde(Path::new(path));

    let absolute_path = if expanded_path.is_absolute() {
        expanded_path
    } else {
        std::env::current_dir()?.join(expanded_path)
    };

    let mut components = Vec::new();
    for component in absolute_path.components() {
        match component {
            std::path::Component::CurDir => {
                // Skip "." - it doesn't change the path
            }
            std::path::Component::ParentDir => {
                // ".." - pop the last component if possible
                components.pop();
            }
            _ => {
                components.push(component);
            }
        }
    }

    let resolved_path = components.iter().collect::<PathBuf>();
    Ok(resolved_path.to_string_lossy().to_string())
}

/// Returns the directory holding the POSIX command shims for one installation.
///
/// Lives next to the activation scripts as `<activation_script_path>/shims/<idf_version>`,
/// so every installation gets its own directory and only the activated one is on PATH.
pub fn get_posix_shims_dir(activation_script_path: &str, idf_version: &str) -> PathBuf {
    PathBuf::from(activation_script_path)
        .join("shims")
        .join(idf_version)
}

/// Commands exposed as shims and the script (relative to IDF_PATH) each one runs.
/// Mirrors the shell functions defined by the activation scripts.
const POSIX_SHIM_TARGETS: &[(&str, &str)] = &[
    ("idf.py", "tools/idf.py"),
    ("esptool", "components/esptool_py/esptool/esptool.py"),
    ("esptool.py", "components/esptool_py/esptool/esptool.py"),
    ("espefuse", "components/esptool_py/esptool/espefuse.py"),
    ("espefuse.py", "components/esptool_py/esptool/espefuse.py"),
    ("espsecure", "components/esptool_py/esptool/espsecure.py"),
    ("espsecure.py", "components/esptool_py/esptool/espsecure.py"),
    ("otatool.py", "components/app_update/otatool.py"),
    ("parttool.py", "components/partition_table/parttool.py"),
];

/// Creates executable shims (`idf.py`, `esptool.py`, ...) for a single installation.
///
/// The activation scripts define these commands as shell functions, which child
/// processes (scripts, build systems, IDEs) do not inherit. The shims are small
/// `/bin/sh` scripts that `exec` the installation's venv Python with an absolute
/// path, so the interpreter stays pinned regardless of the caller's PATH.
///
/// Any existing shim directory for the installation is recreated from scratch.
/// Returns the shim directory, which the caller adds to PATH.
///
/// Relative inputs are resolved against the current working directory, so the
/// exported PATH entry and the wrapped paths keep working after a child process
/// changes directory. Symlinks are deliberately not resolved: the venv `python`
/// is a symlink and following it would escape the venv.
pub fn create_posix_shims(
    activation_script_path: &str,
    idf_version: &str,
    idf_path: &str,
    python_bin_path: &str,
) -> Result<PathBuf, String> {
    let absolute = |p: &str| std::path::absolute(p).map_err(|e| e.to_string());
    let activation_script_path = absolute(activation_script_path)?;
    let idf_path = absolute(idf_path)?;
    // A bare interpreter name (no separator) is a PATH lookup, not a relative path.
    let python_bin_path = if Path::new(python_bin_path).components().count() > 1 {
        absolute(python_bin_path)?
    } else {
        PathBuf::from(python_bin_path)
    };

    let shims_dir = get_posix_shims_dir(&activation_script_path.to_string_lossy(), idf_version);
    if shims_dir.exists() {
        fs::remove_dir_all(&shims_dir).map_err(|e| e.to_string())?;
    }
    fs::create_dir_all(&shims_dir).map_err(|e| e.to_string())?;

    let python = python_bin_path.to_string_lossy();
    let python = shlex::try_quote(&python).map_err(|e| e.to_string())?;
    for (name, relative_script) in POSIX_SHIM_TARGETS {
        let script_path = idf_path.join(relative_script);
        let script_path = script_path.to_string_lossy();
        let script = shlex::try_quote(&script_path).map_err(|e| e.to_string())?;
        let content = format!(
            "#!/bin/sh\n# Generated by ESP-IDF Installation Manager (EIM) for {}\nexec {} {} \"$@\"\n",
            idf_version, python, script
        );
        create_executable_shell_script(shims_dir.join(name).to_str().unwrap(), &content)?;
    }
    Ok(shims_dir)
}

/// Performs post-installation tasks for a single version of ESP-IDF.
///
/// This function creates a desktop shortcut on Windows systems and generates an activation shell script
/// for other operating systems. The desktop shortcut is created using the `create_desktop_shortcut` function,
/// and the activation shell script is generated using the `create_activation_shell_script` function.
///
/// # Parameters
///
/// * `activation_script_path`: A reference to a string representing the path where the activation script or the ps1 profile will be placed.
/// * `idf_path`: A reference to a string representing the path to the ESP-IDF repository.
/// * `idf_version`: A reference to a string representing the version of ESP-IDF being installed.
/// * `tool_install_directory`: A reference to a string representing the directory where the ESP-IDF tools will be installed.
/// * `export_paths`: A vector of strings representing the paths that need to be exported for the ESP-IDF tools.
#[allow(clippy::too_many_arguments)]
pub fn single_version_post_install(
    activation_script_path: &str,
    idf_path: &str,
    idf_version: &str,
    tool_install_directory: &str,
    export_paths: Vec<String>,
    idf_python_env_path: Option<&str>,
    env_vars: Option<Vec<(String, String)>>,
    python_bin_path: &str,
    create_cmd_bat: bool,
    skip_component_installation: bool,
    is_gui: bool,
) {
    let mut env_vars_merged = setup_environment_variables(
        &PathBuf::from(tool_install_directory),
        &PathBuf::from(idf_path),
    )
    .unwrap_or_default();
    env_vars_merged.push((
        // todo: move to setup_environment_variables
        "IDF_PYTHON_ENV_PATH".to_string(),
        idf_python_env_path.unwrap_or_default().to_string(),
    ));
    if let Some(extra_vars) = env_vars {
        for (key, value) in extra_vars {
            if let Some(pos) = env_vars_merged.iter().position(|(k, _)| k == &key) {
                env_vars_merged[pos] = (key, value);
            } else {
                env_vars_merged.push((key, value));
            }
        }
    }
    let env_vars = env_vars_merged;

    let mut export_paths = export_paths.clone();
    let python_env_path = PathBuf::from(idf_python_env_path.unwrap_or_default());
    match std::env::consts::OS {
        "windows" => {
            // On Windows, we need to add the Python Scripts directory to the PATH
            if python_env_path.exists() {
                let scripts_path = python_env_path.join("Scripts");
                if scripts_path.exists() {
                    export_paths.push(scripts_path.to_string_lossy().to_string());
                }
            }
        }
        _ => {
            // On Unix-like systems, we can add the Python bin directory to the PATH
            let scripts_path = python_env_path.join("bin");
            if scripts_path.exists() {
                export_paths.push(scripts_path.to_string_lossy().to_string());
            }
            // Expose idf.py & co. as executables so child processes can run them.
            // Added after the venv bin dir so its console scripts keep precedence.
            match create_posix_shims(
                activation_script_path,
                idf_version,
                idf_path,
                python_bin_path,
            ) {
                Ok(shims_dir) => {
                    info!("Command shims created in {}", shims_dir.display());
                    export_paths.push(shims_dir.to_string_lossy().to_string());
                }
                Err(err) => error!("Failed to create command shims: {}", err),
            }
        }
    }

    match std::env::consts::OS {
        "windows" => {
            // Creating desktop shortcut
            if let Err(err) = create_desktop_shortcut_and_terminal_profile(
                activation_script_path,
                idf_path,
                idf_version,
                tool_install_directory,
                idf_python_env_path,
                export_paths.clone(),
                env_vars.clone(),
                python_bin_path,
            ) {
                error!(
                    "{} {:?}",
                    "Failed to create desktop shortcut",
                    err.to_string()
                )
            } else {
                info!("Desktop shortcut created successfully")
            }

            // Create the PowerShell deactivation script that mirrors the
            // activation profile written by the desktop shortcut flow above.
            if let Err(err) = create_powershell_deactivate_profile(
                activation_script_path,
                idf_path,
                tool_install_directory,
                idf_python_env_path,
                idf_version,
                export_paths.clone(),
                env_vars.clone(),
                python_bin_path,
            ) {
                error!(
                    "{} {:?}",
                    "Failed to create PowerShell deactivation profile",
                    err.to_string()
                )
            } else {
                info!("PowerShell deactivation profile created successfully")
            }

            // Also create CMD batch file if requested
            if create_cmd_bat {
                if let Err(err) = create_batch_profile(
                    activation_script_path,
                    idf_path,
                    tool_install_directory,
                    idf_python_env_path,
                    idf_version,
                    export_paths.clone(),
                    env_vars.clone(),
                    python_bin_path,
                ) {
                    error!(
                        "{} {:?}",
                        "Failed to create CMD batch profile",
                        err.to_string()
                    )
                } else {
                    info!("CMD batch profile created successfully")
                }

                // And the matching CMD batch deactivation script.
                if let Err(err) = create_batch_deactivate_profile(
                    activation_script_path,
                    idf_path,
                    tool_install_directory,
                    idf_python_env_path,
                    idf_version,
                    export_paths,
                    env_vars,
                    python_bin_path,
                ) {
                    error!(
                        "{} {:?}",
                        "Failed to create CMD batch deactivation profile",
                        err.to_string()
                    )
                } else {
                    info!("CMD batch deactivation profile created successfully")
                }
            }
        }
        _ => {
            // Create bash activation script
            match create_activation_shell_script(
                activation_script_path,
                idf_path,
                tool_install_directory,
                idf_python_env_path,
                idf_version,
                export_paths.clone(),
                env_vars.clone(),
                python_bin_path,
            ) {
                Ok(_) => info!("Bash activation script created successfully"),
                Err(err) => error!(
                    "{} {:?}",
                    "Failed to create activation shell script",
                    err.to_string()
                ),
            };

            // Create bash deactivation script
            match create_deactivation_shell_script(
                activation_script_path,
                idf_path,
                tool_install_directory,
                idf_python_env_path,
                idf_version,
                export_paths.clone(),
                env_vars.clone(),
                python_bin_path,
            ) {
                Ok(_) => info!("Bash deactivation script created successfully"),
                Err(err) => error!(
                    "{} {:?}",
                    "Failed to create deactivation shell script",
                    err.to_string()
                ),
            };

            // Create fish shell activation script (always)
            match create_fish_script(
                activation_script_path,
                idf_path,
                tool_install_directory,
                idf_python_env_path,
                idf_version,
                export_paths.clone(),
                env_vars.clone(),
                python_bin_path,
            ) {
                Ok(_) => info!("Fish shell activation script created successfully"),
                Err(err) => error!(
                    "{} {:?}",
                    "Failed to create fish shell script",
                    err.to_string()
                ),
            };

            // Create fish shell deactivation script
            match create_deactivation_fish_script(
                activation_script_path,
                idf_path,
                tool_install_directory,
                idf_python_env_path,
                idf_version,
                export_paths,
                env_vars,
                python_bin_path,
            ) {
                Ok(_) => info!("Fish deactivation script created successfully"),
                Err(err) => error!(
                    "{} {:?}",
                    "Failed to create fish deactivation script",
                    err.to_string()
                ),
            };

            // copy openocd rules (it's noop on macOs)
            match copy_openocd_rules(tool_install_directory) {
                Ok(_) => info!("OpenOCD rules copied successfully"),
                Err(err) => warn!(
                    "OpenOCD udev rules not installed (only needed to use USB JTAG adapters without root): {:?}",
                    err
                ),
            }
        }
    }

    let activation_script_fullname = match std::env::consts::OS {
        "windows" => format!(
            "{}\\Microsoft.{}.PowerShell_profile.ps1",
            activation_script_path, idf_version
        ),
        _ => format!("{}/activate_idf_{}.sh", activation_script_path, idf_version),
    };
    if !skip_component_installation {
        let command = format!(
            "compote registry sync --resolution=latest --recursive {}",
            tool_install_directory
        );

        let result = if is_gui {
            // Use headless mode in GUI to avoid showing PowerShell window
            run_command_using_activation_script_headless(
                &activation_script_fullname,
                &command,
                Some(idf_path),
            )
        } else {
            run_command_using_activation_script(
                &activation_script_fullname,
                &command,
                Some(idf_path),
            )
        };

        match result {
            Ok(output) => {
                if output.success() {
                    info!("Components registry synchronized successfully");
                } else {
                    warn!("Failed to synchronize components.");
                }
            }
            Err(err) => warn!(
                "Error running command to synchronize components registry: {:?}",
                err
            ),
        }
        let second_component_command = "compote cooking stock";
        let second_result = if is_gui {
            // Use headless mode in GUI to avoid showing PowerShell window
            run_command_using_activation_script_headless(
                &activation_script_fullname,
                second_component_command,
                Some(idf_path),
            )
        } else {
            run_command_using_activation_script(
                &activation_script_fullname,
                second_component_command,
                Some(idf_path),
            )
        };

        match second_result {
            Ok(output) => {
                if output.success() {
                    info!("Required components successfully downloaded");
                } else {
                    warn!("Downloading required components failed.");
                }
            }
            Err(err) => warn!("Downloading required components failed: {:?}", err),
        }
    }
}

/// Returns a list of available IDF mirrors.
///
/// # Purpose
///
/// This function provides a list of URLs that can be used as mirrors for cloning the ESP-IDF repository.
///
/// # Parameters
///
/// None.
///
/// # Return Value
///
/// A reference to a static array of static strings, where each string represents a mirror URL.
///
pub fn get_idf_mirrors_list() -> &'static [&'static str] {
    &["https://github.com", "https://git.espressif.com.cn"]
}

/// Returns a list of available IDF tools mirrors.
///
/// This function provides a list of URLs that can be used as mirrors for cloning the ESP-IDF tools repository.
///
/// # Parameters
///
/// None.
///
/// # Return Value
///
/// A reference to a static array of static strings, where each string represents a mirror URL.
///
pub fn get_idf_tools_mirrors_list() -> &'static [&'static str] {
    &[
        "https://github.com",
        "https://dl.espressif.com/github_assets",
        "https://dl.espressif.cn/github_assets",
    ]
}

pub fn get_pypi_mirrors_list() -> &'static [&'static str] {
    &[
        "https://pypi.org/simple",
        "https://mirrors.aliyun.com/pypi/simple",
        "https://pypi.tuna.tsinghua.edu.cn/simple",
        "https://pypi.mirrors.ustc.edu.cn/simple",
    ]
}

pub struct WindowsDriver {
    pub name: String,
    pub url: String,
    pub inf_path: String,
}

pub fn get_drivers_list() -> Vec<WindowsDriver> {
    let mut drivers = Vec::new();
    if std::env::consts::OS == "windows" {
        drivers.push(WindowsDriver {
            name: "CP210x USB to UART Bridge VCP Drivers".to_string(),
            url: "https://dl.espressif.com/dl/idf-installer/CP210x_Universal_Windows_Driver.zip"
                .to_string(),
            inf_path: "silabser.inf".to_string(),
        });
        drivers.push(WindowsDriver {
            name: "FTDI driver".to_string(),
            url: "https://dl.espressif.com/dl/idf-installer/CDM_v2.12.28_WHQL_Certified.zip"
                .to_string(),
            inf_path: "ftdiport.inf".to_string(),
        });
        drivers.push(WindowsDriver {
            name: "ESP32 USB JTAG Driver".to_string(),
            url: "https://dl.espressif.com/dl/idf-driver/idf-driver-esp32-usb-jtag-2021-07-15.zip"
                .to_string(),
            inf_path: "USB_JTAG_debug_unit.inf".to_string(),
        });
        drivers.push(WindowsDriver {
            name: "CH341SER Driver".to_string(),
            url: "https://dl.espressif.com/dl/idf-installer/CH341SER.ZIP".to_string(),
            inf_path: "CH341SER/CH341SER.INF".to_string(),
        });
    }
    drivers
}

pub async fn install_drivers() -> Result<()> {
    if std::env::consts::OS != "windows" {
        return Ok(());
    }

    use idf_env::driver::install_driver_res;

    let drivers = get_drivers_list();
    let mut all_success = true;
    for driver in drivers {
        let temp_directory = TempDir::new()?;
        let temp_dir = temp_directory
            .path()
            .join("idf-drivers")
            .join(driver.name.replace(" ", "_"));
        // let zip_path = temp_dir.path().join("driver.zip");
        if let Err(err) = ensure_path(temp_dir.to_str().unwrap()) {
            error!(
                "Failed to create driver directory {}: {}",
                temp_dir.display(),
                err
            );
            all_success = false;
            continue;
        }

        // Download the driver ZIP file
        if let Err(err) = download_file(&driver.url, temp_dir.to_str().unwrap(), None).await {
            error!("Failed to download driver {}: {}", driver.name, err);
            all_success = false;
            continue;
        }

        let filename = driver.url.split('/').next_back().unwrap();

        let zip_path = temp_dir.join(filename);
        if !zip_path.exists() {
            error!("Driver file not found: {}", zip_path.display());
            continue;
        }

        match decompress_archive(zip_path.to_str().unwrap(), temp_dir.to_str().unwrap()) {
            Ok(()) => {
                info!("Decompressed driver: {}", driver.name);
            }
            Err(err) => {
                error!("Failed to extract driver {}: {}", driver.name, err);
                continue;
            }
        }

        let driver_path = temp_dir.join(&driver.inf_path);
        if !driver_path.exists() {
            error!("Driver file not found: {}", driver_path.display());
            continue;
        }
        match install_driver_res(driver_path.to_str().unwrap().to_string()) {
            Ok(_) => info!("Driver installed successfully: {}", driver.name),
            Err(err) => {
                if err.to_string().contains("installed") {
                    info!("Driver is already installed: {}", driver.name);
                } else {
                    error!("Failed to install driver {}: {}", driver.name, err);
                    all_success = false;
                    continue;
                }
            }
        }
    }
    if all_success {
        info!("All drivers installed successfully");
        Ok(())
    } else {
        Err(anyhow::anyhow!("Some drivers failed to install\nFix: Read the \"Failed to … driver\" lines above. \"Failed to install driver\" needs EIM run as administrator. \"Failed to download driver\" is EIM-E301.\nDocs: EIM-E802 in the EIM troubleshooting guide"))
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use std::fs;
    use std::io::Write;
    use tempfile::TempDir;

    fn create_test_file(content: &str) -> (TempDir, String) {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("test.txt");
        let mut file = File::create(&file_path).unwrap();
        file.write_all(content.as_bytes()).unwrap();
        (dir, file_path.to_string_lossy().into_owned())
    }

    fn create_zip_archive(content: &str) -> (TempDir, String) {
        let (_source_dir, _source_path) = create_test_file(content);
        let dest_dir = TempDir::new().unwrap();
        let zip_path = dest_dir.path().join("archive.zip");

        let file = File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);

        let options = zip::write::FileOptions::<()>::default()
            .compression_method(zip::CompressionMethod::Stored);

        zip.start_file("test.txt", options).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
        zip.finish().unwrap();

        (dest_dir, zip_path.to_string_lossy().into_owned())
    }

    fn create_tar_archive(content: &str) -> (TempDir, String) {
        let (_source_dir, source_path) = create_test_file(content);
        let dest_dir = TempDir::new().unwrap();
        let tar_path = dest_dir.path().join("archive.tar");

        let file = File::create(&tar_path).unwrap();
        let mut builder = tar::Builder::new(file);
        builder
            .append_path_with_name(&source_path, "test.txt")
            .unwrap();
        builder.finish().unwrap();

        (dest_dir, tar_path.to_string_lossy().into_owned())
    }

    #[test]
    fn test_decompress_zip() {
        let content = "test content";
        let (_archive_dir, archive_path) = create_zip_archive(content);
        let extract_dir = TempDir::new().unwrap();

        decompress_archive(&archive_path, extract_dir.path().to_str().unwrap()).unwrap();

        let extracted_content = fs::read_to_string(extract_dir.path().join("test.txt")).unwrap();
        assert_eq!(extracted_content, content);
    }

    #[test]
    fn test_decompress_tar() {
        let content = "test content";
        let (_archive_dir, archive_path) = create_tar_archive(content);
        let extract_dir = TempDir::new().unwrap();

        decompress_archive(&archive_path, extract_dir.path().to_str().unwrap()).unwrap();

        let extracted_content = fs::read_to_string(extract_dir.path().join("test.txt")).unwrap();
        assert_eq!(extracted_content, content);
    }

    #[test]
    fn test_invalid_format() {
        let (_dir, file_path) = create_test_file("test content");
        let extract_dir = TempDir::new().unwrap();

        let result = decompress_archive(&file_path, extract_dir.path().to_str().unwrap());
        assert!(matches!(result, Err(DecompressionError::UnsupportedFormat)));
    }

    #[test]
    fn test_nonexistent_file() {
        let extract_dir = TempDir::new().unwrap();
        let result = decompress_archive("nonexistent.zip", extract_dir.path().to_str().unwrap());
        assert!(matches!(result, Err(DecompressionError::Io(_))));
    }

    #[test]
    fn test_verify_file_checksum_with_valid_file() {
        let file_path = "test_file.txt";
        let expected_checksum = "e2d0fe1585a63ec6009c8016ff8dda8b17719a637405a4e23c0ff81339148249";

        // Create a test file with the expected content
        fs::write(file_path, "This is a test file").unwrap();

        let result = verify_file_checksum(expected_checksum, file_path);

        assert!(result.is_ok());
        assert!(result.unwrap());

        // Clean up the test file
        fs::remove_file(file_path).unwrap();
    }

    #[test]
    fn test_verify_file_checksum_with_invalid_checksum() {
        let file_path = "test_file_inv.txt";
        let expected_checksum = "invalid_checksum";

        // Create a test file with the expected content
        fs::write(file_path, "This is a test file").unwrap();

        let result = verify_file_checksum(expected_checksum, file_path);

        assert!(result.is_ok());
        assert!(!result.unwrap());

        // Clean up the test file
        fs::remove_file(file_path).unwrap();
    }
    #[test]
    fn test_verify_file_checksum_with_nonexistent_file() {
        let file_path = "nonexistent_file.txt";
        let expected_checksum = "6a266d99f1729281c1b7a079793898292837a659";

        let result = verify_file_checksum(expected_checksum, file_path);

        assert!(result.is_ok());
        assert!(!result.unwrap());
    }

    #[test]
    fn test_verify_file_checksum_with_empty_file() {
        let file_path = "empty_file.txt";
        let expected_checksum = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

        // Create an empty test file
        fs::File::create(file_path).unwrap();

        let result = verify_file_checksum(expected_checksum, file_path);

        assert!(result.is_ok());
        assert!(result.unwrap());

        // Clean up the test file
        fs::remove_file(file_path).unwrap();
    }
    #[test]
    fn test_verify_file_checksum_with_large_file() {
        let file_path = "large_file.txt";
        let expected_checksum = "ef2e29e83198cfd2d1edd7b8c1508235d16a78d2d3a00e493c9c0bdebce8eecc";

        // Create a large test file with the expected content
        let mut file = fs::File::create(file_path).unwrap();
        for _ in 0..1000000 {
            file.write_all(b"This is a test file").unwrap();
        }

        let result = verify_file_checksum(expected_checksum, file_path);

        assert!(result.is_ok());
        assert!(result.unwrap());

        // Clean up the test file
        fs::remove_file(file_path).unwrap();
    }
    #[test]
    fn test_ensure_path_with_special_characters() {
        let directory_path = "/tmp/path/to/directory with spaces and@special#characters";

        // Remove the directory if it already exists
        fs::remove_dir_all(directory_path).ok();

        let result = ensure_path(directory_path);

        assert!(result.is_ok());

        // Clean up the directory
        fs::remove_dir_all(directory_path).unwrap();
    }
    #[test]
    fn test_ensure_path_with_existing_directory() {
        let directory_path = "./python_scripts";

        // Create the existing directory
        fs::create_dir_all(directory_path).unwrap();

        let result = ensure_path(directory_path);

        assert!(result.is_ok());
    }
    #[test]
    fn test_expand_tilde() {
        let home_dir = dirs::home_dir().unwrap();
        let tilde_path = Path::new("~/test_directory");
        let expanded_path = expand_tilde(tilde_path);

        assert_eq!(expanded_path, home_dir.join("test_directory"));
    }

    #[test]
    fn test_get_elf_rom_dir_with_valid_structure() -> Result<(), Box<dyn std::error::Error>> {
        // Create a temporary directory that will be automatically cleaned up
        let temp_dir = TempDir::new()?;
        let idf_tools_path = temp_dir.path().to_path_buf();

        // Create the directory structure
        let tools_dir = idf_tools_path.clone();
        let esp_rom_dir = tools_dir.join("esp-rom-elfs");
        let version_dir = esp_rom_dir.join("20243982");

        fs::create_dir_all(&version_dir)?;

        // Call the function
        let result = get_elf_rom_dir(&idf_tools_path)?;

        // Verify the result
        assert_eq!(result, version_dir);

        Ok(())
    }
    #[test]
    fn test_get_elf_rom_dir_with_empty_directory() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let idf_tools_path = temp_dir.path().to_path_buf();

        // Create empty directory structure
        let tools_dir = idf_tools_path.clone();
        let esp_rom_dir = tools_dir.join("esp-rom-elfs");
        fs::create_dir_all(&esp_rom_dir)?;

        // Call the function
        let result = get_elf_rom_dir(&idf_tools_path)?;

        // Should return the esp-rom-elfs directory even if empty
        assert_eq!(result, esp_rom_dir);

        Ok(())
    }

    #[test]
    fn test_get_elf_rom_dir_with_nonexistent_directory() -> Result<(), Box<dyn std::error::Error>> {
        let temp_dir = TempDir::new()?;
        let idf_tools_path = temp_dir.path().to_path_buf();

        // Don't create any directories

        // Call the function
        let result = get_elf_rom_dir(&idf_tools_path)?;

        // Should return a path to the (nonexistent) esp-rom-elfs directory
        assert_eq!(result, idf_tools_path.join("esp-rom-elfs"));

        Ok(())
    }

    /// Renders the POSIX activation + deactivation scripts and checks the
    /// deactivate script's source for the markers a successful deactivation
    /// requires (no leftover placeholders, the matching activate path in the
    /// help text, and the PATH-stripping logic).
    #[test]
    fn test_posix_activation_and_deactivation_scripts_render() {
        let tmp = TempDir::new().unwrap();
        let script_dir = tmp.path().to_str().unwrap().to_string();

        let export_paths = vec![
            "/opt/esp/tools/xtensa-esp-elf".to_string(),
            "/opt/esp/tools/riscv32-esp-elf".to_string(),
        ];
        let env_vars = vec![
            ("IDF_TOOLS_PATH".to_string(), "/opt/esp/tools".to_string()),
            (
                "IDF_COMPONENT_LOCAL_STORAGE_URL".to_string(),
                "file:///opt/esp/components".to_string(),
            ),
        ];

        create_activation_shell_script(
            &script_dir,
            "/opt/esp/esp-idf",
            "/opt/esp/tools",
            Some("/opt/esp/tools/python"),
            "v5.3.2",
            export_paths.clone(),
            env_vars.clone(),
            "/opt/esp/tools/python/bin/python",
        )
        .expect("create activation shell script");

        create_deactivation_shell_script(
            &script_dir,
            "/opt/esp/esp-idf",
            "/opt/esp/tools",
            Some("/opt/esp/tools/python"),
            "v5.3.2",
            export_paths.clone(),
            env_vars.clone(),
            "/opt/esp/tools/python/bin/python",
        )
        .expect("create deactivation shell script");

        let activate_path = PathBuf::from(&script_dir).join("activate_idf_v5.3.2.sh");
        let deactivate_path = PathBuf::from(&script_dir).join("deactivate_idf_v5.3.2.sh");

        let activate = fs::read_to_string(&activate_path).expect("read activate");
        let deactivate = fs::read_to_string(&deactivate_path).expect("read deactivate");

        #[cfg(not(target_os = "windows"))]
        {
            let output = std::process::Command::new("sh")
                .args([
                    "-c",
                    "unset IDF_TOOLS_PATH; set -C; . \"$1\" >>/dev/null 2>&1; [ \"$IDF_TOOLS_PATH\" = \"/opt/esp/tools\" ]",
                    "sh",
                ])
                .arg(&activate_path)
                .output()
                .expect("run activation script with noclobber");
            assert!(
                output.status.success(),
                "activation with noclobber failed (status: {}): stdout: {} stderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );

            // Sourcing both scripts from a bash script must work ($0 is the script name).
            let wrapper_path = PathBuf::from(&script_dir).join("build.sh");
            fs::write(
                &wrapper_path,
                "unset IDF_TOOLS_PATH\n\
                 . \"$1\" >>/dev/null 2>&1\n\
                 [ \"$IDF_TOOLS_PATH\" = \"/opt/esp/tools\" ] || exit 2\n\
                 . \"$2\" >>/dev/null 2>&1\n\
                 [ -z \"${IDF_TOOLS_PATH+x}\" ] || exit 3\n\
                 echo wrapper-done\n",
            )
            .expect("write wrapper script");
            let output = std::process::Command::new("bash")
                .arg(&wrapper_path)
                .arg(&activate_path)
                .arg(&deactivate_path)
                .output()
                .expect("run wrapper script");
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("wrapper-done"),
                "sourcing from a bash script failed (status: {}): stdout: {} stderr: {}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }

        // No leftover placeholders
        assert!(
            !activate.contains("{{"),
            "activate has placeholders: {}",
            activate
        );
        assert!(
            !deactivate.contains("{{"),
            "deactivate has placeholders: {}",
            deactivate
        );

        // The deactivate script must reference the activate path so the
        // help text points the user at the script being undone.
        assert!(
            deactivate.contains("activate_idf_v5.3.2.sh"),
            "deactivate script does not reference activate script:\n{}",
            deactivate
        );

        // The deactivate script must export the addition_to_path so the
        // PATH stripping works. The activation sets the same value as
        // `addition_to_path`; we check it's present in both.
        assert!(activate.contains("/opt/esp/tools/xtensa-esp-elf"));
        assert!(deactivate.contains("/opt/esp/tools/xtensa-esp-elf"));

        // The deactivate script must unset the fixed IDF env vars and the
        // tool vars. We check by looking for the variable name in a
        // for-loop unsetting block. The exact spelling is flexible:
        // both `unset ESP_IDF_VERSION` (in a literal list) and the
        // `for _v in ESP_IDF_VERSION ...; do ...; unset $_v; done`
        // pattern (used in the template) qualify.
        for var in [
            "ESP_IDF_VERSION",
            "IDF_PATH",
            "IDF_TOOLS_PATH",
            "IDF_PYTHON_ENV_PATH",
            "IDF_COMPONENT_LOCAL_STORAGE_URL",
            "ESP_ROM_ELF_DIR",
            "OPENOCD_SCRIPTS",
        ] {
            let found = deactivate.contains(&format!("unset {var}"))
                || deactivate.contains(&"unset $_v".to_string()) && deactivate.contains(var);
            assert!(
                found,
                "deactivate script does not unset {var}:\n{deactivate}"
            );
        }

        // Tool vars written by the activate script as a heredoc must be
        // unset by the deactivate script too. We accept either the
        // safe quoted form (`unset "$_key"`) or the older unquoted
        // form (`unset $_key`) so this check stays valid across the
        // regression.
        assert!(
            deactivate.contains("unset \"$_key\"")
                || deactivate.contains("unset $_key")
                || deactivate.contains("unset $key"),
            "deactivate script does not unset tool vars:\n{deactivate}"
        );

        // The deactivate script should refuse to run if executed (not sourced).
        assert!(deactivate.contains("This script should be sourced"));

        // Regression: the tool-vars unset block must use a heredoc
        // (`<< EOF`) instead of mktemp+printf. The heredoc keeps the
        // while loop in the parent shell, so `unset` actually affects
        // the caller's environment. The mktemp approach can also fail
        // when /tmp is full or read-only.
        assert!(
            deactivate.contains("<< EOF"),
            "POSIX deactivate must use a heredoc to feed ENV_VAR_PAIRS. Got:\n{deactivate}"
        );
        // Look for the actual mktemp command (`$(mktemp)`), not the
        // word in a comment.
        assert!(
            !deactivate.contains("$(mktemp)"),
            "POSIX deactivate must not call mktemp. Got:\n{deactivate}"
        );
        assert!(
            !deactivate.contains("`mktemp`"),
            "POSIX deactivate must not call mktemp. Got:\n{deactivate}"
        );

        // Regression: the tool-vars unset must use the safe `unset "$_key"`
        // form, not `eval "unset $_key"`. The eval form is unsafe if
        // a tool var name ever contains a metacharacter.
        // (The fixed-var block above uses `eval "unset $_v"` on a
        // hardcoded list, which is safe — only the dynamic `$_key`
        // path needed to switch to the safe form.)
        assert!(
            deactivate.contains("unset \"$_key\""),
            "POSIX deactivate must use `unset \"$_key\"`. Got:\n{deactivate}"
        );
        // Look for the actual `eval "unset $_key"` invocation. The
        // script may legitimately mention the old pattern in a comment
        // explaining why it was changed.
        assert!(
            !deactivate.contains("eval \"unset $_key\""),
            "POSIX deactivate must not use `eval \"unset $_key\"`. Got:\n{deactivate}"
        );
    }

    /// The shims must forward to the pinned interpreter with the absolute script
    /// path, even when either path contains spaces or quotes.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_posix_shims_forward_to_pinned_python() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        let script_dir = tmp.path().join("act dir");
        let idf_path = tmp.path().join("it's idf");
        // A fake "python" that prints its arguments, one per line.
        let fake_python = tmp.path().join("fake python");
        fs::write(&fake_python, "#!/bin/sh\nprintf '%s\\n' \"$@\"\n").unwrap();
        fs::set_permissions(&fake_python, fs::Permissions::from_mode(0o755)).unwrap();

        let shims_dir = create_posix_shims(
            script_dir.to_str().unwrap(),
            "v5.3.2",
            idf_path.to_str().unwrap(),
            fake_python.to_str().unwrap(),
        )
        .expect("create shims");
        assert_eq!(shims_dir, script_dir.join("shims").join("v5.3.2"));

        for (name, _) in POSIX_SHIM_TARGETS {
            let mode = fs::metadata(shims_dir.join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o111, 0o111, "{name} is not executable");
        }

        let output = std::process::Command::new(shims_dir.join("idf.py"))
            .args(["build", "a b"])
            .output()
            .expect("run idf.py shim");
        assert!(output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            format!("{}\nbuild\na b\n", idf_path.join("tools/idf.py").display())
        );

        // Regenerating replaces stale shims instead of failing.
        fs::write(shims_dir.join("stale"), "").unwrap();
        create_posix_shims(
            script_dir.to_str().unwrap(),
            "v5.3.2",
            idf_path.to_str().unwrap(),
            fake_python.to_str().unwrap(),
        )
        .expect("recreate shims");
        assert!(!shims_dir.join("stale").exists());
    }

    /// Relative inputs must be resolved at creation time, so the shim directory
    /// and the wrapped paths still work from a different working directory.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_posix_shims_resolve_relative_paths() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        // Express the temp dir relative to the current directory without
        // changing it (that would race with other tests).
        let cwd = env::current_dir().unwrap();
        let mut rel = PathBuf::new();
        for _ in 1..cwd.components().count() {
            rel.push("..");
        }
        let rel = rel.join(tmp.path().strip_prefix("/").unwrap());
        assert!(rel.is_relative());

        fs::write(
            tmp.path().join("python"),
            "#!/bin/sh\nprintf '%s\\n' \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(tmp.path().join("python"), fs::Permissions::from_mode(0o755)).unwrap();

        let shims_dir = create_posix_shims(
            rel.join("act").to_str().unwrap(),
            "v5.3.2",
            rel.join("idf").to_str().unwrap(),
            rel.join("python").to_str().unwrap(),
        )
        .expect("create shims");
        assert!(
            shims_dir.is_absolute(),
            "shim dir not absolute: {}",
            shims_dir.display()
        );

        let output = std::process::Command::new(shims_dir.join("idf.py"))
            .current_dir("/")
            .output()
            .expect("run idf.py shim from another directory");
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let script = String::from_utf8_lossy(&output.stdout);
        assert!(
            script.starts_with('/'),
            "script path not absolute: {script}"
        );
        assert!(
            script.trim_end().ends_with("idf/tools/idf.py"),
            "unexpected script: {script}"
        );
    }

    /// After sourcing the activation script, a child process (not just the
    /// interactive shell) must find `idf.py` on PATH; deactivation removes it.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_posix_shims_visible_to_child_processes() {
        let tmp = TempDir::new().unwrap();
        let script_dir = tmp.path().to_str().unwrap().to_string();
        let shims_dir = create_posix_shims(&script_dir, "v5.3.2", "/opt/esp/esp-idf", "/bin/echo")
            .expect("create shims");
        let export_paths = vec![shims_dir.to_string_lossy().to_string()];
        let env_vars = vec![("IDF_TOOLS_PATH".to_string(), "/opt/esp/tools".to_string())];

        for create in [
            create_activation_shell_script,
            create_deactivation_shell_script,
        ] {
            create(
                &script_dir,
                "/opt/esp/esp-idf",
                "/opt/esp/tools",
                Some("/opt/esp/tools/python"),
                "v5.3.2",
                export_paths.clone(),
                env_vars.clone(),
                "/bin/echo",
            )
            .expect("create script");
        }

        let output = std::process::Command::new("sh")
            .args([
                "-c",
                ". \"$1/activate_idf_v5.3.2.sh\" >/dev/null 2>&1; \
                 sh -c 'idf.py hello'; \
                 . \"$1/deactivate_idf_v5.3.2.sh\" >/dev/null 2>&1; \
                 sh -c 'command -v idf.py' || echo gone",
                "sh",
                &script_dir,
            ])
            .output()
            .expect("run activation flow");
        assert_eq!(
            String::from_utf8_lossy(&output.stdout),
            "/opt/esp/esp-idf/tools/idf.py hello\ngone\n",
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// Same as above for fish, on POSIX only.
    #[cfg(not(target_os = "windows"))]
    #[test]
    fn test_fish_activation_and_deactivation_scripts_render() {
        let tmp = TempDir::new().unwrap();
        let script_dir = tmp.path().to_str().unwrap().to_string();

        let export_paths = vec!["/opt/esp/tools/xtensa-esp-elf".to_string()];
        let env_vars = vec![("IDF_TOOLS_PATH".to_string(), "/opt/esp/tools".to_string())];

        create_fish_script(
            &script_dir,
            "/opt/esp/esp-idf",
            "/opt/esp/tools",
            Some("/opt/esp/tools/python"),
            "v5.3.2",
            export_paths.clone(),
            env_vars.clone(),
            "/opt/esp/tools/python/bin/python",
        )
        .expect("create fish activate");

        create_deactivation_fish_script(
            &script_dir,
            "/opt/esp/esp-idf",
            "/opt/esp/tools",
            Some("/opt/esp/tools/python"),
            "v5.3.2",
            export_paths,
            env_vars,
            "/opt/esp/tools/python/bin/python",
        )
        .expect("create fish deactivate");

        let activate =
            fs::read_to_string(PathBuf::from(&script_dir).join("activate_idf_v5.3.2.fish"))
                .expect("read fish activate");
        let deactivate =
            fs::read_to_string(PathBuf::from(&script_dir).join("deactivate_idf_v5.3.2.fish"))
                .expect("read fish deactivate");

        assert!(!activate.contains("{{"));
        assert!(!deactivate.contains("{{"));
        assert!(deactivate.contains("activate_idf_v5.3.2.fish"));
        assert!(deactivate.contains("/opt/esp/tools/xtensa-esp-elf"));
        assert!(deactivate.contains("ESP_IDF_VERSION"));

        // Regression: the -h branch must `return 0`, not `exit 0`.
        // In fish, `exit` inside a sourced script terminates the
        // entire shell session, which would unexpectedly close the
        // user's terminal.
        assert!(
            deactivate.contains("return 0"),
            "Fish deactivate -h branch must use `return 0`. Got:\n{deactivate}"
        );
        assert!(
            !deactivate.contains("exit 0"),
            "Fish deactivate must not use `exit 0` (it would close the user's terminal). Got:\n{deactivate}"
        );
    }

    /// Smoke-tests the Windows profile renderers. We can call the
    /// internal helpers directly on any OS; the templates are platform-
    /// agnostic until render_and_write_profile rewrites line endings.
    #[test]
    fn test_windows_profile_renderers_smoke() {
        let tmp = TempDir::new().unwrap();
        let script_dir = tmp.path().to_str().unwrap().to_string();

        let export_paths = vec!["C:/esp/tools/xtensa-esp-elf/bin".to_string()];
        let env_vars = vec![("IDF_TOOLS_PATH".to_string(), "C:/esp/tools".to_string())];

        // create_powershell_profile / create_batch_profile are private,
        // but we can call them within the same module's tests.
        let ps = create_powershell_profile(
            &script_dir,
            "C:/esp/esp-idf",
            "C:/esp/tools",
            Some("C:/esp/tools/python"),
            "v5.3.2",
            export_paths.clone(),
            env_vars.clone(),
            "C:/esp/tools/python/python.exe",
        )
        .expect("create PS profile");
        let ps_deact = create_powershell_deactivate_profile(
            &script_dir,
            "C:/esp/esp-idf",
            "C:/esp/tools",
            Some("C:/esp/tools/python"),
            "v5.3.2",
            export_paths.clone(),
            env_vars.clone(),
            "C:/esp/tools/python/python.exe",
        )
        .expect("create PS deactivate");
        let bat = create_batch_profile(
            &script_dir,
            "C:/esp/esp-idf",
            "C:/esp/tools",
            Some("C:/esp/tools/python"),
            "v5.3.2",
            export_paths.clone(),
            env_vars.clone(),
            "C:/esp/tools/python/python.exe",
        )
        .expect("create batch profile");
        let bat_deact = create_batch_deactivate_profile(
            &script_dir,
            "C:/esp/esp-idf",
            "C:/esp/tools",
            Some("C:/esp/tools/python"),
            "v5.3.2",
            export_paths,
            env_vars,
            "C:/esp/tools/python/python.exe",
        )
        .expect("create batch deactivate");

        for (path, label) in [
            (&ps, "powershell activate"),
            (&ps_deact, "powershell deactivate"),
            (&bat, "batch activate"),
            (&bat_deact, "batch deactivate"),
        ] {
            let content = fs::read_to_string(path).expect(label);
            assert!(!content.contains("{{"), "{label} has placeholders");
        }

        let ps_deact_content = fs::read_to_string(&ps_deact).expect("read PS deact");
        assert!(
            ps_deact_content.contains("Microsoft.v5.3.2.PowerShell_deactivate.ps1"),
            "PS deactivate did not contain its own filename. Got:\n{ps_deact_content}"
        );
        // The help text should describe what the script does.
        assert!(ps_deact_content.contains("Removes the ESP-IDF environment"));

        let bat_deact_content = fs::read_to_string(&bat_deact).expect("read BAT deact");
        assert!(
            bat_deact_content.contains("Microsoft.v5.3.2_deactivate.bat"),
            "BAT deactivate did not contain its own filename. Got:\n{bat_deact_content}"
        );
        assert!(bat_deact_content.contains("Removed IDF toolchain entries from PATH"));

        // Regression: the BAT deactivation script must use `delims== `
        // (both = and space) with tokens=1,2 so that `set VAR=val` is
        // parsed as K=`set`, L=`VAR`. Using `delims==` alone would
        // leave K holding `set VAR` and silently fail to unset anything.
        assert!(
            bat_deact_content.contains("delims== "),
            "BAT deactivate must use `delims== ` (both = and space). Got:\n{bat_deact_content}"
        );
        assert!(
            bat_deact_content.contains("tokens=1,2"),
            "BAT deactivate must use `tokens=1,2`. Got:\n{bat_deact_content}"
        );
        // And it must NOT use the broken `tokens=1,*` form.
        assert!(
            !bat_deact_content.contains("tokens=1,*"),
            "BAT deactivate still contains the broken `tokens=1,*` form. Got:\n{bat_deact_content}"
        );

        // Regression: the BAT deactivate must not call `doskey /reinstall`
        // (it would clobber every doskey macro in the user's session,
        // not just the IDF ones).
        assert!(
            !bat_deact_content.contains("doskey /reinstall"),
            "BAT deactivate must not call `doskey /reinstall`. Got:\n{bat_deact_content}"
        );

        // Regression: the BAT deactivate must not leave a stray
        // `endlocal` at the very end (it could prematurely end a
        // setlocal in a calling script) and must clean up
        // ACTIVATE_SCRIPT at the `:end` label.
        let last_meaningful = bat_deact_content
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty() && !l.trim_start().starts_with("REM "))
            .unwrap_or("");
        assert!(
            !last_meaningful.trim().eq_ignore_ascii_case("endlocal"),
            "BAT deactivate must not have a trailing `endlocal`. Got:\n{bat_deact_content}"
        );
        assert!(
            bat_deact_content.contains("set \"ACTIVATE_SCRIPT=\""),
            "BAT deactivate must clear ACTIVATE_SCRIPT at the :end label. Got:\n{bat_deact_content}"
        );
    }
}
