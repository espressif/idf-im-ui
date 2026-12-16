use clap::builder::styling::{AnsiColor, Color, Style, Styles};
use clap::{value_parser, ColorChoice, Parser, Subcommand};
use clap_complete::aot::Shell;
use idf_im_lib::to_absolute_path;
use std::path::PathBuf;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn custom_styles() -> Styles {
    Styles::styled()
        .header(
            Style::new()
                .bold()
                .underline()
                .fg_color(Some(Color::Ansi(AnsiColor::Green))),
        )
        .usage(
            Style::new()
                .bold()
                .fg_color(Some(Color::Ansi(AnsiColor::Green))),
        )
        .literal(Style::new().fg_color(Some(Color::Ansi(AnsiColor::Cyan))))
        .placeholder(Style::new().fg_color(Some(Color::Ansi(AnsiColor::Blue))))
}

#[derive(Parser, Debug, Clone)]
#[command(
    author,
    version = VERSION,
    about = "ESP-IDF Installation Manager",
    long_about = "All you need to manage your ESP-IDF installations",
    color = ColorChoice::Always,
    styles = custom_styles()
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Commands>,

    #[arg(short, long, help = "Set the language for the wizard (en, cn)")]
    pub locale: Option<String>,

    #[arg(
        short,
        long,
        action = clap::ArgAction::Count,
        global = true,
        help = "Increase verbosity level (can be used multiple times)"
    )]
    pub verbose: u8,

    #[arg(
        long,
        help = "File in which logs will be stored (default: <data dir>/eim/logs/eim.log, or eim.log when the data directory is unavailable)"
    )]
    pub log_file: Option<String>,

    #[arg(
        long,
        help = "If set to true, the installer will not send any usage data. Default is false.",
        default_value_t = false,
        global = true,
        action = clap::ArgAction::Set
    )]
    pub do_not_track: bool,

    #[arg(
        long,
        global = true,
        help = "Path to directory for eim_idf.json. During install, the configuration file is saved here. For version management commands (list, select, rename, remove, etc.), it specifies where to read the file. Defaults to ~/.espressif/tools on POSIX, C:\\Espressif\\tools on Windows."
    )]
    pub esp_idf_json_path: Option<String>,
}

// todo: add fix command which will reinstall using the existing IDF repository
#[derive(Subcommand, Debug, Clone)]
pub enum Commands {
    /// Install ESP-IDF versions
    Install(InstallArgs),

    /// List installed ESP-IDF versions
    List,

    /// List tools declared in an installed ESP-IDF's tools.json, with on-disk status
    ListTools {
        #[arg(help = "ID, name or path of the IDF installation")]
        identifier: Option<String>,
        #[arg(
            long,
            help = "Show only tools whose installed version is older than the latest available in tools.json"
        )]
        outdated: bool,
    },

    /// List features declared in an installed ESP-IDF's requirements.json, with install status
    ListFeatures {
        #[arg(help = "ID, name or path of the IDF installation")]
        identifier: Option<String>,
    },

    /// Select an ESP-IDF version as active
    Select {
        #[arg(help = "Version to select as active")]
        version: Option<String>,
    },

    /// Discover available ESP-IDF versions (not implemented yet)
    Discover,

    /// Remove specific ESP-IDF version
    Remove {
        #[arg(help = "Version to remove")]
        version: Option<String>,
    },

    /// Rename specific ESP-IDF version
    Rename {
        #[arg(help = "Version to rename")]
        version: Option<String>,
        new_name: Option<String>,
    },

    /// Run command in the context of a specific ESP-IDF version
    Run {
        #[arg(help = "Command to run")]
        command: String,
        #[arg(help = "ID, name or version of idf to run")]
        idf: Option<String>,
    },

    /// Start an interactive shell with the environment of a specific ESP-IDF version activated
    Shell {
        #[arg(help = "ID, name or version of idf to activate")]
        idf: Option<String>,
    },

    /// Import existing ESP-IDF installation using tools_set_config.json
    Import {
        #[arg(help = "Import using existing config file")]
        path: Option<String>,
    },

    /// Purge all ESP-IDF installations
    Purge,

    /// Run the ESP-IDF Installer Wizard
    Wizard(InstallArgs),

    /// Run the ESP-IDF Installer GUI with arguments passed through command line
    #[cfg(feature = "gui")]
    Gui(InstallArgs),

    /// Fix the ESP-IDF installation by reinstalling the tools and dependencies
    Fix {
        #[command(flatten)]
        install_args: InstallArgs,
    },

    /// Install drivers for ESP-IDF. This is only available on Windows platforms.
    InstallDrivers,

    /// Generate shell completion script to stdout
    Completions {
        #[arg(help = "Shell for which to generate completion.", value_parser = value_parser!(Shell))]
        shell: Shell,
    },

    /// Print help in JSON format for machine reading
    HelpJson,
}

