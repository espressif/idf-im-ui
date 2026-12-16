use anyhow::{anyhow, Context, Result};
use log::{debug, error, info, trace, warn};
#[cfg(feature = "userustpython")]
use rustpython_vm as vm;
#[cfg(feature = "userustpython")]
use rustpython_vm::function::PosArgs;
use semver::{Version, VersionReq};
#[cfg(feature = "userustpython")]
use std::process::ExitCode;
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, SystemTime},
    vec,
};
#[cfg(feature = "userustpython")]
use vm::{builtins::PyStrRef, Interpreter};

use crate::{
    command_executor::{self, execute_command_direct},
    download_file, ensure_path, replace_unescaped_spaces_posix, replace_unescaped_spaces_win,
    settings::VersionPaths,
    utils::{
        find_directories_by_partial_name, parse_cmake_version, remove_after_second_dot,
        GenericCheckResult,
    },
};

/// Identifies which Python sanity check a [`GenericCheckResult`] belongs to.
///
/// Consumers (CLI, GUI) map these variants to translated display names and
/// OS-aware resolution hints — the library itself stays i18n-free.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SanityCheck {
    AppExecutionAlias,
    PythonVersion,
    Architecture,
    Pip,
    Venv,
    StdLib,
    Ctypes,
    Ssl,
}

impl SanityCheck {
    fn key_name(&self) -> &'static str {
        match self {
            SanityCheck::AppExecutionAlias => "app_alias",
            SanityCheck::PythonVersion => "version",
            SanityCheck::Architecture => "arch",
            SanityCheck::Pip => "pip",
            SanityCheck::Venv => "venv",
            SanityCheck::StdLib => "stdlib",
            SanityCheck::Ctypes => "ctypes",
            SanityCheck::Ssl => "ssl",
        }
    }

    pub fn display_key(&self) -> String {
        format!("python.sanitycheck.check.{}", self.key_name())
    }

    pub fn hint_key_for_os(&self, os: &str) -> String {
        let os_suffix = match (self, os) {
            (SanityCheck::Venv | SanityCheck::Ctypes | SanityCheck::Ssl, "macos") => ".macos",
            (SanityCheck::Venv | SanityCheck::Ctypes | SanityCheck::Ssl, "windows") => ".windows",
            (SanityCheck::Venv | SanityCheck::Ctypes | SanityCheck::Ssl, _) => ".linux",
            _ => "",
        };
        format!("python.sanitycheck.hint.{}{}", self.key_name(), os_suffix)
    }
}

