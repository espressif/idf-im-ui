# GUI Configuration

The graphical interface of the ESP-IDF Installation Manager offers several ways to begin and configure an installation directly from the main welcome screen. You can choose a streamlined process, a detailed wizard, or use a pre-existing configuration file.

## Installation Options

![Installation methods](./screenshots/installation_methods.png)

From the initial screen, you have the following choices to begin a new installation:

  * **Simplified Installation**: A streamlined process with default settings, ideal for most users who want to quickly get started.
  * **Expert Installation**: A wizard that provides full control over the installation process, recommended for users who need specific configurations.
  * **Load Configuration**: A button that allows you to load a configuration file from your computer to automate the setup process.
  * **Offline Installation**: If an offline installer archive (`.zst` file) is detected in the same folder as the installer, this option becomes available to perform the installation without an internet connection.

## Privacy Settings

On the welcome screen, you will find a checkbox to control usage data tracking. By default, the installer collects anonymous data to help us improve the product. If you wish to disable this, simply uncheck the box. For more details on what data is collected, please see the [Privacy and Data Collection section in General Information](./general_info.md#privacy-and-data-collection).

## Simplified Installation

The simplified installation uses default settings optimized for most users. While it requires minimal configuration, you can still:

  * Load a configuration file by dragging and dropping it onto the installer's welcome screen.
  * Monitor installation progress through a progress bar and a detailed log window.
  * Save your configuration after installation for future use.

## Expert Installation

The expert installation is a wizard that guides you through the process step by step, allowing you to fine-tune the settings as needed. The wizard sections include:

### Python Interpreter

On the Prerequisites Check step, the **Use a specific Python interpreter (advanced)** section selects the Python that creates the ESP-IDF environment. Type or browse to the Python executable, then click **Verify** to run the Python sanity check on it. This is equivalent to the CLI's `--python-executable` flag and the `python_executable` setting in the configuration file. `eim gui --python-executable <path>` fills in the section. Simplified installation and offline installation ignore this setting and use automatic detection.

### Target Selection

Choose which Espressif chips you want to develop for. The default "all" option can be deselected to choose specific targets.

### IDF Version

Select from a list of supported ESP-IDF versions. While multiple versions can be installed, it is recommended to use the latest supported version.

### Download Mirrors

Choose mirrors for downloading ESP-IDF and tools. For users in mainland China, non-GitHub mirrors are recommended.

### Tools Selection

Select which development tools to install for each ESP-IDF version. The installer will fetch the available tools for your platform and IDF version, categorizing them as:

- **Required Tools**: Pre-selected and cannot be deselected. These are essential for ESP-IDF to function properly.
- **Optional Tools**: You can choose which optional tools to install based on your development needs.

The clang tool is automatically marked as required to ensure IDE compatibility. Tools already present on your system will be reused.

### Installation Path

Specify where ESP-IDF should be installed. The default path is `C:\esp` on Windows and `~/.espressif` on POSIX systems.

> **Important:** If you select a path that already contains an existing ESP-IDF Git repository, the installer will use that repository directly and will not rewrite its contents.

The same step also exposes two **advanced / optional** settings that mirror long-standing CLI flags:

  * **Delete temporary installation files after the install completes** — Removes the downloaded tool archives once the installation finishes. Equivalent to the CLI's `--cleanup` flag. Recommended for Docker images, CI runners, and other single-use environments; leave it off if you plan to add more ESP-IDF versions later, since those will have to be re-downloaded.
  * **Use custom tool download / install folder locations (advanced)** — Off by default. When enabled, two extra fields let you rename the **Tool download folder** (default `dist`) and the **Tool install folder** (default `tools`). The folders are created under the chosen installation path. The installer warns that moving the tool folders away from the defaults prevents it from deduplicating tools across ESP-IDF versions, so installing multiple versions will use significantly more disk space and download time. These fields correspond to the `tool_download_folder_name` and `tool_install_folder_name` settings in the configuration file.

## Configuration Files

The ESP-IDF Installation Manager supports using configuration files to specify installation settings. This is particularly useful for:

  * Replicating the same setup on different machines.
  * Sharing configurations with team members.
  * Automated deployments.

### Loading a Configuration File

You can load a configuration file in two ways:

  * **Using the GUI**: On the main installer screen, click the **Load Configuration** button to open a file explorer and select your `.toml` file.
  * **Using the CLI**: With the command line, you can specify a configuration file using the `--config` argument.

### Configuration File Format

The installer uses the TOML format for configuration files. Every line is optional; you only need to include the parameters you want to configure.

Here is an example of a comprehensive configuration file:

```toml
eim_config.toml
path = "/Users/testusername/.espressif"
idf_path = "/Users/testusername/.espressif/v5.5/esp-idf"
esp_idf_json_path = "/Users/testusername/.espressif/tools"
tool_download_folder_name = "/Users/testusername/.espressif/dist"
tool_install_folder_name = "/Users/testusername/.espressif/tools"
python_env_folder_name = "python_env"
target = ["all"]
idf_versions = ["v5.5"]
tools_json_file = "tools/tools.json"
config_file_save_path = "eim_config.toml"
non_interactive = true
wizard_all_questions = false
mirror = "https://github.com"
idf_mirror = "https://github.com"
recurse_submodules = true
install_all_prerequisites = true
skip_prerequisites_check = false
python_executable = "/opt/homebrew/bin/python3.12"
```

`python_executable` selects the Python interpreter that creates the ESP-IDF environment. Remove the key, or set it to `"auto"`, to use automatic detection.
