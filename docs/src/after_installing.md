# After Installing

## Windows

On Windows, the installer creates a desktop icon labeled **IDF\_PowerShell**. Clicking this icon will launch PowerShell with the environment set up, allowing you to start using ESP-IDF immediately. If you've installed multiple versions, you will have multiple icons, one for each version.

The suggested directory for your projects is a `projects` directory next to your installed versions. With the default install path, this is `C:\esp\projects`. To create it and go to it, run the following in the PowerShell window. If you chose a different install path, replace `C:\esp` with it, and write any single quote in the path twice. If you installed from an existing ESP-IDF repository, use a directory outside of that repository.

```powershell
mkdir -Force 'C:\esp\projects'
cd -LiteralPath 'C:\esp\projects'
```

Do not keep projects inside the `esp-idf` directory of an installed version, because [removing that version](./version_management.md#what-removing-a-version-deletes) deletes them.

## macOS & Linux

In the installation directory you selected, there will be activation scripts for both **Bash** and **Fish** shells:

- **Bash**: `activate_idf_{version}.sh` - works in Sh, Bash, Dash and Zsh
- **Fish**: `activate_idf_{version}.fish` - for Fish shell users

If you've installed multiple versions of ESP-IDF, there will be separate scripts for each version.

> **Note**
> The script must be sourced and not executed\!

## Component Mirror Sync on Activation

Every time you activate an ESP-IDF environment, whether by sourcing the activation script, clicking the **IDF\_PowerShell** desktop icon, or calling the CMD profile, the script starts the following command in the background as its last step:

```bash
compote registry sync --resolution=latest --recursive --project-dir "$IDF_PATH" "$IDF_TOOLS_PATH"
```

This keeps the local component mirror (the one `IDF_COMPONENT_LOCAL_STORAGE_URL` points to, which is `IDF_TOOLS_PATH`) up to date with the ESP Component Registry, so `idf.py` can resolve components from local storage instead of downloading them on every build. The command uses the ESP-IDF tree in `IDF_PATH` as the project to resolve dependencies for. It pulls in the latest matching versions (`--resolution=latest`) along with their transitive dependencies (`--recursive`).

The sync never blocks or bothers you:

- It runs in the background, so your shell is ready right away.
- All of its output is discarded, and you get no job notices.
- If it fails (for example, you're offline or the registry can't be reached), the failure is ignored and the environment works as usual with the mirror's current contents.
- If `compote` isn't on `PATH` after the Python environment is activated, the step is skipped.

The installer runs a similar sync once at install time, unless you pass `--skip-components-download` (see [CLI Commands](./cli_commands.md#install-command)).

### Disabling the sync

To turn off the background sync, set `EIM_SKIP_REGISTRY_SYNC` to any non-empty value before you activate the environment. Leave it unset or empty to keep the sync on.

- **Bash / POSIX shell**:
    ```bash
    export EIM_SKIP_REGISTRY_SYNC=1
    . /path/to/tools/activate_idf_{version}.sh
    ```
- **Fish**:
    ```fish
    set -gx EIM_SKIP_REGISTRY_SYNC 1
    source /path/to/tools/activate_idf_{version}.fish
    ```
- **PowerShell** (current session, or permanently for your user):
    ```powershell
    $env:EIM_SKIP_REGISTRY_SYNC = '1'
    [Environment]::SetEnvironmentVariable('EIM_SKIP_REGISTRY_SYNC', '1', 'User')
    ```
- **CMD**:
    ```cmd
    set EIM_SKIP_REGISTRY_SYNC=1
    ```

To turn it off permanently, set the variable in your shell startup file (for example `~/.bashrc` or `~/.config/fish/config.fish`). On Windows, set it as a user environment variable. The **IDF\_PowerShell** desktop icon starts a new process, so it only sees the variable if it's set permanently.

## Deactivating the Environment

Each activation script has a matching **deactivation** script in the same directory. Sourcing it undoes the activation: it unsets `IDF_PATH`, `IDF_TOOLS_PATH`, `IDF_PYTHON_ENV_PATH`, `IDF_COMPONENT_LOCAL_STORAGE_URL`, `ESP_ROM_ELF_DIR`, `OPENOCD_SCRIPTS`, `ESP_IDF_VERSION` and any toolchain variables the activation set; strips the IDF entries from `PATH`; deactivates the Python virtual environment; and removes the `idf.py`, `esptool`, `espefuse`, `espsecure`, `otatool`, `parttool` shell functions/aliases and the `idf.py` tab completion.

- **Bash / POSIX shell**:
    ```bash
    . /path/to/tools/deactivate_idf_{version}.sh
    ```
- **Fish**:
    ```fish
    source /path/to/tools/deactivate_idf_{version}.fish
    ```
- **PowerShell**:
    ```powershell
    . 'C:\Espressif\tools\Microsoft.{version}.PowerShell_deactivate.ps1'
    ```
- **CMD** (only when the matching `_profile.bat` was generated, e.g. when the offline installer was used):
    ```cmd
    call C:\Espressif\tools\Microsoft.{version}_deactivate.bat
    ```

> **Note**
> Like the activation script, the deactivation script must be sourced (or `call`-ed for CMD), not executed directly.

The deactivation script is removed automatically when you uninstall the matching IDF version with `eim remove {version}` (CLI) or the Version Management dashboard (GUI).