/// Runs a Python script from a specified file with optional arguments and environment variables.
/// todo: check documentation
/// # Parameters
///
/// * `path` - A reference to a string representing the path to the Python script file.
/// * `args` - An optional reference to a string representing the arguments to be passed to the Python script.
/// * `python` - An optional reference to a string representing the Python interpreter to be used.
/// * `envs` - An optional reference to a vector of tuples representing environment variables to be set for the Python script.
///
/// # Returns
///
/// * `Result<String, String>` - On success, returns a `Result` containing the standard output of the Python script as a string.
///   On error, returns a `Result` containing the standard error of the Python script as a string.
pub fn run_python_script_from_file(
    path: &str,
    args: Option<&str>,
    python: Option<&str>,
    envs: Option<&Vec<(String, String)>>,
) -> Result<String, String> {
    let detected;
    let python_cmd = match python {
        Some(p) => p,
        None => {
            detected = detect_default_python().unwrap_or_else(|_| "python3".to_string());
            &detected
        }
    };

    let callable = match args {
        Some(args) => format!("{} {} {}", python_cmd, path, args),
        None => format!("{} {}", python_cmd, path),
    };
    let executor = command_executor::get_executor();
    let powershell = command_executor::find_powershell();
    let powershell = powershell.to_string_lossy();

    let output = match envs {
        Some(envs) => {
            let envs_str = envs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect::<Vec<(&str, &str)>>();

            match std::env::consts::OS {
                "windows" => executor.execute_with_env(
                    &powershell,
                    &[
                        "-NoProfile",
                        "-Command",
                        python_cmd,
                        path,
                        args.unwrap_or(""),
                    ],
                    envs_str,
                ),
                _ => executor.execute_with_env("bash", &["-c", &callable], envs_str),
            }
        }
        None => match std::env::consts::OS {
            "windows" => executor.execute(
                &powershell,
                &[
                    "-NoProfile",
                    "-Command",
                    python_cmd,
                    path,
                    args.unwrap_or(""),
                ],
            ),
            _ => executor.execute("bash", &["-c", &callable]),
        },
    };

    match output {
        Ok(out) => {
            if out.status.success() {
                Ok(std::str::from_utf8(&out.stdout).unwrap().to_string())
            } else {
                Err(std::str::from_utf8(&out.stderr).unwrap().to_string())
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Downloads the ESP-IDF constraints file for a given IDF version.
///
/// This function constructs the appropriate constraints file name and URL based on the
/// provided `idf_version`. It first checks if the file already exists locally and
/// was downloaded within the last 24 hours. If it's fresh, the download is skipped.
/// Otherwise, it creates the necessary directories and proceeds to download the file.
///
/// # Arguments
///
/// * `idf_tools_path` - A reference to a `Path` indicating the directory where IDF tools
///   and associated files (like the constraints file) are stored.
/// * `idf_version` - A string slice representing the ESP-IDF version.
///   For example, "master", "v4.4", or "v5.1".
///
/// # Returns
///
/// A `Result` which is:
/// - `Ok(PathBuf)` containing the path to the downloaded (or existing fresh)
///   constraints file if the operation was successful.
/// - `Err(anyhow::Error)` if an error occurred during directory creation,
///   downloading, or other file operations.
///
/// # Errors
///
/// This function can return an error if:
/// - There are issues creating the parent directories for the constraints file.
/// - The download of the constraints file fails for any reason (e.g., network issues,
///   invalid URL, server errors).
/// - File system metadata cannot be accessed or modified times cannot be determined.
pub async fn download_constraints_file(
    idf_tools_path: &Path,
    idf_version: &str,
) -> Result<PathBuf> {
    let constraint_file = format!(
        "espidf.constraints.{}.txt",
        remove_after_second_dot(idf_version)
    );
    let constraint_path = idf_tools_path.join(&constraint_file);
    let constraint_url = format!("https://dl.espressif.com/dl/esp-idf/{}", constraint_file);

    // Check if file exists and is fresh (less than 1 day old)
    if constraint_path.exists() {
        if let Ok(metadata) = fs::metadata(&constraint_path) {
            if let Ok(modified) = metadata.modified() {
                let now = SystemTime::now();
                if now.duration_since(modified).unwrap_or_default() < Duration::from_secs(86400) {
                    info!(
                        "Skipping the download of {} because it was downloaded recently.",
                        constraint_path.display()
                    );
                    return Ok(constraint_path);
                }
            }
        }
    }

    // Create directory if needed
    if let Some(parent) = constraint_path.parent() {
        fs::create_dir_all(parent)?;
    }

    // Download the constraints file
    info!("Downloading constraints file from {}", constraint_url);

    match download_file(&constraint_url, idf_tools_path.to_str().unwrap(), None).await {
        Ok(_) => {}
        Err(e) => {
            error!("Failed to download constraints file: {}", e);
            return Err(anyhow!("Failed to download constraints file: {}", e));
        }
    }

    info!(
        "Downloaded constraints file to {}",
        constraint_path.display()
    );
    Ok(constraint_path)
}

/// Creates a Python virtual environment at the specified path.
///
/// This function executes the `python3 -m venv` command to create a new virtual
/// environment. It adapts the command based on the operating system to ensure
/// compatibility (using `powershell` on Windows and `bash` on other systems).
///
/// # Arguments
///
/// * `venv_path` - A string slice that specifies the desired path for the new
///   virtual environment.
///
/// # Returns
///
/// A `Result` which is:
/// - `Ok(String)` containing the standard output from the `venv` command if
///   the virtual environment was created successfully.
/// - `Err(String)` containing the standard error output or an error message
///   if the command failed to execute or if the `venv` creation was unsuccessful.
///
/// # Errors
///
/// This function can return an error if:
/// - The `python3` command is not found in the system's PATH.
/// - There are insufficient permissions to create directories at `venv_path`.
/// - Other system-level errors prevent the command from executing.
/// - The `python -m venv` command itself encounters an error (e.g., invalid path).
fn create_python_venv(venv_path: &str, python_executable: &str) -> Result<String, String> {
    info!("Creating Python virtual environment at: {}", venv_path);
    debug!("Using Python executable: {}", python_executable);

    let output =
        command_executor::execute_command_direct(python_executable, &["-m", "venv", venv_path]);

    match output {
        Ok(out) => {
            if out.status.success() {
                Ok(std::str::from_utf8(&out.stdout)
                    .unwrap_or("Success (non-UTF8 output)")
                    .to_string())
            } else {
                debug!(
                    "Failed to create Python virtual environment. stderr: {} \n stdout: {}",
                    std::str::from_utf8(&out.stderr).unwrap_or("Error (non-UTF8 output)"),
                    std::str::from_utf8(&out.stdout).unwrap_or("Error (non-UTF8 output)")
                );
                let stderr_str = String::from_utf8_lossy(&out.stderr);
                let stdout_str = String::from_utf8_lossy(&out.stdout);
                debug!(
                    "Failed to create Python virtual environment. stderr: {} \n stdout: {}",
                    stderr_str, stdout_str
                );
                Err(stderr_str.into_owned())
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

/// Quotes a value so it can be embedded safely in a POSIX shell command.
///
/// Thin wrapper over [`shlex::try_quote`] that turns a NUL byte in the input
/// into a regular [`std::io::Error`] instead of silently producing a command
/// line the shell cannot parse.
fn shell_quote(value: &str) -> Result<String, std::io::Error> {
    shlex::try_quote(value)
        .map(std::borrow::Cow::into_owned)
        .map_err(std::io::Error::other)
}

/// Installs Python packages listed in a requirements file into a specified virtual environment
/// using pip.
///
/// This function activates the virtual environment and then runs `pip install -r` to install
/// the dependencies. It also handles an optional constraints file to manage package versions.
/// The function adjusts its command execution based on the operating system (Windows or Unix-like)
/// and temporarily disables `PIP_USER` if it's set, to ensure packages are installed into
/// the virtual environment.
///
/// # Arguments
///
/// * `venv_path` - A reference to a `Path` pointing to the root directory of the Python
///   virtual environment.
/// * `requirements_file` - A reference to a `Path` pointing to the `requirements.txt` file
///   containing the list of Python packages to install.
/// * `constraint_file` - An `Option<PathBuf>` that, if present, specifies the path to a
///   pip constraints file (`.txt`). This file can be used to pin package versions.
/// * `wheel_dir` - An `Option<PathBuf>` that, if present, enables offline installation mode
///   by specifying a directory containing wheel files.
/// * `pypi_mirror` - An `Option<String>` that, if present, specifies a custom PyPI mirror URL
///   to use as the package index (e.g., "https://pypi.tuna.tsinghua.edu.cn/simple").
/// * `upgrade` - Whether to pass `--upgrade`. With it, pip ignores the versions already
///   installed and resolves every requirement against the index, which costs a request per
///   package even when the environment already satisfies everything. Without it, pip keeps
///   any installed version that satisfies its requirement and the constraints file, and only
///   reaches out for the packages that are missing or no longer satisfy them.
///
/// # Returns
///
/// A `Result<(), std::io::Error>` which is:
/// - `Ok(())` if the pip installation was successful.
/// - `Err(std::io::Error)` if the command failed to execute, or if pip
///   returned a non-zero exit code (indicating an installation error). The error
///   will contain the standard error output from the pip command.
///
/// # Errors
///
/// This function can return an `std::io::Error` if:
/// - The `python` or `python.exe` executable within the virtual environment
///   cannot be found or executed.
/// - The `requirements_file` does not exist or is not readable.
/// - The `constraint_file` (if provided) does not exist or is not readable.
/// - There are network issues preventing pip from downloading packages.
/// - Dependency conflicts or other pip-related errors occur during installation.
pub fn pip_install_requirements(
    venv_path: &Path,
    requirements_file: &Path,
    constraint_file: &Option<PathBuf>,
    wheel_dir: &Option<PathBuf>,
    pypi_mirror: &Option<String>,
    upgrade: bool,
) -> Result<(), std::io::Error> {
    let python_location = match std::env::consts::OS {
        "windows" => venv_path.join("Scripts").join("python.exe"),
        _ => venv_path.join("bin").join("python3"),
    };
    std::env::set_var("VIRTUAL_ENV", venv_path.to_str().unwrap());
    if std::env::var("PIP_USER").unwrap_or_default() == "yes" {
        debug!("Found PIP_USER=\"yes\" in the environment. Disabling PIP_USER in this shell to install packages into a virtual environment.");
        std::env::set_var("PIP_USER", "no");
    }
    let constrain_path = match constraint_file {
        Some(path) => path.to_str().unwrap(),
        None => "",
    };

    const ESPRESSIF_PYPI: &str = "https://dl.espressif.com/pypi/";

    match std::env::consts::OS {
        "windows" => {
            match if let Some(wheel_dir) = wheel_dir {
                // Offline mode — local wheels only, no indexes needed
                let mut args = vec![
                    "-m",
                    "pip",
                    "install",
                    "-r",
                    requirements_file.to_str().unwrap(),
                ];
                if upgrade {
                    args.push("--upgrade");
                }
                args.extend_from_slice(&[
                    "--constraint",
                    constrain_path,
                    "--no-index",
                    "--find-links",
                    wheel_dir.to_str().unwrap(),
                ]);
                command_executor::execute_command_direct_with_env(
                    python_location.to_str().unwrap(),
                    &args,
                    vec![("VIRTUAL_ENV", venv_path.to_str().unwrap())],
                )
            } else {
                let mut args = vec![
                    "-m",
                    "pip",
                    "install",
                    "-r",
                    requirements_file.to_str().unwrap(),
                ];
                if upgrade {
                    args.push("--upgrade");
                }
                args.extend_from_slice(&[
                    "--constraint",
                    constrain_path,
                    "--prefer-binary", // ← never compile if a wheel exists anywhere
                ]);

                if let Some(mirror_url) = pypi_mirror {
                    args.push("--index-url");
                    args.push(ESPRESSIF_PYPI);
                    args.push("--extra-index-url");
                    args.push(mirror_url.as_str());
                } else {
                    args.push("--index-url");
                    args.push(ESPRESSIF_PYPI);
                }

                command_executor::execute_command_direct_with_env(
                    python_location.to_str().unwrap(),
                    &args,
                    vec![("VIRTUAL_ENV", venv_path.to_str().unwrap())],
                )
            } {
                Ok(out) => {
                    if out.status.success() {
                        Ok(())
                    } else {
                        let error_msg = String::from_utf8_lossy(&out.stderr).to_string();
                        Err(std::io::Error::other(error_msg))
                    }
                }
                Err(e) => Err(e),
            }
        }
        _ => {
            let upgrade_flag = if upgrade { " --upgrade" } else { "" };
            match if let Some(wheel_dir) = wheel_dir {
                // Offline mode — local wheels only
                command_executor::execute_command_direct_with_env(
                    "bash",
                    &[
                        "-c",
                        &format!(
                            "{} -m pip install -r {}{} --constraint {} --no-index --find-links {}",
                            shell_quote(python_location.to_str().unwrap())?,
                            shell_quote(requirements_file.to_str().unwrap())?,
                            upgrade_flag,
                            shell_quote(constrain_path)?,
                            shell_quote(wheel_dir.to_str().unwrap())?
                        ),
                    ],
                    vec![("VIRTUAL_ENV", venv_path.to_str().unwrap())],
                )
            } else {
                let cmd = if let Some(mirror_url) = pypi_mirror {
                    format!(
                    "{} -m pip install -r {}{} --constraint {} --prefer-binary --index-url {} --extra-index-url {}",
                    shell_quote(python_location.to_str().unwrap())?,
                    shell_quote(requirements_file.to_str().unwrap())?,
                    upgrade_flag,
                    shell_quote(constrain_path)?,
                    shell_quote(ESPRESSIF_PYPI)?,
                    shell_quote(mirror_url)?,
                  )
                } else {
                    format!(
                        "{} -m pip install -r {}{} --constraint {} --prefer-binary --index-url {}",
                        shell_quote(python_location.to_str().unwrap())?,
                        shell_quote(requirements_file.to_str().unwrap())?,
                        upgrade_flag,
                        shell_quote(constrain_path)?,
                        shell_quote(ESPRESSIF_PYPI)?,
                    )
                };

                command_executor::execute_command_direct_with_env(
                    "bash",
                    &["-c", &cmd],
                    vec![("VIRTUAL_ENV", venv_path.to_str().unwrap())],
                )
            } {
                Ok(out) => {
                    if out.status.success() {
                        trace!(
                            "pip install output: {}",
                            std::str::from_utf8(&out.stdout).unwrap()
                        );
                        Ok(())
                    } else {
                        Err(std::io::Error::other(
                            std::str::from_utf8(&out.stderr).unwrap().to_string(),
                        ))
                    }
                }
                Err(e) => Err(e),
            }
        }
    }
}

/// Detects the Python version being used in the virtual environment
///
/// # Arguments
/// * `python_executable` - Path to the Python executable
///
/// # Returns
/// * `Result<String, String>` - Python version string (e.g., "3.11") or error
fn detect_python_version(python_executable: &str) -> Result<String, String> {
    match execute_command_direct(python_executable, &["--version"]) {
        Ok(output) => {
            if output.status.success() {
                let version_output = String::from_utf8_lossy(&output.stdout);
                // Parse "Python 3.11.x" to get "3.11"
                if let Some(version_part) = version_output.split_whitespace().nth(1) {
                    let version_parts: Vec<&str> = version_part.split('.').collect();
                    if version_parts.len() >= 2 {
                        return Ok(format!("{}.{}", version_parts[0], version_parts[1]));
                    }
                }
                Err(format!(
                    "Could not parse Python version from: {}",
                    version_output
                ))
            } else {
                Err(format!(
                    "Failed to get Python version: {}",
                    String::from_utf8_lossy(&output.stderr)
                ))
            }
        }
        Err(e) => Err(format!("Failed to execute Python version check: {}", e)),
    }
}

/// Finds the appropriate wheel directory for the detected Python version
///
/// # Arguments
/// * `offline_archive_dir` - Base offline archive directory
/// * `python_version` - Python version string (e.g., "3.11")
///
/// # Returns
/// * `Option<PathBuf>` - Path to the appropriate wheel directory, or None if not found
fn find_wheel_directory(offline_archive_dir: &Path, python_version: &str) -> Option<PathBuf> {
    // Try different naming formats
    let possible_formats = vec![
        format!("wheels_py{}", python_version.replace('.', "")),
        format!("wheels_py{}", python_version.replace('.', "_")),
        format!("wheels_py{}", python_version.replace(".", "_")),
    ];

    for format_name in possible_formats {
        let versioned_wheel_dir = offline_archive_dir.join(&format_name);
        debug!("Looking for wheels in: {}", versioned_wheel_dir.display());

        if versioned_wheel_dir.exists() {
            info!(
                "Found Python {}-specific wheel directory: {}",
                python_version,
                versioned_wheel_dir.display()
            );
            return Some(versioned_wheel_dir);
        }
    }

    // Fallback: try the old "wheels" directory for backward compatibility
    let legacy_wheel_dir = offline_archive_dir.join("wheels");
    if legacy_wheel_dir.exists() {
        warn!(
            "Using legacy wheel directory (may not be compatible): {}",
            legacy_wheel_dir.display()
        );
        return Some(legacy_wheel_dir);
    }

    // List available wheel directories for debugging
    if let Ok(entries) = std::fs::read_dir(offline_archive_dir) {
        let wheel_dirs: Vec<String> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("wheels_"))
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .collect();

        if !wheel_dirs.is_empty() {
            warn!("Available wheel directories: {:?}", wheel_dirs);
            warn!("Could not find wheels for Python {}, you might need to rebuild the offline archive with this Python version\nIf the install then fails, rebuild the offline archive with this Python version, or use Python 3.11, 3.12, 3.13, 3.14, or 3.15 when the archive already has matching wheels. On an unsupported platform, such as Windows on ARM, use a supported one.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e205", python_version);
        }
    }

    None
}

fn remove_python_venv(venv_path: &Path) {
    if !venv_path.exists() {
        return;
    }
    debug!("venv already exists, removing it");
    match std::fs::remove_dir_all(venv_path) {
        Ok(_) => debug!("venv removed"),
        Err(e) => warn!(
            "failed to remove venv: {}, trying to proceed nonetheless",
            e
        ),
    }
}

/// Returns the canonical `sys.base_prefix` of `python`, or `None` if it does not run.
fn python_base_prefix(python: &str) -> Option<PathBuf> {
    let out = execute_command_direct(python, &["-c", "import sys; print(sys.base_prefix)"]).ok()?;
    if !out.status.success() {
        return None;
    }
    let prefix = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if prefix.is_empty() {
        return None;
    }
    Some(fs::canonicalize(&prefix).unwrap_or_else(|_| PathBuf::from(prefix)))
}

/// Deletes the virtual environment if another interpreter created it.
///
/// `python -m venv` on an existing environment rewrites `pyvenv.cfg` but keeps the old
/// `bin/python` links, so the environment would keep running the old interpreter.
fn remove_venv_if_interpreter_changed(
    venv_path: &Path,
    venv_python: &Path,
    python_executable: &str,
) {
    if !venv_path.exists() {
        return;
    }
    let Some(wanted) = python_base_prefix(python_executable) else {
        return;
    };
    let current = python_base_prefix(&venv_python.to_string_lossy());
    if current.as_ref() != Some(&wanted) {
        info!(
            "The Python virtual environment at {} was created with another interpreter ({}). Recreating it with {}",
            venv_path.display(),
            current.map_or_else(|| "not runnable".to_string(), |p| p.display().to_string()),
            python_executable
        );
        remove_python_venv(venv_path);
    }
}

/// Creates the virtual environment (if needed) and installs every requirements file.
///
/// `upgrade` is passed through to pip: a rebuilt environment is resolved fresh against
/// the index, while a reused one keeps whatever already satisfies the constraints.
fn populate_venv(
    venv_path: &Path,
    python_executable: &str,
    requirements_file_list: &[PathBuf],
    constraint_file: &Option<PathBuf>,
    wheel_dir: &Option<PathBuf>,
    pypi_mirror: &Option<String>,
    upgrade: bool,
) -> Result<(), String> {
    match ensure_path(venv_path.to_str().unwrap()) {
        Ok(_) => debug!("venv path ensured: {}", venv_path.display()),
        Err(e) => {
            error!("failed to ensure venv path: {}\nFix: Install Python 3.10 to 3.15 that provides the venv module, then rerun eim.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e203", e);
            return Err(format!("failed to ensure venv path: {}\nFix: Install Python 3.10 to 3.15 that provides the venv module, then rerun eim.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e203", e));
        }
    }

    match create_python_venv(venv_path.to_str().unwrap(), python_executable) {
        Ok(_) => debug!("venv created"),
        Err(e) => {
            error!("failed to create venv: {}\nFix: Install Python 3.10 to 3.15 that provides the venv module, then rerun eim.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e203", e);
            return Err(format!("failed to create venv: {}\nFix: Install Python 3.10 to 3.15 that provides the venv module, then rerun eim.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e203", e));
        }
    }

    for requirements_file in requirements_file_list {
        match pip_install_requirements(
            venv_path,
            requirements_file,
            constraint_file,
            wheel_dir,
            pypi_mirror,
            upgrade,
        ) {
            Ok(_) => debug!("requirements installed: {}", requirements_file.display()),
            Err(e) => {
                error!(
                    "failed to install requirements from file {:?}: {}\nFix: Rerun eim. To select another package index, pass --pypi-mirror.\nDocs: EIM-E203 in the EIM troubleshooting guide",
                    requirements_file, e
                );
                return Err(format!(
                    "failed to install requirements from file {:?}: {}\nFix: Rerun eim. To select another package index, pass --pypi-mirror.\nDocs: EIM-E203 in the EIM troubleshooting guide",
                    requirements_file, e
                ));
            }
        }
    }
    Ok(())
}

/// Per-run choices for [`install_python_env`].
#[derive(Debug, Clone)]
pub struct PythonEnvOptions<'a> {
    /// PyPI mirror URL, used as an extra index after the Espressif index.
    pub pypi_mirror: &'a Option<String>,
    /// Whether to pass `--upgrade` to pip on the first attempt. `None` behaves like `Some(true)`.
    pub force_upgrade: Option<bool>,
    /// Interpreter that creates the virtual environment. `None` selects the Python EIM
    /// installed, then automatic detection.
    pub python_executable: Option<&'a str>,
}

/// Selects the interpreter that creates the ESP-IDF virtual environment.
///
/// A selected interpreter that does not run is an error. EIM does not fall back to
/// the Python it installed or to automatic detection in that case.
fn resolve_venv_python(idf_tools_path: &Path, selected: Option<&str>) -> Result<String, String> {
    if let Some(python) = selected {
        if is_python3(python) {
            info!("Using the selected Python interpreter: {}", python);
            return Ok(python.to_string());
        }
        return Err(format!(
            "The selected Python interpreter does not run: {}\nFix: Pass the path of a working Python 3.10 to 3.15 interpreter, or pass --python-executable auto to use automatic detection.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e201",
            python
        ));
    }
    let python_installed_by_us = idf_tools_path.join("python").join("python");
    if is_python3(python_installed_by_us.to_str().unwrap()) {
        return Ok(python_installed_by_us.display().to_string());
    }
    Ok(detect_default_python().unwrap_or_else(|_| "python3".to_string()))
}

/// Installs or updates the Python virtual environment for a specific ESP-IDF version.
///
/// The existing virtual environment is kept and pip runs against it. By default
/// (`force_upgrade` unset or `Some(true)`) pip is run with `--upgrade`, so packages move
/// to the newest release allowed by the constraints. With `Some(false)` the `--upgrade`
/// flag is omitted and pip installs only the packages that are missing or no longer
/// satisfy the constraints, which is much faster because pip does not check every
/// package against the index. If the first attempt fails (venv creation or a non-zero
/// pip exit), the environment is deleted and pip is retried once with `--upgrade`
/// regardless of `force_upgrade`; a second failure is returned as an error.
///
/// # Arguments
///
/// * `paths` - Version-specific paths (IDF checkout, venv location, etc.).
/// * `idf_version` - A string slice representing the ESP-IDF version (e.g., "v5.1", "master").
/// * `idf_tools_path` - A reference to a `Path` where ESP-IDF tools, including the
///   Python virtual environment, should be stored.
/// * `features` - A slice of `String`s, where each string represents an additional
///   feature whose Python requirements should be installed (e.g., "esp_gh_action").
///   These correspond to files like `requirements_esp_gh_action.txt`.
/// * `offline_archive_dir` - Optional path to offline archive directory containing
///   pre-downloaded wheels and constraints files.
/// * `options` - PyPI mirror, pip upgrade behavior, and the interpreter that creates the
///   virtual environment. See [`PythonEnvOptions`].
///
/// # Returns
///
/// A `Result<(), String>` which is:
/// - `Ok(())` if the Python environment was installed or updated successfully.
/// - `Err(String)` if any step of the installation process fails, containing
///   a descriptive error message.
pub async fn install_python_env(
    paths: &VersionPaths,
    idf_version: &str,
    idf_tools_path: &Path,
    features: &[String],
    offline_archive_dir: Option<&Path>,
    options: &PythonEnvOptions<'_>,
) -> Result<(), String> {
    let mut offline_mode = false;
    let venv_path = paths.python_venv_path.clone();

    if let Some(_offline_dir) = offline_archive_dir {
        offline_mode = true;
    } else {
        debug!("No offline archive directory provided, skipping copying contents.");
    }

    let python_executable = resolve_venv_python(idf_tools_path, options.python_executable)?;
    remove_venv_if_interpreter_changed(&venv_path, &paths.python_path, &python_executable);

    // install the requirements
    let mut requirements_file_list = vec![];

    let base_requirements_path = paths.idf_path.join("tools").join("requirements");
    requirements_file_list.push(base_requirements_path.join("requirements.core.txt"));
    // prepare list of requirements files
    for feature in features {
        let requirements_file =
            base_requirements_path.join(format!("requirements.{}.txt", feature));
        if requirements_file.exists() {
            requirements_file_list.push(requirements_file);
        } else {
            warn!(
                "requirements file not found: {}",
                requirements_file.display()
            );
        }
    }
    let constrains_idf_version = match parse_cmake_version(paths.idf_path.to_str().unwrap()) {
        Ok((maj, min)) => format!("v{}.{}", maj, min),
        Err(e) => {
            warn!("Failed to parse CMake version: {}", e);
            idf_version.to_string()
        }
    };

    let constraint_file = if offline_mode {
        let filename = format!(
            "espidf.constraints.{}.txt",
            remove_after_second_dot(&constrains_idf_version)
        );
        let src_path = offline_archive_dir.unwrap().join(filename.clone());
        let dest_path = idf_tools_path.join(filename.clone());
        fs::copy(src_path.clone(), dest_path.clone()).map_err(|e| {
            format!(
                "Failed to copy constraints file: {} error: {}",
                src_path.display(),
                e
            )
        })?;
        Some(dest_path)
    } else {
        match download_constraints_file(idf_tools_path, &constrains_idf_version)
            .await
            .context("Failed to download constraints file")
        {
            Ok(constraint_file) => {
                debug!("Using constraints file: {}", constraint_file.display());
                Some(constraint_file)
            }
            Err(e) => {
                warn!("Failed to download constraints file: {}\nInstallation continues without this file. If package installation then fails, retry when the Espressif download host can be reached. A mirror flag does not replace that host. If downloads keep failing, use an offline archive (--use-local-archive). On an unsupported platform, such as Windows on ARM, use a supported one.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e204", e);
                None
            }
        }
    };

    // Determine the appropriate wheel directory for offline mode
    let wheel_dir = if offline_mode {
        let archive_dir = offline_archive_dir.unwrap();

        // Detect the Python version being used
        let python_version = detect_python_version(&python_executable)
            .map_err(|e| format!("Failed to detect Python version: {}", e))?;

        info!("Detected Python version: {}", python_version);

        // Find the appropriate wheel directory
        match find_wheel_directory(archive_dir, &python_version) {
            Some(wheel_path) => Some(wheel_path),
            None => {
                return Err(format!(
                    "No compatible wheel directory found for Python {}. Available wheel directories should be named like 'wheels_py311', 'wheels_py312', etc.\nFix: Rebuild the offline archive with this Python version, or use Python 3.11, 3.12, 3.13, 3.14, or 3.15 when the archive already has matching wheels. On an unsupported platform, such as Windows on ARM, use a supported one.\nDocs: https://docs.espressif.com/projects/idf-im-ui/en/latest/troubleshooting.html#eim-e205",
                    python_version
                ));
            }
        }
    } else {
        None
    };

    if let Err(e) = populate_venv(
        &venv_path,
        &python_executable,
        &requirements_file_list,
        &constraint_file,
        &wheel_dir,
        options.pypi_mirror,
        options.force_upgrade.unwrap_or(true),
    ) {
        warn!(
            "Python environment reuse failed; deleting the virtual environment and retrying with a full reinstall: {}",
            e
        );
        remove_python_venv(&venv_path);
        populate_venv(
            &venv_path,
            &python_executable,
            &requirements_file_list,
            &constraint_file,
            &wheel_dir,
            options.pypi_mirror,
            true,
        )?;
    }
    info!("Python environment installed successfully");
    Ok(())
}

/// Runs the IDF tools Python installation script.
///
/// This function prepares the environment to run a Python installation script for
/// IDF tools by ensuring that the path is properly escaped based on the operating
/// system. It then executes the installation script followed by the Python environment
/// setup script.
///
/// # Parameters
///
/// - `idf_tools_path`: A string slice that represents the path to the IDF tools.
/// - `environment_variables`: A vector of tuples containing environment variable names
///   and their corresponding values, which will be passed to the installation scripts.
///
/// # Returns
///
/// This function returns a `Result<String, String>`. On success, it returns an `Ok`
/// containing the output of the Python environment setup script. On failure, it returns
/// an `Err` containing an error message.
///
/// # Example
///
/// ```rust
/// use idf_im_lib::python_utils::run_idf_tools_py;
/// let path = "path/to/idf_tools";
/// let env_vars = vec![("VAR_NAME".to_string(), "value".to_string())];
/// match run_idf_tools_py(path, &env_vars) {
///     Ok(output) => println!("Success: {}", output),
///     Err(e) => eprintln!("Error: {}", e),
/// }
/// ```
pub fn run_idf_tools_py(
    // todo: rewrite functionality to rust
    idf_tools_path: &str,
    environment_variables_install: &Vec<(String, String)>,
    environment_variables_python: &Vec<(String, String)>,
) -> Result<String, String> {
    run_idf_tools_py_with_features(
        idf_tools_path,
        environment_variables_install,
        environment_variables_python,
        &[],
    )
}

pub fn run_idf_tools_py_with_features(
    idf_tools_path: &str,
    _environment_variables_install: &Vec<(String, String)>,
    environment_variables_python: &Vec<(String, String)>,
    features: &[String],
) -> Result<String, String> {
    let escaped_path = if std::env::consts::OS == "windows" {
        replace_unescaped_spaces_win(idf_tools_path)
    } else {
        replace_unescaped_spaces_posix(idf_tools_path)
    };
    run_install_python_env_script_with_features(
        &escaped_path,
        environment_variables_python,
        features,
    )
}

fn run_install_python_env_script_with_features(
    idf_tools_path: &str,
    environment_variables: &Vec<(String, String)>,
    features: &[String],
) -> Result<String, String> {
    let mut args = "install-python-env".to_string();
    if !features.is_empty() {
        args = format!("{} --features {}", args, features.join(","));
    }
    let output = run_python_script_from_file(
        idf_tools_path,
        Some(&args),
        None,
        Some(environment_variables),
    );

    trace!("idf_tools.py install-python-env output:\n{:?}", output);

    output
}

/// A short-lived, single-shot HTTPS server used by the SSL sanity check.
///
/// It listens on `127.0.0.1:<random_port>`, serves exactly one request with a
/// `200 OK` response, then shuts down. Dropping the handle signals the worker
/// thread to exit and joins it.
struct HttpsTestServer {
    port: u16,
    cert_pem: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for HttpsTestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            // Give the thread a moment to notice the stop flag and exit.
            // We don't block forever here — worst case the OS reaps the
            // thread when the process exits.
            let _ = h.join();
        }
    }
}

/// Starts a local HTTPS server on `127.0.0.1` and returns a handle to it.
///
/// The server uses a freshly generated self-signed certificate (CN=localhost,
/// SAN includes 127.0.0.1). The certificate PEM is returned alongside the
/// bound port so the Python side can trust it explicitly. Returns `None` if
/// anything fails to initialise (cert generation, TLS config, socket bind).
///
/// The server is one-shot: it accepts a single client, answers with
/// `HTTP/1.0 200 OK` and the body `OK`, then exits. This is sufficient to
/// exercise Python's full TLS stack (context, trust store, handshake, HTTP
/// over TLS) without any network egress.
fn start_local_https_test_server() -> Option<HttpsTestServer> {
    use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use rustls::ServerConfig;

    // The ring provider is deprecated in rustls 0.23.48 because it lacks
    // post-quantum support. This is a loopback-only test server with a
    // self-signed cert, so PQ key exchange buys us nothing here.
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();

    // 1. Generate a self-signed cert good for localhost + 127.0.0.1.
    let cert =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .ok()?;
    let cert_pem = cert.cert.pem();
    let cert_der = cert.cert.der().to_vec();
    let key_der = cert.key_pair.serialize_der();

    // 2. Build a rustls server config backed by the cert above.
    let config = ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![CertificateDer::from(cert_der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_der)),
        )
        .ok()?;
    let config = Arc::new(config);

    // 3. Bind to an OS-assigned free port on the loopback interface.
    //    Port 0 is the standard "give me any free port" idiom and works
    //    identically on Linux, macOS, and Windows.
    let listener = TcpListener::bind("127.0.0.1:0").ok()?;
    let port = listener.local_addr().ok()?.port();

    // 4. Spawn the worker thread. It serves one client then exits, polling
    //    the stop flag every ~100 ms so a hung client can't pin the thread.
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = stop.clone();
    let config_clone = config.clone();
    let handle = thread::spawn(move || {
        if let Err(e) = listener.set_nonblocking(true) {
            warn!("local TLS test server: set_nonblocking failed: {e}");
            return;
        }

        loop {
            if stop_clone.load(Ordering::SeqCst) {
                break;
            }

            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_nonblocking(false);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

                    let mut conn = match rustls::ServerConnection::new(config_clone.clone()) {
                        Ok(c) => c,
                        Err(e) => {
                            warn!("rustls: failed to create server connection: {e}");
                            continue;
                        }
                    };
                    let mut tls = rustls::Stream::new(&mut conn, &mut stream);
                    // Drain whatever the client sent (we don't care about
                    // the request, just need to flush the handshake).
                    let mut buf = [0u8; 1024];
                    let _ = tls.read(&mut buf);
                    let body = b"OK";
                    let resp = format!(
                        "HTTP/1.0 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = tls.write_all(resp.as_bytes());
                    let _ = tls.write_all(body);
                    let _ = tls.flush();
                    // One-shot: we've served our single test client.
                    break;
                }
                Err(e) => {
                    let kind = e.kind();
                    if kind == std::io::ErrorKind::WouldBlock
                        || kind == std::io::ErrorKind::TimedOut
                    {
                        // No client yet — back off briefly and re-check
                        // the stop flag.
                        thread::sleep(Duration::from_millis(100));
                        continue;
                    }
                    // Interrupted or hard error — give up cleanly.
                    if kind == std::io::ErrorKind::Interrupted {
                        continue;
                    }
                    warn!("local TLS test server: accept failed: {e}");
                    break;
                }
            }
        }
    });

    Some(HttpsTestServer {
        port,
        cert_pem,
        stop,
        handle: Some(handle),
    })
}

/// Performs a series of sanity checks for the Python interpreter.
///
/// Runs six checks (version, pip, venv, standard library, ctypes, SSL/HTTPS)
/// and returns a [`GenericCheckResult`] for each. The library only reports raw
/// facts — translated display names and resolution hints are the consumer's
/// responsibility.
///
/// # Parameters
///
/// * `python` - Optional Python interpreter path. Defaults to `"python3"`.
///
/// # Returns
///
/// * `Vec<GenericCheckResult<SanityCheck>>` — one entry per check, in a fixed order.
pub fn python_sanity_check(
    python: Option<&str>,
    _offline: bool,
) -> Vec<GenericCheckResult<SanityCheck>> {
    let detected;
    let py = match python {
        Some(p) => p,
        None => {
            detected = detect_default_python().unwrap_or_else(|_| "python3".to_string());
            &detected
        }
    };
    let mut results = Vec::new();

    // ── 0. App Execution Alias check (Windows only) ──────────────────
    if std::env::consts::OS == "windows" {
        let alias_detected = crate::utils::is_app_execution_alias(Path::new(py));

        results.push(GenericCheckResult {
            check: SanityCheck::AppExecutionAlias,
            passed: !alias_detected,
            message: if alias_detected {
                "Python resolves to a Windows App Execution Alias (Microsoft Store stub)"
                    .to_string()
            } else {
                "No App Execution Alias conflict detected".to_string()
            },
        });

        if alias_detected {
            warn!("Python is an App Execution Alias — remaining checks will likely fail");
        }
    }

    // ── 1. Python version ────────────────────────────────────────────
    let version_result = check_python_version(py);

    // Early return if Python version check failed - other checks are meaningless
    if !version_result.passed {
        results.push(version_result);
        return results;
    }
    results.push(version_result);

    // ── 1b. Interpreter bitness (Windows only) ───────────────────────
    // 32-bit Linux builds are supported, and 32-bit Python is legitimate there.
    if std::env::consts::OS == "windows" {
        results.push(check_python_bitness(py));
    }

    // ── 2. pip ───────────────────────────────────────────────────────
    let pip_output = command_executor::execute_command_direct(py, &["-m", "pip", "--version"]);
    results.push(GenericCheckResult::from_command_output(
        SanityCheck::Pip,
        pip_output,
    ));

    // ── 3. venv ──────────────────────────────────────────────────────
    let venv_result = {
        match tempfile::TempDir::new() {
            Err(e) => GenericCheckResult {
                check: SanityCheck::Venv,
                passed: false,
                message: format!("Failed: could not create temp directory: {e}"),
            },
            Ok(tmp_dir) => {
                let venv_path = tmp_dir.path().join("probe");
                let venv_output = command_executor::execute_command_direct(
                    py,
                    &["-m", "venv", venv_path.to_str().unwrap()],
                );
                GenericCheckResult::from_command_output(SanityCheck::Venv, venv_output)
            }
        }
    };
    results.push(venv_result);

    // ── 4. Standard library ──────────────────────────────────────────
    let stdlib_output = command_executor::execute_command_direct(
        py,
        &[
            "-c",
            include_str!("../../python_scripts/sanity_check/import_standard_library.py"),
        ],
    );
    results.push(GenericCheckResult::from_command_output(
        SanityCheck::StdLib,
        stdlib_output,
    ));

    // ── 5. ctypes ────────────────────────────────────────────────────
    let ctypes_output = command_executor::execute_command_direct(
        py,
        &[
            "-c",
            include_str!("../../python_scripts/sanity_check/ctypes_check.py"),
        ],
    );
    results.push(GenericCheckResult::from_command_output(
        SanityCheck::Ctypes,
        ctypes_output,
    ));

    // ── 6. SSL/HTTPS (local-only) ───────────────────────────────────
    // We always run this check, in both online and offline mode, by
    // spinning up a tiny TLS server on 127.0.0.1 and asking Python to do a
    // full HTTPS round-trip against it. No network egress at all.
    let ssl_result = match start_local_https_test_server() {
        None => GenericCheckResult {
            check: SanityCheck::Ssl,
            passed: false,
            message: "Failed: could not start local TLS test server".to_string(),
        },
        Some(server) => {
            let port_str = server.port.to_string();
            // The cert PEM and port are handed to the Python child via env
            // vars, so it can build a trust store that explicitly trusts
            // our self-signed cert and connect to https://127.0.0.1:<port>/.
            let envs: Vec<(&str, &str)> = vec![
                ("EIM_HTTPS_TEST_PORT", port_str.as_str()),
                ("EIM_HTTPS_TEST_CERT", server.cert_pem.as_str()),
            ];
            let ssl_output = command_executor::execute_command_direct_with_env(
                py,
                &[
                    "-c",
                    include_str!("../../python_scripts/sanity_check/try_https.py"),
                ],
                envs,
            );
            // Dropping `server` here sets the stop flag and joins the thread.
            drop(server);
            GenericCheckResult::from_command_output(SanityCheck::Ssl, ssl_output)
        }
    };
    results.push(ssl_result);

    results
}

/// Checks that the interpreter has the same pointer width as this EIM build.
///
/// Only called on Windows: offline archives and Espressif's package index only
/// ship wheels for the 64-bit interpreter (`win_amd64`), so a 32-bit Python on
/// 64-bit Windows passes every other check and then fails in pip with an opaque
/// "conflicting dependencies" error.
fn check_python_bitness(py: &str) -> GenericCheckResult<SanityCheck> {
    let expected_bits = usize::BITS;
    let out = match command_executor::execute_command_direct(
        py,
        &["-c", "import struct; print(struct.calcsize('P') * 8)"],
    ) {
        Ok(out) if out.status.success() => out,
        Ok(out) => {
            return GenericCheckResult {
                check: SanityCheck::Architecture,
                passed: false,
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            }
        }
        Err(e) => {
            return GenericCheckResult {
                check: SanityCheck::Architecture,
                passed: false,
                message: e.to_string(),
            }
        }
    };
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match text.parse::<u32>() {
        Ok(bits) if bits == expected_bits => GenericCheckResult {
            check: SanityCheck::Architecture,
            passed: true,
            message: format!("{}-bit Python", bits),
        },
        Ok(bits) => GenericCheckResult {
            check: SanityCheck::Architecture,
            passed: false,
            message: format!(
                "{}-bit Python found, but {}-bit Python is required",
                bits, expected_bits
            ),
        },
        Err(_) => GenericCheckResult {
            check: SanityCheck::Architecture,
            passed: false,
            message: format!("Could not determine Python bitness: {}", text),
        },
    }
}

fn check_python_version(py: &str) -> GenericCheckResult<SanityCheck> {
    // 1. Run command - early return on failure
    let out = match command_executor::execute_command_direct(py, &["--version"]) {
        Ok(out) if out.status.success() => out,
        Ok(out) => {
            return GenericCheckResult {
                check: SanityCheck::PythonVersion,
                passed: false,
                message: String::from_utf8_lossy(&out.stderr).trim().to_string(),
            }
        }
        Err(e) => {
            return GenericCheckResult {
                check: SanityCheck::PythonVersion,
                passed: false,
                message: e.to_string(),
            }
        }
    };

    // 2. Parse version - early return on failure
    let version_str = String::from_utf8_lossy(&out.stdout)
        .trim()
        .replace("Python ", "");
    let version = match Version::parse(&version_str) {
        Ok(v) => v,
        Err(_) => {
            return GenericCheckResult {
                check: SanityCheck::PythonVersion,
                passed: false,
                message: format!("Failed to parse Python version: {}", version_str),
            }
        }
    };

    // 3. Check version requirement
    let (req, required_str) = (
        VersionReq::parse(">=3.10.0, <3.16.0").unwrap(),
        ">=3.10.0, <3.16.0",
    );

    if req.matches(&version) {
        GenericCheckResult {
            check: SanityCheck::PythonVersion,
            passed: true,
            message: format!("Python {}", version),
        }
    } else {
        GenericCheckResult {
            check: SanityCheck::PythonVersion,
            passed: false,
            message: format!(
                "Python {} is not supported (required: {})",
                version, required_str
            ),
        }
    }
}

/// Returns every real (non-alias) executable for `name` on the system PATH, in PATH order.
///
/// On Windows, runs `where.exe` and skips any App Execution Alias stubs.
/// On other platforms, always returns an empty list (aliases don't exist there).
pub fn where_all_non_alias(name: &str) -> Vec<PathBuf> {
    match std::env::consts::OS {
        "windows" => {
            let output = match command_executor::execute_command_direct("where", &[name]) {
                Ok(o) if o.status.success() => o,
                _ => return Vec::new(),
            };
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mut found = Vec::new();
            for line in stdout.lines() {
                let candidate = PathBuf::from(line.trim());
                if !candidate.exists() {
                    continue;
                }
                if crate::utils::is_app_execution_alias(&candidate) {
                    info!("Skipping App Execution Alias: {}", candidate.display());
                    continue;
                }
                found.push(candidate);
            }
            found
        }
        _ => Vec::new(),
    }
}

/// Returns the first real (non-alias) executable for `name` on the system PATH.
///
/// See [`where_all_non_alias`].
pub fn where_non_alias(name: &str) -> Option<PathBuf> {
    where_all_non_alias(name).into_iter().next()
}

/// Value of `python_executable` that selects automatic interpreter detection.
pub const PYTHON_EXECUTABLE_AUTO: &str = "auto";

/// Returns the interpreter that the user selected, or `None` for automatic detection.
///
/// `None`, an empty value and [`PYTHON_EXECUTABLE_AUTO`] all select automatic detection.
pub fn selected_python_executable(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.trim().is_empty() && *v != PYTHON_EXECUTABLE_AUTO)
}

/// Why a `--python-executable` value was rejected before any check ran.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PythonExecutableError {
    NotFound(String),
    NotAFile(String),
    InvalidPath(String),
}

