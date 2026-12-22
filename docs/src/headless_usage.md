# Headless Usage

The ESP-IDF Installation Manager supports headless mode for automated installations, particularly useful for CI/CD pipelines, Docker environments, and automated deployments.

## Basic Headless Usage

The `install` command runs in non-interactive (headless) mode by default. You don't need to explicitly specify the `-n` or `--non-interactive` flag:

```bash
eim install
```

This will install the latest version of ESP-IDF with default settings in non-interactive mode.

If you want to run the install command in interactive mode, you would need to explicitly specify:

```bash
eim install -n false
```

## Advanced Headless Usage

### Custom Installation Options

Use the install command with various parameters:

```bash
# Install specific version
eim install -i v5.3.2

# Custom installation path
eim install -p /opt/esp-idf

# Install prerequisites (Windows only)
eim install -a true

# Clean up tool archives after installation (reduces final image size)
eim install --cleanup true

# Use a specific Python interpreter (EIM stops if it fails a sanity check)
eim install -n true --python-executable /usr/bin/python3.12
```

### Reducing Docker Image Size

For Docker and CI environments, use the `--cleanup` flag to remove tool archive files after installation:

```bash
# Clean up tool archives after installation (reduces final image size)
eim install --cleanup true
```

This removes the `dist` directory containing downloaded tool archives, which can save significant disk space in environments where no further installations are expected. This is particularly useful for:

- **Docker images**: Reduces final image size
- **CI/CD pipelines**: Clean up after successful installation
- **Single-use environments**: Where archives won't be reused

### Using Configuration Files

For reproducible installations, use a configuration file:

```bash
eim install --config path/to/config.toml
```

Configuration files support tool selection in addition to other settings:

```toml
# Example configuration with tool selection
idf_versions = ["v5.3.2", "v5.4"]

# Global tools for all versions
idf_tools = ["cmake", "openocd"]

# Or per-version tool selection
[idf_tools_per_version]
"v5.3.2" = ["cmake", "openocd"]
"v5.4" = ["cmake", "openocd", "idf-exe"]
```

### Managing Installations

You can also use other commands:

```bash
# List installed versions
eim list

# List the tools for an installed IDF and their on-disk status
eim list-tools v5.3.2

# Show only tools whose on-disk version is older than what tools.json declares
eim list-tools v5.3.2 --outdated

# Select a specific version
eim select v5.3.2

# Remove a specific version
eim remove v5.3.2
```

When you install an ESP-IDF version, EIM also writes a matching **deactivation** script next to the activation one. Inside a single shell session you can use it to undo the activation without removing the installation:

```bash
# Activate the toolchain for v5.3.2
. /root/.espressif/tools/activate_idf_v5.3.2.sh

# ... build / flash / etc ...

# Undo the activation in the same shell (no need to exit)
. /root/.espressif/tools/deactivate_idf_v5.3.2.sh
```