#[derive(Parser, Debug, Clone, Default)]
pub struct InstallArgs {
    #[arg(
        short,
        long,
        help = "Base Path to which all the files and folder will be installed. For the `fix` command, this is the path of the existing installation to fix.",
        value_parser = |s: &str| -> Result<String, String> {
            to_absolute_path(s).map_err(|e| e.to_string())
        }
    )]
    pub path: Option<String>,

    #[arg(short, long, value_name = "FILE")]
    pub config: Option<PathBuf>,

    #[arg(
        short,
        long,
        help = "You can provide multiple targets separated by comma"
    )]
    target: Option<String>,

    #[arg(
        short,
        long,
        help = "you can provide multiple versions of ESP-IDF separated by comma, you can also specify exact commit hash"
    )]
    pub idf_versions: Option<String>,

    #[arg(long)]
    pub tool_download_folder_name: Option<String>,

    #[arg(long)]
    pub tool_install_folder_name: Option<String>,

    #[arg(
        long,
        help = "Path to tools.json file relative from ESP-IDF installation folder"
    )]
    pub tools_json_file: Option<String>,

    #[arg(short, long)]
    pub non_interactive: Option<bool>,

    #[arg(
        short,
        long,
        help = "URL for tools download mirror to be used instead of github.com"
    )]
    pub mirror: Option<String>,

    #[arg(
        long,
        help = "URL for ESP-IDF download mirror to be used instead of github.com"
    )]
    pub idf_mirror: Option<String>,

    #[arg(
        long,
        help = "URL for PyPI mirror to be used instead of https://pypi.org/simple"
    )]
    pub pypi_mirror: Option<String>,

    #[arg(
        short,
        long,
        action = clap::ArgAction::Count,
        help = "Increase verbosity level (can be used multiple times)"
    )]
    pub verbose: u8,

    #[arg(short, long, help = "Set the language for the wizard (en, cn)")]
    pub locale: Option<String>,

    #[arg(
        long,
        help = "File in which logs will be stored (default: <data dir>/eim/logs/eim.log, or eim.log when the data directory is unavailable)"
    )]
    pub log_file: Option<String>,

    #[arg(
        short,
        long,
        help = "Should the installer recurse into submodules of the ESP-IDF repository (default true) "
    )]
    pub recurse_submodules: Option<bool>,

    #[arg(
        short = 'a',
        long,
        help = "Should the installer attempt to install all missing prerequisites (default false). This flag only affects Windows platforms as we do not offer prerequisites for other platforms. "
    )]
    pub install_all_prerequisites: Option<bool>,

    #[arg(
        long,
        help = "if set, the installer will as it's very last move save the configuration to the specified file path. This file can than be used to repeat the installation with the same settings."
    )]
    pub config_file_save_path: Option<String>,

    #[arg(
        long,
        help = "Comma separated list of additional IDF features (ci, docs, pytests, etc.) to be installed with ESP-IDF."
    )]
    pub idf_features: Option<String>,

    #[arg(
        long,
        help = "Comma separated list of tools to be installed with ESP-IDF."
    )]
    pub idf_tools: Option<String>,

    #[arg(
        long,
        help = "Repo stub to be used in case you want to use a custom repository. This is the 'espressif/esp-idf' part of the repository URL."
    )]
    pub repo_stub: Option<String>,

    #[arg(
        long,
        help = "Skip prerequisites check. This is useful if you are sure that all prerequisites are already installed and you want to skip the check. This is not recommended unless you know what you are doing, as it can result in a non-functional installation. Use at your own risk."
    )]
    pub skip_prerequisites_check: Option<bool>,

    #[arg(
        long,
        help = "Version name to be used for the installation. If not provided, the version will be derived from the ESP-IDF repository tag or commit hash."
    )]
    pub version_name: Option<String>,

    #[arg(
        long,
        help = "If set to true, the installer will remove temporary files after installation. Default is false."
    )]
    pub cleanup: Option<bool>,

    #[arg(
        long,
        help = "If set to true, the installer will skip component managers components download. Default is false on install true on fix."
    )]
    pub skip_components_download: Option<bool>,

    #[arg(
        long,
        help = "Folder name to be used for the python environments. If not provided, it will default to `python`."
    )]
    pub python_env_folder_name: Option<String>,

    #[arg(
        long,
        help = "Path to a local archive for offline installation. This is useful if you have already downloaded the ESP-IDF zst archive and want to use it for installation without downloading it again."
    )]
    pub use_local_archive: Option<PathBuf>, // Path to a local archive for offline installation

    #[arg(
        long,
        help = "Optional override for activation script path. This allows specifying a custom path for the activation script to be saved to instead of the default one."
    )]
    pub activation_script_path_override: Option<String>, // Optional override for activation script path

    #[arg(
        long,
        help = "Optional override for Python version to install when installing prerequisites. This allows specifying a custom Python version instead of the default one. the accepted format is without dots like 'python313' for Python 3.13",
        value_parser = is_valid_python_version
    )]
    pub python_version_override: Option<String>, // Optional override for Python version to install when installing prerequisites

    #[arg(
        long,
        help = "Whether to create a .bat activation script on Windows. This is useful for users who want to activate the ESP-IDF environment using a batch file instead of PowerShell. Default is false. This is for legacy compatibility reasons as the default activation method on Windows is now PowerShell script."
    )]
    pub create_bat_activation_script: Option<bool>, // Whether to create a .bat activation script on Windows

    #[arg(
        long,
        help = "Whether to run pip with --upgrade when installing into an existing Python environment. Default is true. Set to false to only install missing or unsatisfied packages, which is much faster (useful e.g. when bisecting)."
    )]
    pub force_python_env_upgrade: Option<bool>,

    #[arg(
        long,
        value_name = "PATH",
        help = "Path to the Python interpreter that EIM uses to create the ESP-IDF virtual environment, instead of the Python that EIM finds automatically. EIM runs the Python sanity check on this interpreter only and stops if a check fails. The path is stored with the installation, so `eim fix` uses it again. Pass `auto` to go back to automatic detection.",
        value_parser = parse_python_executable
    )]
    pub python_executable: Option<String>,
}