impl std::fmt::Display for PythonExecutableError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "Python interpreter not found: {p}"),
            Self::NotAFile(p) => write!(f, "Python interpreter path is not a file: {p}"),
            Self::InvalidPath(e) => write!(f, "Invalid Python interpreter path: {e}"),
        }
    }
}

/// Returns `path` as an absolute path if it names an existing file.
///
/// Symlinks are kept: a Homebrew `bin/python3.12` link must keep working after
/// Homebrew replaces the versioned keg it points to.
pub fn validate_python_executable_path(path: &str) -> Result<String, PythonExecutableError> {
    let absolute = crate::to_absolute_path(path)
        .map_err(|e| PythonExecutableError::InvalidPath(e.to_string()))?;
    let candidate = Path::new(&absolute);
    if !candidate.exists() {
        return Err(PythonExecutableError::NotFound(absolute));
    }
    if !candidate.is_file() {
        return Err(PythonExecutableError::NotAFile(absolute));
    }
    Ok(absolute)
}

/// Detects the best available Python 3 interpreter on the system.
///
/// Search order:
/// - **macOS**: bare `python3` on PATH, then `bin/python3` and every versioned keg
///   (e.g. `/opt/homebrew/opt/python3@3.13`) under the Homebrew prefixes, MacPorts,
///   and the system interpreter. Absolute paths are searched explicitly
///   because a GUI launched from a sandboxed environment does not inherit
///   `.zshrc`/`.bashrc` PATH entries.
/// - **Linux/other Unix**: `python3` first, then `python`.
/// - **Windows**: Generic names on PATH while skipping App Execution Aliases.
///
/// Every candidate must pass [`check_python_version`]; failing candidates are
/// skipped and the next one is tried.
///
/// Returns the command/path string for the first working Python 3 it finds.
pub fn detect_default_python() -> Result<String> {
    let candidates: Vec<String> = match std::env::consts::OS {
        "windows" => {
            // Examine every PATH match, not just the first per name: an unusable
            // (e.g. 32-bit) install earlier on PATH must not hide a usable one.
            let mut c: Vec<String> = Vec::new();
            for name in ["python3", "python", "python3.exe", "python.exe"] {
                for p in where_all_non_alias(name) {
                    let p = p.to_string_lossy().into_owned();
                    if !c.contains(&p) {
                        c.push(p);
                    }
                }
            }
            c
        }
        "macos" => {
            let homebrew_prefixes = ["/opt/homebrew", "/usr/local"];
            let mut c = vec!["python3".to_string()]; // PATH first
            c.extend(homebrew_prefixes.iter().map(|p| format!("{p}/bin/python3")));
            for prefix in homebrew_prefixes {
                let mut kegs =
                    find_directories_by_partial_name(&Path::new(prefix).join("opt"), "python");
                kegs.sort_by(|a, b| b.cmp(a)); // newest version first
                c.extend(kegs.into_iter().map(|keg| format!("{keg}/bin/python3")));
            }
            c.extend(["/opt/local/bin/python3", "/usr/bin/python3"].map(String::from));
            c.retain(|p| p == "python3" || Path::new(p).exists());
            c
        }
        _ => vec!["python3".to_string(), "python".to_string()],
    };

    candidates
        .into_iter()
        .find(|cand| {
            check_python_version(cand).passed
                // Windows wheels are 64-bit only, so a 32-bit Python is not usable
                // and must not shadow (or suppress the install of) a 64-bit one.
                && (std::env::consts::OS != "windows" || check_python_bitness(cand).passed)
        })
        .inspect(|cand| info!("Found working Python 3: {}", cand))
        .ok_or_else(|| anyhow!("No working Python 3 found"))
}