The deactivation script is removed automatically when the corresponding version is uninstalled via `eim remove`. See [After Installing](./after_installing.md#deactivating-the-environment) for the file names and the variables each deactivation script unsets.

Sourcing the activation script also starts `compote registry sync` in the background to keep the local component mirror up to date. In CI and containers this is harmless: the output is discarded, a failure (for example, no network) is ignored, and nothing waits for it to finish. A short-lived job may exit before the sync completes. To skip it entirely (for example, in fully offline or reproducible builds), set `EIM_SKIP_REGISTRY_SYNC=1` in the job environment or in your Dockerfile (`ENV EIM_SKIP_REGISTRY_SYNC=1`). See [After Installing](./after_installing.md#disabling-the-sync).

## CI/CD Integration

### GitHub Actions

Use the [install-esp-idf-action](https://github.com/espressif/install-esp-idf-action) for GitHub workflows:

```yaml
steps:
  - uses: actions/checkout@v6
  - name: Install ESP-IDF
    uses: espressif/install-esp-idf-action@v1
    with:
      version: "v5.0"
      path: "/custom/path/to/esp-idf"
      tools-path: "/custom/path/to/tools"
```

### Docker Integration

> **Note on Python in Docker:** The example Dockerfile below installs the default `python3` package. On Debian Bookworm, this is currently a supported version (Python 3.11). If you are using a different base image, ensure that the installed Python version is one of 3.10, 3.11, 3.12, 3.13, 3.14, or 3.15. Python 3.15 is now fully supported on Linux, macOS, and Windows.

Example Dockerfile using EIM:

```Dockerfile
# syntax=docker/dockerfile:1

FROM bitnami/minideb:bookworm

SHELL ["/bin/bash", "-o", "pipefail", "-c"]

# Install required packages including curl and jq for API handling
RUN install_packages git wget flex bison gperf ccache \
    libffi-dev libssl-dev dfu-util libusb-1.0-0 python3 python3-pip \
    python3-setuptools python3-wheel xz-utils unzip python3-venv curl jq && \
    rm -rf /var/lib/apt/lists/*

ARG TARGETARCH=arm64
RUN set -x && \
    # Get the latest release info
    LATEST_RELEASE=$(curl -s https://api.github.com/repos/espressif/idf-im-ui/releases/latest) && \
    # Determine correct architecture name for asset pattern
    if [ "$TARGETARCH" = "amd64" ]; then \
        ARCH_PATTERN="linux-x64"; \
    elif [ "$TARGETARCH" = "arm64" ]; then \
        ARCH_PATTERN="linux-aarch64"; \
    else \
        echo "Unsupported architecture: ${TARGETARCH}" && exit 1; \
    fi && \
    # Extract download URL for the CLI tool
    EIM_DOWNLOAD_URL=$(echo "$LATEST_RELEASE" | jq -r --arg PATTERN "eim-cli-$ARCH_PATTERN.zip" \
        '.assets[] | select(.name | contains($PATTERN)) | .browser_download_url') && \
    # Verify a URL was found
    if [ -z "$EIM_DOWNLOAD_URL" ]; then \
        echo "Failed to find download URL for eim-cli-$ARCH_PATTERN.zip" && exit 1; \
    fi && \
    echo "Downloading eim-cli from: $EIM_DOWNLOAD_URL" && \
    # Download and extract
    wget "$EIM_DOWNLOAD_URL" -O /tmp/eim.zip && \
    unzip /tmp/eim.zip -d /tmp/eim && \
    # Find and move the eim binary (handles possible subdirectory in zip)
    find /tmp/eim -name "eim" -type f -exec cp {} /usr/local/bin/eim \; && \
    # Make executable
    chmod +x /usr/local/bin/eim && \
    # Cleanup
    rm -rf /tmp/eim.zip /tmp/eim

RUN eim install -i v5.3.1 -n true -a true -r false --cleanup true

RUN mkdir /tmp/project
WORKDIR /tmp/project

ENTRYPOINT ["/bin/bash", "-c", "source /root/.espressif/tools/activate_idf_v5.3.1.sh && python3 /root/.espressif/v5.3.1/esp-idf/tools/idf.py build"]
```

## Custom Repository Configuration

When installing from custom repositories, you can use the following options:

1. **For GitHub repositories**: Only the `--repo-stub` parameter is needed to specify the repository name:
```bash
eim install -i v5.3.2 --repo-stub my-github-user/my-custom-idf
```

2. **For completely custom repositories** (like GitLab or self-hosted): Use both `--mirror` and `--repo-stub` parameters:
```bash
eim install -i v5.3.2 --mirror https://gitlab.example.com --repo-stub my-gitlab-user/my-custom-idf
```

The mirror parameter should point to the root URL of your repository host, while repo-stub specifies the repository path.

## When something fails

Every EIM error ends with a short code such as `EIM-E101` and a link to the [Troubleshooting](./troubleshooting.md) section for it. The CLI also prints the path of its log file. `--log-file` sets a different path, and `-v` prints more detail on the next run.

On Linux and macOS, EIM never installs prerequisites for you. Install them in the image first. `-a` / `--install-all-prerequisites` installs Git and Python on Windows only.

Turn off telemetry with `--do-not-track true`, or set `EIM_DO_NOT_TRACK=1` or `EIM_DO_NOT_TRACK=true`.

### Common failures in CI

| What you see | What to do |
|--------------|------------|
| Missing packages on Linux or macOS | Install them with the distro package manager or Homebrew, then rerun. The `eim-cli` apt and dnf packages pull them in for you ([EIM-E101](./troubleshooting.md#eim-e101)) |
| `Python sanity check failed` | Follow each `Hint:` line. Use Python 3.10 to 3.15 ([EIM-E201](./troubleshooting.md#eim-e201)). Only `[FAIL] SSL/HTTPS` is [EIM-E206](./troubleshooting.md#eim-e206) |
| `Download attempt … failed` warning | Nothing yet, EIM retries. If the command then fails, rerun with a mirror (below). If it keeps failing, use an [offline archive](./offline_installation.md) |
| `git clone failed` | Read the git error printed above it. For a network error, use an [offline archive](./offline_installation.md). In mainland China, `--idf-mirror https://git.espressif.com.cn` is usually faster ([EIM-E401](./troubleshooting.md#eim-e401)) |
| `is already installed` | Nothing was installed. Repair with `eim fix --path <path>`, or choose a new `--path` ([EIM-E602](./troubleshooting.md#eim-e602)) |
| `No space left on device` | Free space on the install disk (on Windows, usually `C:`), or install elsewhere. On Linux, a small `/tmp` needs `TMPDIR` on a larger disk ([EIM-E501](./troubleshooting.md#eim-e501)) |

### Mirrors

| Flag | Replaces |
|------|----------|
| `--mirror` | Tool downloads (GitHub release assets) |
| `--idf-mirror` | ESP-IDF git repository |
| `--pypi-mirror` | Python package index |

They don't change downloads from `dl.espressif.com`, such as the version list and the constraints file.

On an unreliable or restricted network, an [offline archive](./offline_installation.md) avoids these downloads.

## Best Practices

1. **Version Control**: Always specify the ESP-IDF version explicitly to ensure reproducible builds
2. **Configuration Files**: Use configuration files for complex setups to ensure consistency
3. **Error Handling**: On failure, open the `EIM-E` number in [Troubleshooting](./troubleshooting.md) and the CLI log
4. **Prerequisites**: On Windows, use `-a true` to automatically install prerequisites. On Linux and macOS, install them yourself before `eim` runs
5. **Path Management**: Use absolute paths to avoid any ambiguity
6. **Cleanup**: Use `--cleanup true` in Docker and CI environments to reduce image size by removing temporary tool archives