impl IntoIterator for InstallArgs {
    type Item = (String, Option<config::Value>);
    type IntoIter = std::vec::IntoIter<Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        vec![
            ("path".to_string(), self.path.map(Into::into)),
            (
                "config".to_string(),
                self.config.map(|p| p.to_str().unwrap().into()),
            ),
            (
                "non_interactive".to_string(),
                self.non_interactive.map(Into::into),
            ),
            (
                "target".to_string(),
                self.target.map(|s| {
                    if !s.is_empty() {
                        s.split(',').collect::<Vec<&str>>().into()
                    } else {
                        s.into()
                    }
                }),
            ),
            (
                "idf_versions".to_string(),
                self.idf_versions.map(|s| {
                    if !s.is_empty() {
                        s.split(',').collect::<Vec<&str>>().into()
                    } else {
                        s.into()
                    }
                }),
            ),
            (
                "tool_download_folder_name".to_string(),
                self.tool_download_folder_name.map(Into::into),
            ),
            (
                "tool_install_folder_name".to_string(),
                self.tool_install_folder_name.map(Into::into),
            ),
            (
                "tools_json_file".to_string(),
                self.tools_json_file.map(Into::into),
            ),
            ("mirror".to_string(), self.mirror.map(Into::into)),
            ("idf_mirror".to_string(), self.idf_mirror.map(Into::into)),
            ("pypi_mirror".to_string(), self.pypi_mirror.map(Into::into)),
            (
                "recurse_submodules".to_string(),
                self.recurse_submodules.map(Into::into),
            ),
            (
                "install_all_prerequisites".to_string(),
                self.install_all_prerequisites.map(Into::into),
            ),
            (
                "config_file_save_path".to_string(),
                self.config_file_save_path.map(Into::into),
            ),
            (
                "idf_features".to_string(),
                self.idf_features
                    .map(|s| s.split(',').collect::<Vec<&str>>().into()),
            ),
            (
                "idf_tools".to_string(),
                self.idf_tools
                    .map(|s| s.split(',').collect::<Vec<&str>>().into()),
            ),
            ("repo_stub".to_string(), self.repo_stub.map(Into::into)),
            (
                "skip_prerequisites_check".to_string(),
                self.skip_prerequisites_check.map(Into::into),
            ),
            (
                "version_name".to_string(),
                self.version_name.map(Into::into),
            ),
            ("cleanup".to_string(), self.cleanup.map(Into::into)),
            (
                "skip_components_download".to_string(),
                self.skip_components_download.map(Into::into),
            ),
            (
                "python_env_folder_name".to_string(),
                self.python_env_folder_name.map(Into::into),
            ),
            (
                "use_local_archive".to_string(),
                self.use_local_archive.map(|p| p.to_str().unwrap().into()),
            ),
            (
                "activation_script_path_override".to_string(),
                self.activation_script_path_override.map(Into::into),
            ),
            (
                "python_version_override".to_string(),
                self.python_version_override.map(Into::into),
            ),
            (
                "create_bat_activation_script".to_string(),
                self.create_bat_activation_script.map(Into::into),
            ),
            (
                "force_python_env_upgrade".to_string(),
                self.force_python_env_upgrade.map(Into::into),
            ),
            (
                "python_executable".to_string(),
                self.python_executable.map(Into::into),
            ),
        ]
        .into_iter()
    }
}