/// Returns `true` if `cmd` is a real, working Python 3.x interpreter.
///
/// Checks three things:
/// 1. `cmd --version` succeeds and reports a `3.x` major version.
/// 2. The output does not contain "Microsoft Store" (Windows ships a stub
///    `python3.exe` that prints a version-like banner but just opens the Store).
/// 3. A trivial script can actually execute, catching broken pyenv/asdf shims
///    or other non-functional wrappers.
fn is_python3(cmd: &str) -> bool {
    // 1. Version check
    let version_output = match command_executor::execute_command_direct(cmd, &["--version"]) {
        Ok(out) => {
            let stdout = String::from_utf8_lossy(&out.stdout).to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).to_string();
            // Some builds print to stderr instead of stdout
            if stdout.contains("Python") {
                stdout
            } else {
                stderr
            }
        }
        Err(_) => return false,
    };

    // 2. Must be Python 3.x
    let is_v3 = version_output
        .split_whitespace()
        .nth(1)
        .and_then(|v| v.split('.').next())
        .map(|major| major == "3")
        .unwrap_or(false);

    if !is_v3 {
        return false;
    }

    // 3. Reject the Microsoft Store stub
    if version_output.contains("Microsoft Store") {
        debug!("{} appears to be a Microsoft Store stub, skipping", cmd);
        return false;
    }

    // 4. Can it actually run a trivial script?
    match command_executor::execute_command_direct(cmd, &["-c", "import sys; sys.exit(0)"]) {
        Ok(out) => out.status.success(),
        Err(_) => false,
    }
}

