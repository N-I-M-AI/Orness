<#
.SYNOPSIS
    Installs prebuilt ORNESS release binaries on Windows (x86_64).

.DESCRIPTION
    Downloads the official ORNESS Windows release archive (.zip) and SHA256SUMS.txt,
    verifies SHA-256 checksum integrity, and installs orness.exe.
    Never downloads AI model weights automatically.

.PARAMETER Version
    Release tag to install (e.g. "v0.1.0" or "latest"). Defaults to "latest".

.PARAMETER InstallDir
    Directory where orness.exe will be installed.
    Defaults to "$env:LOCALAPPDATA\Programs\orness\bin".

.PARAMETER Repo
    GitHub repository slug. Defaults to "N-I-M-AI/Orness".

.PARAMETER DryRun
    Prints detected architecture, planned URLs, and install path without downloading or modifying files.

.EXAMPLE
    .\scripts\install.ps1 -DryRun -Version v0.1.0
#>
[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$InstallDir = "",
    [string]$Repo = "N-I-M-AI/Orness",
    [switch]$DryRun
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

function Write-Info {
    param([string]$Message)
    Write-Host "[orness-install] $Message"
}

function Fail-Install {
    param([string]$Message)
    Write-Error "[orness-install] ERROR: $Message"
    exit 1
}

function Get-TargetTriple {
    $arch = $env:PROCESSOR_ARCHITECTURE
    if ([string]::IsNullOrWhiteSpace($arch)) {
        $arch = [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture.ToString()
    }
    switch -Regex ($arch.ToUpperInvariant()) {
        "^(AMD64|X64|X86_64)$" { return "x86_64-pc-windows-msvc" }
        default {
            Fail-Install "Unsupported Windows architecture '$arch'. Prebuilt binaries support x86_64. Build from source with: cargo build --release -p orness-cli"
        }
    }
}

function Normalize-Version {
    param([string]$Requested)
    if ($Requested -eq "latest") {
        $apiUrl = "https://api.github.com/repos/$Repo/releases/latest"
        $release = Invoke-RestMethod -Uri $apiUrl -Headers @{ "User-Agent" = "orness-installer" }
        if (-not $release.tag_name) {
            Fail-Install "Failed to resolve latest release tag from $apiUrl. Pass -Version vX.Y.Z explicitly."
        }
        return [string]$release.tag_name
    }
    if ($Requested.StartsWith("v")) {
        return $Requested
    }
    return "v$Requested"
}

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $InstallDir = Join-Path $env:LOCALAPPDATA "Programs\orness\bin"
    } else {
        $InstallDir = Join-Path $HOME ".local\bin"
    }
}

$target = Get-TargetTriple

if ($DryRun) {
    if ($Version -eq "latest") {
        $displayVersion = "<latest-release-tag>"
    } elseif ($Version.StartsWith("v")) {
        $displayVersion = $Version
    } else {
        $displayVersion = "v$Version"
    }
    $archiveName = "orness-$displayVersion-$target.zip"
    $baseUrl = "https://github.com/$Repo/releases/download/$displayVersion"

    Write-Info "Dry run mode — no files will be downloaded or modified."
    Write-Info "Repository:      $Repo"
    Write-Info "Detected target: $target"
    Write-Info "Version:         $displayVersion"
    Write-Info "Archive URL:     $baseUrl/$archiveName"
    Write-Info "Checksums URL:   $baseUrl/SHA256SUMS.txt"
    Write-Info "Install path:    $(Join-Path $InstallDir 'orness.exe')"
    Write-Info "Model weights:   never downloaded automatically"
    exit 0
}

$resolvedVersion = Normalize-Version -Requested $Version
$pkgName = "orness-$resolvedVersion-$target"
$archiveName = "$pkgName.zip"
$baseUrl = "https://github.com/$Repo/releases/download/$resolvedVersion"
$archiveUrl = "$baseUrl/$archiveName"
$checksumsUrl = "$baseUrl/SHA256SUMS.txt"

$tmpDir = Join-Path ([System.IO.Path]::GetTempPath()) ("orness-install-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Force -Path $tmpDir | Out-Null

try {
    $archivePath = Join-Path $tmpDir $archiveName
    $checksumsPath = Join-Path $tmpDir "SHA256SUMS.txt"

    Write-Info "Installing ORNESS $resolvedVersion ($target)"
    Write-Info "Downloading $archiveUrl"
    Invoke-WebRequest -Uri $archiveUrl -OutFile $archivePath -UseBasicParsing

    Write-Info "Downloading $checksumsUrl"
    Invoke-WebRequest -Uri $checksumsUrl -OutFile $checksumsPath -UseBasicParsing

    $expectedHash = $null
    foreach ($line in Get-Content -Path $checksumsPath) {
        $trimmed = $line.Trim()
        if ([string]::IsNullOrWhiteSpace($trimmed)) { continue }
        $parts = $trimmed -split "\s+", 2
        if ($parts.Length -eq 2) {
            $entryName = $parts[1].TrimStart("*")
            if ($entryName -eq $archiveName) {
                $expectedHash = $parts[0].ToLowerInvariant()
                break
            }
        }
    }

    if (-not $expectedHash) {
        Fail-Install "Checksum entry for $archiveName not found in SHA256SUMS.txt"
    }

    $actualHash = (Get-FileHash -Path $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actualHash -ne $expectedHash) {
        Fail-Install "SHA-256 checksum mismatch for $archiveName! Expected $expectedHash, got $actualHash"
    }
    Write-Info "SHA-256 verified ($actualHash)"

    $extractDir = Join-Path $tmpDir "extract"
    Expand-Archive -Path $archivePath -DestinationPath $extractDir -Force

    $extractedBin = Join-Path $extractDir "$pkgName\orness.exe"
    if (-not (Test-Path -Path $extractedBin -PathType Leaf)) {
        Fail-Install "Expected binary not found in archive: $pkgName\orness.exe"
    }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    $destBin = Join-Path $InstallDir "orness.exe"
    Copy-Item -Path $extractedBin -Destination $destBin -Force

    Write-Info "Installed ORNESS to $destBin"

    $pathEntries = ($env:Path -split ";") | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }
    if (-not ($pathEntries -contains $InstallDir)) {
        Write-Info "NOTE: $InstallDir is not currently in your PATH."
        Write-Info "Add it via System Environment Variables or run in PowerShell:"
        Write-Info "  `$env:Path = `"$InstallDir;`$env:Path`""
    }

    Write-Info "Next steps:"
    Write-Info "  1. Verify installation:   & `"$destBin`" --version"
    Write-Info "  2. Run diagnostics:       & `"$destBin`" doctor"
    Write-Info "  3. Offline smoke check:   & `"$destBin`" --provider mock doctor"
    Write-Info "  4. Local models (manual): ORNESS never downloads model weights automatically."
    Write-Info "     Pull NIM-2 Coder 7B manually when ready:"
    Write-Info "       ollama pull hf.co/NIM-AI/NIM-2-Coder-7B:Q4_K_M"
}
finally {
    if (Test-Path -Path $tmpDir) {
        Remove-Item -Recurse -Force -Path $tmpDir
    }
}
