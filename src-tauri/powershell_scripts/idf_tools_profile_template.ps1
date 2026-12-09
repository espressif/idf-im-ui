param(
    [Parameter(Mandatory=$false)]
    [switch]$e
)

# Capture absolute eim path early (before PATH changes)
$_EimBinPath = (Get-Command eim -ErrorAction SilentlyContinue).Source

{{env_var_pairs}}

function Parse-CMakeVersion {

    $cmakeFile = "{{idf_path}}\tools\cmake\version.cmake"

    # Check if file exists
    if (-not (Test-Path $cmakeFile)) {
        Write-Error "CMake version file not found at: $cmakeFile"
        return $null
    }

    $major = $null
    $minor = $null
    $patch = $null

    try {
        # Read the file content
        $content = Get-Content $cmakeFile -ErrorAction Stop

        foreach ($line in $content) {
            $line = $line.Trim()

            if ($line -match '^set\(IDF_VERSION_MAJOR') {
                # Extract first number from the line
                if ($line -match '\d+') {
                    $major = $matches[0]
                }
            }
            elseif ($line -match '^set\(IDF_VERSION_MINOR') {
                # Extract first number from the line
                if ($line -match '\d+') {
                    $minor = $matches[0]
                }
            }
            elseif ($line -match '^set\(IDF_VERSION_PATCH') {
                # Extract first number from the line
                if ($line -match '\d+') {
                    $patch = $matches[0]
                }
            }
        }

        # Check if both versions were found
        if ($null -eq $major -or $null -eq $minor) {
            Write-Error "Could not find both major and minor version numbers"
            return $null
        }

        # Return the version (include patch if available)
        if ($null -ne $patch) {
            return "$major.$minor.$patch"
        } else {
            return "$major.$minor"
        }
    }
    catch {
        Write-Error "Failed to read CMake version file: $($_.Exception.Message)"
        return $null
    }
}

$IdfVersion = Parse-CMakeVersion
$IdfVersionMajorMinor = if ($IdfVersion -and $IdfVersion -match '^\d+\.\d+') { $Matches[0] } else { "" }

# Function to print environment variables
function Print-EnvVariables {
    "PATH={{add_paths_extras}}"
    "ESP_IDF_VERSION=$IdfVersionMajorMinor"
    "IDF_VERSION=$IdfVersion"
    "SYSTEM_PATH={{current_system_path}}"
    $env_var_pairs.GetEnumerator() | ForEach-Object {
        Write-Host "$($_.Key)=$($_.Value)"
    }
}

function Register-IdfCompletions {
    try {
        # Set env var only for the duration of this call.
        $previous = ${env:_IDF.PY_COMPLETE}
        ${env:_IDF.PY_COMPLETE} = 'powershell_source'

        $completionScript = & "{{python_bin_path}}" "{{idf_path}}\tools\idf.py" 2>$null | Out-String

        # Restore previous value (or remove if unset).
        if ($null -eq $previous) {
            Remove-Item 'Env:_IDF.PY_COMPLETE' -ErrorAction SilentlyContinue
        } else {
            ${env:_IDF.PY_COMPLETE} = $previous
        }

        if (-not [string]::IsNullOrWhiteSpace($completionScript)) {
            # Evaluate the Register-ArgumentCompleter snippet Click emitted.
            Invoke-Expression $completionScript
            Write-Host "Registered idf.py tab completion (powershell)."
        }
    } catch {
        # Older Click versions don't support powershell_source — silently skip.
    }
}

# If -e parameter is provided, print variables and exit
if ($e) {
    Print-EnvVariables
    return
}

# Set environment variables
$env:ESP_IDF_VERSION = "$IdfVersionMajorMinor"
$env:IDF_VERSION = "$IdfVersion"
$env_var_pairs.GetEnumerator() | ForEach-Object {
    Set-Item -Path "env:$($_.Key)" -Value $_.Value
}

if (Get-Command deactivate -CommandType Function -ErrorAction SilentlyContinue) {
    deactivate
}