#[cfg(feature = "userustpython")]
pub fn run_python_script_with_rustpython(script: &str) -> String {
    vm::Interpreter::without_stdlib(Default::default()).enter(|vm| {
        let scope = vm.new_scope_with_builtins();
        let code_object = vm
            .compile(script, vm::compiler::Mode::Exec, "<embedded>".to_owned())
            .map_err(|err| format!("error: {:?}", err))
            .unwrap();
        let output = vm.run_code_obj(code_object, scope).unwrap();
        format!("output: {:?}", output)
        // Ok(output)
    });
    "".to_string()
}

#[cfg(feature = "userustpython")]
pub fn py_main_idf(interp: &Interpreter) -> vm::PyResult<PyStrRef> {
    interp.enter(|vm| {
        // Add local library path
        vm.insert_sys_path(vm.new_pyobj("examples"))
            .expect("add examples to sys.path failed, why?");

        // select the idf_tools module
        let module = vm.import("idf_tools", 0)?;
        // running straight the action_install
        let name_func = module.get_attr("action_install", vm)?;
        // we will get the params from the user in the future
        let quiet = vm.ctx.false_value.clone();
        let non_interactive = vm.ctx.new_bool(false);
        let tools_json = vm.ctx.new_str("./examples/tools.json");
        let idf_path = vm.ctx.none();
        let tools = vm.ctx.new_list(vec![vm.ctx.new_str("all").into()]);
        let targets = vm.ctx.new_str("all");

        let pos_args: PosArgs = PosArgs::new(vec![
            quiet.into(),
            non_interactive.into(),
            tools_json.into(),
            idf_path,
            tools.into(),
            targets.into(),
        ]);

        let result = name_func.call(pos_args, vm)?;
        let result_str = result.str(vm)?;
        let result_pystrref: PyStrRef = result_str;
        // let result: PyStrRef = result.get_attr("name", vm)?.try_into_value(vm)?;
        vm::PyResult::Ok(result_pystrref)
    })
}

