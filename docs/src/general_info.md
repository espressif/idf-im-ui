# ESP-IDF Installation Manager

The ESP-IDF Installation Manager (EIM) is a unified tool that simplifies the setup process for ESP-IDF and integrated development environments (IDEs) across multiple platforms. This cross-platform installer facilitates the installation of prerequisites, ESP-IDF itself, and essential tools, offering a consistent and user-friendly experience on macOS, Linux, and Windows.

> **💡 Quick Install:**
> For most users, we recommend installing EIM using one of the package managers below — they make updates and maintenance easier:
>
> | Platform | Recommended Method |
> |----------|-------------------|
> | **Windows** | [WinGet](#windows-installation) |
> | **macOS** | [Homebrew](#macos-installation-via-homebrew) |
> | **Linux (Homebrew)** | [Homebrew](#linux-installation-via-homebrew) |
> | **Linux (Debian/Ubuntu)** | [APT](#debian-based-linux-installation-via-apt-repository) |
> | **Linux (Fedora/RHEL)** | [RPM](#rpm-based-linux-installation-via-dnf-repository) |
> | **Linux (Arch)** | [pacman](#arch-linux-installation-via-pacman-repository) |
> | **Linux (NixOS / Nix)** | [Nix flake](#nixos--nix-installation-via-flake) |
>
> If you prefer a manual installation, you can download standalone installers for **all platforms** and **ESP-IDF versions** directly from the
> 👉 [**Espressif Download Page**](https://dl.espressif.com/dl/eim/).

## Features

### Cross-Platform Support
- Windows (x64)
- macOS (x64, arm64)
- Linux (x64, arm64)

### Multiple Interfaces
- **Graphical User Interface (GUI)**: User-friendly interface with simplified and expert installation modes, now including visual version management and offline installation capabilities.
- **Command Line Interface (CLI)**: Full functionality available through command line for automation and headless environments

### Advanced Capabilities

  * **Multiple ESP-IDF version management**: Easily view, manage, and switch between multiple installed ESP-IDF versions from a centralized dashboard.
  * **Configurable installation paths**: Choose where your ESP-IDF environment is installed.
  * **Mirror selection for downloads**: Select a preferred mirror for downloading ESP-IDF and tools.
  * **Prerequisites auto-detection and installation**: EIM can automatically detect and install missing prerequisites on supported platforms (installation of prerequisites is supported only on Windows).
  * **Configuration import/export**: Save and share your installation configurations with others in your team.
  * **Headless operation support**: Automate installations without user interaction.
  * **Offline installation support**: Install the entire ESP-IDF environment without an active internet connection using a single archive.
  * **Utilize Existing ESP-IDF Repositories**: EIM can use an already existing ESP-IDF Git repository on your filesystem to install all necessary tools, which is particularly useful for ESP-IDF development.

### Integration Support
* CI/CD pipeline integration
* Docker container support
* GitHub Actions compatibility
* Configuration sharing between team members

### User Experience
* Interactive wizards for guided installation
* Progress tracking and detailed logging
* Error recovery options
* Multiple language support
* **Integrated issue reporting**: Easily generate and report issues directly to GitHub.

## Getting Started

Choose your installation method based on your operating system.

---

### Windows Installation

<a id="windows-installation"></a>

#### Option 1: WinGet (Recommended)

The easiest way to install EIM on Windows is using [WinGet](https://learn.microsoft.com/en-us/windows/package-manager/winget/), the Windows Package Manager:

```powershell
# Install the GUI application (recommended for most users)
winget install Espressif.EIM

# Or install the CLI-only version
winget install Espressif.EIM-CLI
```

To update EIM later:
```powershell
winget upgrade Espressif.EIM
```

#### Option 2: Direct Download

Download the latest installer directly:
- From [Espressif Download Page](https://dl.espressif.com/dl/eim/)
- Or from [GitHub Releases](https://github.com/espressif/idf-im-ui/releases)

After downloading, simply run the `.exe` installer.
It will automatically detect and install any missing prerequisites and guide you through the setup process.

> **Note for CLI Releases:**
> If you download the CLI-only version (e.g., `eim-cli-*.exe`), it must be run from a terminal/command prompt rather than double-clicking the executable. Double-clicking will open a terminal window briefly, display help information, and then close immediately, which may appear as if the installer crashed. Instead, open PowerShell, navigate to the file location, and run `--help` with the exact filename you downloaded. For example, run `.\eim-cli-windows-x64.exe --help`.

#### Running EIM on Windows

After installation, you can launch the GUI from the Start Menu or use the CLI:
```powershell
eim install
```

---

### macOS Installation (via Homebrew)

<a id="macos-installation-via-homebrew"></a>

The **recommended** method for macOS is via [Homebrew](https://brew.sh/) — this ensures EIM stays up to date automatically and integrates seamlessly with your system.

```bash
# Add the Espressif tap
brew tap espressif/eim

# Install the GUI app (launchable from Applications)
brew install --cask eim-gui

# Or install the CLI app (runnable from terminal)
brew install eim
```

To update EIM later:
```bash
brew upgrade eim
# or
brew upgrade --cask eim-gui
```

> 🧩 **Alternative:**
> You can also download macOS `.dmg` or `.zip` installers from the [**Espressif Download Page**](https://dl.espressif.com/dl/eim/).
> This page contains versions for **Windows, macOS, and Linux**, as well as **all supported ESP-IDF releases** — useful if you prefer manual setup or offline installation.

---

### Linux Installation (via Homebrew)

<a id="linux-installation-via-homebrew"></a>

EIM can also be installed on **Linux** using [Homebrew](https://brew.sh/). This method works on most Linux distributions and is a good alternative if you prefer Homebrew over system package managers.

First, install Homebrew if you haven't already:

```bash
/bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
```

Then add the Espressif tap and install EIM:

```bash
# Add the Espressif tap
brew tap espressif/eim

# Install CLI only
brew install eim

# Or install GUI (includes CLI)
brew install --cask eim-gui
```

To update EIM later:
```bash
brew upgrade eim
# or
brew upgrade --cask eim-gui
```

> **Note:** The GUI version requires a graphical environment and may have additional dependencies depending on your Linux distribution.

---

### Debian-Based Linux Installation (via APT Repository)

<a id="debian-based-linux-installation-via-apt-repository"></a>

For **Debian-based** distributions (Ubuntu, Debian, Linux Mint, etc.), use the official Espressif APT repository:

```bash
# Install the Espressif signing key
sudo install -m 0755 -d /etc/apt/keyrings
sudo curl -fsSL https://dl.espressif.com/dl/eim/eim.gpg -o /etc/apt/keyrings/eim.gpg
sudo chmod 0644 /etc/apt/keyrings/eim.gpg

# Add the Espressif APT repository (deb822 with signed-by)
sudo curl -fsSL https://dl.espressif.com/dl/eim/eim.sources -o /etc/apt/sources.list.d/espressif.sources

# Update package lists
sudo apt update

# Install CLI only
sudo apt install eim-cli

# Or install GUI (includes CLI)
sudo apt install eim
```

To update EIM later:
```bash
sudo apt update && sudo apt upgrade eim
```

---

### RPM-Based Linux Installation (via DNF Repository)

<a id="rpm-based-linux-installation-via-dnf-repository"></a>

For **RPM-based** distributions (Fedora, RHEL, CentOS, openSUSE, etc.), use the official Espressif RPM repository:

```bash
# Import the Espressif signing key
sudo rpm --import https://dl.espressif.com/dl/eim/eim.asc

# Add the Espressif RPM repository
sudo curl -fsSL https://dl.espressif.com/dl/eim/rpm/eim.repo -o /etc/yum.repos.d/espressif-eim.repo

# Install CLI only
sudo dnf install eim-cli

# Or install GUI (includes CLI)
sudo dnf install eim
```

> **Note:** `eim.repo` enables both `gpgcheck=1` (verifies each package) and `repo_gpgcheck=1` (verifies repository metadata). If you previously set up this repo manually with `gpgcheck=0`, you can keep using it as-is — the change only affects new installs.

To update EIM later:
```bash
sudo dnf upgrade eim
```

---

### Arch Linux Installation (via pacman Repository)

<a id="arch-linux-installation-via-pacman-repository"></a>

For **Arch-based** distributions (Arch Linux, Manjaro, EndeavourOS, CachyOS, etc.), use the official EIM pacman repository:

```bash
# 1. Import and locally sign the Espressif signing key (required once)
curl -fsSL https://dl.espressif.com/dl/eim/eim.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key 06E9A6C0325E124198C685F18B1F38BDC9383E1D

# 2. Add the EIM pacman repository to /etc/pacman.conf
sudo tee -a /etc/pacman.conf << 'EOF'
[eim]
SigLevel = Required DatabaseOptional TrustAll
Server = https://dl.espressif.com/dl/eim/pacman/$arch
EOF

# 3. Update package databases
sudo pacman -Syu

# 4. Install CLI only
sudo pacman -S eim-cli

# Or install GUI (includes CLI)
sudo pacman -S eim-gui
```

> **Important:** Step 1 (key import) must be done **before** running `pacman -Syu`. Without it, pacman cannot verify the repository database and will refuse to sync. The key fingerprint is `06E9A6C0325E124198C685F18B1F38BDC9383E1D`.

> **Note:** The GUI package depends on `gtk4`, `libadwaita`, and `webkit2gtk-4.1`, which may require additional setup on some distributions.

To update EIM later:
```bash
# Update the entire system (recommended for Arch Linux)
sudo pacman -Syu

# Or update specific EIM package
sudo pacman -Syu eim-cli
# or
sudo pacman -Syu eim-gui
```

---

### NixOS / Nix Installation (via Flake)

<a id="nixos--nix-installation-via-flake"></a>

EIM provides a `flake.nix` in its repository. It builds the **CLI only** (there is no GUI package for Nix yet) and works on NixOS as well as on any Linux or macOS system with Nix installed. The flake is taken from the `master` branch of the repository.

Flakes are an experimental Nix feature and must be enabled first. Either add `experimental-features = nix-command flakes` to `~/.config/nix/nix.conf` (or `/etc/nix/nix.conf`), or set it for the current shell:

```bash
export NIX_CONFIG="experimental-features = nix-command flakes"
```

Then build or install EIM:

```bash
# Build only (result is linked in ./result, run ./result/bin/eim)
nix build "github:espressif/idf-im-ui#eim" -L

# Try it without installing
nix run "github:espressif/idf-im-ui" -- --help

# Install into your user profile
nix profile install "github:espressif/idf-im-ui"
```

The first build compiles EIM and its dependencies from source and can take several minutes. To pick up a newer version later, add `--refresh` so Nix re-resolves the branch instead of using its cached lookup.

> **Troubleshooting:** If you see `cannot write modified lock file of flake ... (use '--no-write-lock-file' to ignore)`, the flake reference cannot be locked in your environment. Add `--no-write-lock-file` to the command.

On **NixOS**, the ESP-IDF toolchains that EIM downloads are prebuilt, dynamically linked binaries, which do not start on NixOS by default. Use the provided NixOS module, which installs EIM, enables [`nix-ld`](https://github.com/nix-community/nix-ld) with the libraries these tools need, and installs the openocd udev rules:

```nix
# flake.nix
{
  inputs.eim.url = "github:espressif/idf-im-ui";

  outputs = { nixpkgs, eim, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      modules = [
        eim.nixosModules.default
        { programs.eim.enable = true; }
      ];
    };
  };
}
```

| Option | Default | Description |
|--------|---------|-------------|
| `programs.eim.enable` | `false` | Install EIM and its runtime support |
| `programs.eim.package` | flake's `eim` | EIM package to install |
| `programs.eim.enableNixLd` | `true` | Enable `programs.nix-ld` with the required libraries |
| `programs.eim.enableQemuLibraries` | `false` | Also provide the libraries needed by the downloadable QEMU |
| `programs.eim.udevRules` | `true` | Install the openocd udev rules (EIM cannot write to `/etc/udev/rules.d` on NixOS) |

Without the module, add `programs.nix-ld.enable = true;` to your NixOS configuration yourself.

> **Note:** NixOS packages are declarative, so EIM cannot install missing prerequisites there. The prerequisites check only verifies that the required tools are on `PATH`; the package wraps `eim` so that git, cmake, ninja, python3, and the other required tools are available. To update, run `nix flake update eim` (or `nix profile upgrade`).

---

### Alternative: Direct Downloads

> 🧩 You can download `.deb`, `.rpm`, `.pkg.tar.gz` (pacman), `.msi`, `.dmg` packages or binaries for Linux from the [**Espressif Download Page**](https://dl.espressif.com/dl/eim/).
> The download page includes packages for **all platforms** and **ESP-IDF versions** — ideal for offline or custom deployments.

> **Note:**
> The *GUI application* includes full *CLI capabilities* and can be invoked directly from the command line (`eim <command>`).
> The *standalone CLI* (`eim-cli`) is *statically linked* and works on most Linux systems without additional dependencies.

---

## Post-Installation

1. Launch the GUI for a visual installation experience or use the command line for automation.
2. The **welcome page** will adapt based on your environment:

   * **No previous installation or offline archive**: The installer will present options for a **New Installation**.
   * **Offline archive detected**: The installer will offer to **Install from Archive** or proceed with a **New Installation** from online sources.
   * **Previous installation detected**: The installer will offer to **Manage Installations** from the dashboard or start a **New Installation**.
3. Follow the installation steps for your chosen method.

For detailed instructions, see:

* [Simplified Installation](./simple_installation.md) for GUI-based quick setup
* [Expert Installation](./expert_installation.md) for advanced GUI configuration
* [Command Line Installation](./cli_installation.md) for CLI usage
* [Headless Usage](./headless_usage.md) for automated installations

### Shell Completions

EIM can generate completion scripts for: **bash, zsh, fish, elvish, and PowerShell.**

```bash
eim completions <SHELL>
```

Replace <SHELL> with one of: `bash`, `zsh`, `fish`, `elvish`, `powershell`.

#### Bash (Linux / Ubuntu)

##### Quick (current session only)
```bash
# Loads completion just for this terminal
source <(eim completions bash)
```

##### Persistent (per-user) - Ubuntu/Debian style
```bash
# 1) Ensure bash-completion package is installed
sudo apt update
sudo apt install -y bash-completion

# 2) Save completion to your user directory
mkdir -p ~/.local/share/bash-completion/completions
eim completions bash > ~/.local/share/bash-completion/completions/eim

# 3) Make sure bash-completion is sourced (add to ~/.bashrc if missing)
grep -q 'bash_completion' ~/.bashrc || cat >> ~/.bashrc <<'EOF'
# Enable bash-completion if available
if [ -f /usr/share/bash-completion/bash_completion ]; then
  . /usr/share/bash-completion/bash_completion
elif [ -f /etc/bash_completion ]; then
  . /etc/bash_completion
fi
EOF

# 4) Reload shell
exec bash
```

##### Persistent (system-wide)
```bash
# Writes to a system directory (affects all users)
# Adjust path if your distro uses a different location
eim completions bash | sudo tee /etc/bash_completion.d/eim >/dev/null
exec bash
```
> **Note:** If you usually run ./eim (relative path), it’s best to put eim on your PATH so completion matches the command name:
> ```bash
> mkdir -p ~/bin
> cp ./eim ~/bin/
> echo 'export PATH="$HOME/bin:$PATH"' >> ~/.bashrc
> exec bash
> ```

#### Zsh (macOs default, also Linux)

##### Quick (current session only)

```zsh
# Loads completion just for this terminal
# (zsh needs compinit and a function path)
fpath+=(/tmp/eim-completions)
mkdir -p /tmp/eim-completions
eim completions zsh > /tmp/eim-completions/_eim
autoload -Uz compinit; compinit
```

##### Persistent (per-user)

```zsh
# 1) Generate into a per-user completions dir
mkdir -p ~/.zsh/completions
eim completions zsh > ~/.zsh/completions/_eim

# 2) zsh requires "secure" dirs (no group/other write)
chmod go-w ~ ~/.zsh ~/.zsh/completions

# 3) Ensure zsh uses this directory (add to ~/.zshrc if missing)
grep -q 'fpath+=(~/.zsh/completions)' ~/.zshrc || echo 'fpath+=(~/.zsh/completions)' >> ~/.zshrc
grep -q 'compinit' ~/.zshrc || echo 'autoload -Uz compinit; compinit' >> ~/.zshrc

# 4) Reload shell
exec zsh
```

> **Invoking as** ./eim? zsh maps _eim → eim. If you insist on ./eim, add this to ~/.zshrc:
> ```zsh
> compdef _eim ./eim=eim
> ```


##### Troubleshooting (zsh)

```zsh
# If zsh warns about “insecure directories”
compaudit
# Then fix each listed path:
chmod go-w <each_path>
```

#### Fish (Linux / macOS)

##### Quick (current session only)

```fish
eim completions fish | source
```


##### Persistent (per-user)

```fish
mkdir -p ~/.config/fish/completions
eim completions fish > ~/.config/fish/completions/eim.fish
# Open a new fish session or:
exec fish
```

#### Elvish

##### Quick (current session only)

```sh
# Elvish can `eval` the output in the current session
eim completions elvish | elvish
```

##### Persistent (per-user)

```sh
# Save as a module and "use" it from rc
mkdir -p ~/.elvish/lib
eim completions elvish > ~/.elvish/lib/eim.elv

# Ensure your rc file imports it (usually ~/.elvish/rc.elv)
# Add the following line if missing:
# use eim
```

#### PowerShell (Windows, macOS, Linux)

##### Quick (current session only)

```powershell
eim completions powershell | Out-String | Invoke-Expression
```

##### Persistent (per-user)

```powershell
# Ensure you have a profile file
if (!(Test-Path -Path $PROFILE)) { New-Item -Type File -Path $PROFILE -Force | Out-Null }

# Append the completion to your profile
eim completions powershell >> $PROFILE

# Reload profile for current session
. $PROFILE
```


> On `PowerShell 7+`, the profile is typically at: <br>
>
> **Windows:** $HOME\Documents\PowerShell\Microsoft.PowerShell_profile.ps1 <br>
> **macOS/Linux:** $HOME/.config/powershell/Microsoft.PowerShell_profile.ps1

#### Dash (Ubuntu’s /bin/sh)

`dash` is a minimal shell focused on POSIX compatibility and does not support programmable completion like bash/zsh. To use tab completion with EIM on Ubuntu/Debian:

- Run your CLI from `bash` (or zsh/fish):
  ```bash
  bash -lc "eim <TAB>"
  ```

- Or switch your interactive shell to bash:
  ```bash
  chsh -s /bin/bash
  # log out and back in
  ```

#### Updating Completions
After updating EIM or its CLI options, regenerate the script:

```sh
# bash (per-user)
eim completions bash > ~/.local/share/bash-completion/completions/eim

# zsh
eim completions zsh > ~/.zsh/completions/_eim

# fish
eim completions fish > ~/.config/fish/completions/eim.fish

# elvish
eim completions elvish > ~/.elvish/lib/eim.elv

# PowerShell
eim completions powershell > $PROFILE; . $PROFILE
```
<br>

> If you change how you invoke the binary (e.g., rename it), regenerate the completion with the new name and reinstall it.

## Architecture

EIM is built with a modular architecture that separates the core functionality from the user interfaces. This allows both the GUI and CLI to provide the same capabilities while catering to different use cases.

```
┌─────────────────┐    ┌─────────────────┐
│   GUI Frontend  │    │   CLI Frontend   │
└────────┬────────┘    └────────┬────────┘
         │                      │
         v                      v
┌────────────────────────────────────────┐
│           Core Installation            │
│            & Configuration             │
└────────────────────────────────────┬───┘
                                     │
                                     v
┌────────────────────────────────────────┐
│        ESP-IDF & Tools Manager         │
└────────────────────────────────────────┘
```

## Contributing

EIM is an open-source project, and contributions are welcome. Visit our [GitHub repository](https://github.com/espressif/idf-im-ui) for:

* Source code
* Issue tracking
* Feature requests
* Pull requests

## Support

If you need help with EIM:

* Check the [FAQ](./faq.md) for common questions
* Visit the [ESP32 forum](https://esp32.com/) for community support
* Open an issue on [GitHub](https://github.com/espressif/idf-im-ui/issues) for bug reports

## Privacy and Data Collection

To help us improve the ESP-IDF Installation Manager, we collect some anonymous usage data. We are committed to transparency and want you to be fully informed about what data we collect and how to opt-out.

### What data do we collect?

We collect the following information to understand how the installer is used and to identify areas for improvement:

- **Environment / System Info**
  - OS & version (Windows, macOS, Linux distribution)
  - Architecture (x64, ARM, etc.) and kernel version
  - App version (EIM version)
  - Whether the system is already running elevated
- **Install context**
  - Which installation flow was used: **wizard**, **simple**, **offline**, **fix**, or **cli** (incl. whether the GUI or CLI was used)
  - Requested ESP-IDF version(s) (e.g. `v5.3.1`) — public, released tags
  - Counts of selected features, tools, and targets (not the names)
  - Whether the run was interactive and whether an existing IDF directory was reused
  - A per-run session ID and per-version installation ID for correlation between the start and finish of an install
- **Outcome**
  - Whether the install **succeeded** or **failed**
  - Duration of the install (in seconds)
- **Error & Failure Tracking**
  - A coarse error **kind** (network, filesystem, git, python, dependency, disk space, permissions, invalid archive, configuration, failed prerequisite check, user-cancelled, app closed, unknown)
  - A failure **class** that says who can act on the failure: **environment** (something on the machine, such as a missing prerequisite or no network), **installer** (a bug or limitation in EIM itself), **user** (the install was cancelled or the app was closed), or **unknown** (we could not tell, and it is not counted as an installer defect)
  - The **stage** the install was in when it failed (checking, prerequisites, download, extract, tools, python, configure)
  - For missing-prerequisite failures, the names of the prerequisites that were missing (e.g. `git`, `cmake`) — these are fixed, well-known tool names, never paths or versions from your machine
  - A short 16-character **fingerprint** (SHA-256 prefix) of the error text, used to group recurring failures. The text is hashed in memory and then discarded

### What we explicitly do **not** collect

- No filesystem paths (installation paths, IDF directories, tool folders, etc.) — these can contain your username
- No command-line arguments or subcommand values
- No environment variables
- No error text of any kind, including output of system functions (`os error` strings, paths, hostnames, command output)
- No personally identifiable information of any kind

The data is sent to Azure Application Insights using the instrumentation key compiled into the release build. It is used solely for aggregate analysis (e.g. "how many installs failed on macOS this week") and to debug reported issues.

### How to disable data collection?

You have full control over data collection.

- **GUI**: On the welcome page of the installer, you will find a checkbox to disable telemetry. Unchecking this box will completely prevent any data from being sent. On Windows the GUI runs the install in a separate process, and your choice is passed on to it, so nothing is sent from there either.
- **CLI**: When using the command-line interface, you can use the `--do-not-track true` flag to disable telemetry for that session.
- **GUI launched from the CLI**: The GUI subcommand (`eim gui`) honours `--do-not-track` and the `EIM_DO_NOT_TRACK` environment variable; either one starts the GUI with telemetry disabled.