# Set system path
$env:PATH = "{{add_paths_extras}};$env:PATH"

# Define the Invoke-idfpy function
function global:Invoke-idfpy {
    & "{{python_bin_path}}" "{{idf_path}}\tools\idf.py" @args
}

function global:esptool {
    & "{{python_bin_path}}" "{{idf_path}}\components\esptool_py\esptool\esptool.py" @args
}

function global:esptool.py {
    esptool @args
}

function global:espefuse {
    & "{{python_bin_path}}" "{{idf_path}}\components\esptool_py\esptool\espefuse.py" @args
}

function global:espefuse.py {
    espefuse @args
}

function global:espsecure {
    & "{{python_bin_path}}" "{{idf_path}}\components\esptool_py\esptool\espsecure.py" @args
}

function global:espsecure.py {
    espsecure @args
}

function global:otatool.py {
    & "{{python_bin_path}}" "{{idf_path}}\components\app_update\otatool.py" @args
}

function global:parttool.py {
    & "{{python_bin_path}}" "{{idf_path}}\components\partition_table\parttool.py" @args
}

# Create an alias for the function
New-Alias -Name idf.py -Value Invoke-idfpy -Force -Scope Global

# Activate your Python environment
. "{{idf_python_env_path}}\Scripts\Activate.ps1"

Register-IdfCompletions

# Display setup information
Write-Host 'IDF PowerShell Environment'
Write-Host '-------------------------'
Write-Host 'Environment variables set:'
Write-Host "IDF_PATH: $env:IDF_PATH"
Write-Host "IDF_TOOLS_PATH: $env:IDF_TOOLS_PATH"
Write-Host "IDF_PYTHON_ENV_PATH: $env:IDF_PYTHON_ENV_PATH"
Write-Host ''
Write-Host 'Custom commands available:'
Write-Host 'idf.py - Use this to run IDF commands (e.g., idf.py build)'
Write-Host 'esptool.py'
Write-Host 'espefuse.py'
Write-Host 'espsecure.py'
Write-Host 'otatool.py'
Write-Host 'parttool.py'
Write-Host ''
Write-Host 'Python environment activated.'
Write-Host 'You can now use IDF commands and Python tools.'

# Sync selection with eim_idf.json for IDEs (silent on failure)
if ($_EimBinPath) {
    try {
        & $_EimBinPath select "{{idf_version}}" 2>$null
        if ($LASTEXITCODE -eq 0) { Write-Host "eim select {{idf_version}}" }
    } catch {}
}

# Sync component registry in background (output discarded, failures ignored).
# Set EIM_SKIP_REGISTRY_SYNC to any non-empty value to disable.
$_CompoteCmd = if (-not $env:EIM_SKIP_REGISTRY_SYNC) { Get-Command compote -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1 }
if ($_CompoteCmd) {
    try {
        $_CompotePsi = New-Object System.Diagnostics.ProcessStartInfo
        $_CompotePsi.FileName = $_CompoteCmd.Source
        # A trailing '\' before the closing quote would escape it in Windows argv parsing.
        # Double the whole trailing '\' run: 2n backslashes before a quote parse as n literal ones,
        # so compote receives the path unchanged (C:\esp\tools\\ stays C:\esp\tools\\, C:\ stays C:\).
        $_CompoteQuote = { param($p) "`"$($p -replace '(\\+)$', '$1$1')`"" }
        $_CompotePsi.Arguments = "registry sync --resolution=latest --recursive --project-dir $(& $_CompoteQuote $env:IDF_PATH) $(& $_CompoteQuote $env:IDF_TOOLS_PATH)"
        $_CompotePsi.UseShellExecute = $false
        $_CompotePsi.CreateNoWindow = $true
        [System.Diagnostics.Process]::Start($_CompotePsi) | Out-Null
    } catch {}
}
Remove-Variable _CompoteCmd, _CompotePsi, _CompoteQuote -ErrorAction SilentlyContinue