#[cfg(feature = "userustpython")]
// in the future we will accept params what to actually install ;-)
pub fn run_idf_tools() -> ExitCode {
    let mut settings = vm::Settings::default();
    settings.path_list.push("Lib".to_owned()); // addng folder lib in current directory
    if let Ok(path) = env::var("RUSTPYTHONPATH") {
        settings
            .path_list
            .extend(path.split(':').map(|s| s.to_owned()));
    }
    let interp = vm::Interpreter::with_init(settings, |vm| {
        vm.add_native_modules(rustpython_stdlib::get_module_inits());
    });

    let result = py_main_idf(&interp);
    let result = result.map(|result| {
        println!("name: {result}");
    });
    ExitCode::from(interp.run(|_vm| result))
}

#[cfg(test)]
mod python_executable_tests {
    use super::*;

    #[test]
    fn auto_none_and_empty_select_detection() {
        assert_eq!(selected_python_executable(None), None);
        assert_eq!(selected_python_executable(Some("")), None);
        assert_eq!(selected_python_executable(Some("  ")), None);
        assert_eq!(
            selected_python_executable(Some(PYTHON_EXECUTABLE_AUTO)),
            None
        );
    }

    #[test]
    fn a_path_is_selected() {
        assert_eq!(
            selected_python_executable(Some("/usr/bin/python3.12")),
            Some("/usr/bin/python3.12")
        );
        assert_eq!(selected_python_executable(Some("./auto")), Some("./auto"));
    }