fn is_valid_python_version(s: &str) -> Result<String, String> {
    if s.len() > 6 && s.starts_with("python") && s[6..].chars().all(char::is_numeric) {
        Ok(s.to_string())
    } else {
        Err(format!(
            "Invalid Python version format: '{}'. Expected format is like 'python313'.",
            s
        ))
    }
}

fn parse_python_executable(s: &str) -> Result<String, String> {
    if s == idf_im_lib::python_utils::PYTHON_EXECUTABLE_AUTO {
        return Ok(s.to_string());
    }
    idf_im_lib::python_utils::validate_python_executable_path(s).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_is_accepted() {
        assert_eq!(parse_python_executable("auto").unwrap(), "auto");
    }

    #[test]
    fn missing_path_is_rejected() {
        assert!(parse_python_executable("/no/such/python3").is_err());
    }

    #[test]
    fn flag_reaches_settings_iterator() {
        let dir = tempfile::TempDir::new().unwrap();
        let file = dir.path().join("python3");
        std::fs::write(&file, "").unwrap();
        let cli = Cli::try_parse_from([
            "eim",
            "install",
            "--python-executable",
            file.to_str().unwrap(),
        ])
        .unwrap();
        let Some(Commands::Install(args)) = cli.command else {
            panic!("not install")
        };
        let value = args
            .into_iter()
            .find(|(k, _)| k == "python_executable")
            .and_then(|(_, v)| v)
            .unwrap();
        assert!(value.to_string().ends_with("python3"));
    }
}