    #[test]
    fn existing_file_is_accepted_and_made_absolute() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("python3");
        std::fs::write(&file, "").unwrap();
        let absolute = validate_python_executable_path(file.to_str().unwrap()).unwrap();
        assert!(Path::new(&absolute).is_absolute());
        assert!(absolute.ends_with("python3"));
    }

    #[test]
    fn missing_file_is_rejected() {
        let dir = tempfile::TempDir::new().unwrap();
        let missing = dir.path().join("no-python");
        assert!(matches!(
            validate_python_executable_path(missing.to_str().unwrap()),
            Err(PythonExecutableError::NotFound(_))
        ));
    }

    #[test]
    fn directory_is_rejected() {
        let dir = tempfile::TempDir::new().unwrap();
        assert!(matches!(
            validate_python_executable_path(dir.path().to_str().unwrap()),
            Err(PythonExecutableError::NotAFile(_))
        ));
    }

    #[test]
    fn selected_interpreter_that_does_not_run_is_an_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let fake = dir.path().join("python3");
        std::fs::write(&fake, "").unwrap();
        let err = resolve_venv_python(dir.path(), Some(fake.to_str().unwrap())).unwrap_err();
        assert!(err.contains("--python-executable auto"));
    }

    #[test]
    fn venv_is_kept_when_the_target_interpreter_does_not_run() {
        let dir = tempfile::TempDir::new().unwrap();
        let venv = dir.path().join("venv");
        std::fs::create_dir_all(&venv).unwrap();
        let fake = dir.path().join("python3");
        std::fs::write(&fake, "").unwrap();
        remove_venv_if_interpreter_changed(&venv, &venv.join("python"), fake.to_str().unwrap());
        assert!(venv.exists());
    }

    #[test]
    fn venv_with_a_broken_interpreter_is_removed() {
        let Ok(python) = detect_default_python() else {
            return;
        };
        let dir = tempfile::TempDir::new().unwrap();
        let venv = dir.path().join("venv");
        std::fs::create_dir_all(&venv).unwrap();
        remove_venv_if_interpreter_changed(&venv, &venv.join("no-python"), &python);
        assert!(!venv.exists());
    }
}
