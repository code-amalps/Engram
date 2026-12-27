<#
.SYNOPSIS
    Engram Installer & Uninstaller for Windows (PowerShell 5.1+ / PowerShell 7+)
.DESCRIPTION
    Downloads the requested Engram Windows x64 release archive from GitHub Releases,
    verifies its SHA-256 checksum against SHA256SUMS fail-closed, runs a staged smoke test,
    and safely installs, upgrades, or uninstalls engram.exe without corrupting an existing
    installation.

    Never modifies Windows PowerShell execution policies.
.PARAMETER Version
    Release version to install (e.g. "v1.6.1" or "1.6.1"). Defaults to "latest".
    May also be supplied via $env:ENGRAM_VERSION.
.PARAMETER InstallDir
    Target directory for engram.exe. Defaults to "$env:LOCALAPPDATA\Programs\Engram\bin"
    or $env:ENGRAM_INSTALL_DIR.
.PARAMETER Token
    Optional GitHub personal access token for private repositories or higher API rate limits.
    May also be supplied via $env:GITHUB_TOKEN. Never echoed or logged.
.PARAMETER Repo
    GitHub repository in "owner/name" format. Defaults to "code-amalps/Engram".
.PARAMETER NoPathUpdate
    Skip modifying the User PATH environment variable (useful for portable/isolated installs).
.PARAMETER PrependPath
    Place InstallDir at the front of User PATH when another engram.exe would otherwise shadow it.
.PARAMETER Uninstall
    Remove engram.exe from InstallDir (and remove InstallDir from User PATH unless -NoPathUpdate).
.EXAMPLE
    # Quick install (latest stable)
    & ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1)))
.EXAMPLE
    # Pinned version
    & ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Version v1.6.1
.EXAMPLE
    # Custom directory
    & ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -InstallDir "$env:USERPROFILE\tools\engram"
#>
[CmdletBinding()]
param(
    [string]$Version = "latest",
    [string]$InstallDir = "",
    [string]$Token = "",
    [string]$Repo = "code-amalps/Engram",
    [switch]$NoPathUpdate,
    [switch]$PrependPath,
    [switch]$Uninstall
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
} catch {}

function Normalize-PathEntry {
    param([string]$PathValue)
    if ([string]::IsNullOrWhiteSpace($PathValue)) { return "" }
    $cleaned = $PathValue.Trim().Trim('"')
    if ([string]::IsNullOrWhiteSpace($cleaned)) { return "" }
    $expanded = [Environment]::ExpandEnvironmentVariables($cleaned)
    try {
        $full = [System.IO.Path]::GetFullPath($expanded)
    } catch {
        $full = $expanded
    }
    return $full.TrimEnd('\', '/')
}

function Send-EnvironmentChangeBroadcast {
    try {
        if (-not ([System.Management.Automation.PSTypeName]'EngramWin32Broadcast').Type) {
            $csharpDefinition = 'using System; using System.Runtime.InteropServices; public class EngramWin32Broadcast { [DllImport("user32.dll", SetLastError = true, CharSet = CharSet.Auto)] public static extern IntPtr SendMessageTimeout(IntPtr hWnd, uint Msg, UIntPtr wParam, string lParam, uint fuFlags, uint uTimeout, out UIntPtr lpdwResult); }'
            Add-Type -TypeDefinition $csharpDefinition -ErrorAction Stop
        }
        $result = [UIntPtr]::Zero
        [EngramWin32Broadcast]::SendMessageTimeout([IntPtr]0xffff, 0x001A, [UIntPtr]::Zero, "Environment", 0x0002, 3000, [ref]$result) | Out-Null
    } catch {
        # Non-fatal on headless/restricted hosts
    }
}

function Get-RawUserPathInfo {
    $regKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $false)
    try {
        if (-not $regKey) {
            return @{ Value = ""; Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString }
        }
        $raw = $regKey.GetValue("Path", "", [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        $kind = try { $regKey.GetValueKind("Path") } catch { [Microsoft.Win32.RegistryValueKind]::ExpandString }
        return @{ Value = [string]$raw; Kind = $kind }
    } finally {
        if ($regKey) { $regKey.Dispose() }
    }
}

function Set-RawUserPath {
    param(
        [string]$NewValue,
        [Microsoft.Win32.RegistryValueKind]$Kind = [Microsoft.Win32.RegistryValueKind]::ExpandString
    )
    $regKey = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey("Environment", $true)
    if (-not $regKey) {
        throw "Could not open HKCU:\Environment to update User PATH. Use -NoPathUpdate and add the directory to PATH manually."
    }
    try {
        $regKey.SetValue("Path", $NewValue, $Kind)
    } finally {
        $regKey.Dispose()
    }
}

function Get-RunningEngramLockers {
    param([string]$TargetBinPath)
    $normTarget = Normalize-PathEntry $TargetBinPath
    $matches = @()
    $procs = Get-Process -Name "engram" -ErrorAction SilentlyContinue
    foreach ($p in $procs) {
        $procPath = ""
        try { $procPath = $p.Path } catch { $procPath = "" }
        if ([string]::IsNullOrWhiteSpace($procPath)) {
            if (Test-Path -LiteralPath $TargetBinPath) {
                $matches += "PID $($p.Id) (path unavailable)"
            }
        } elseif ((Normalize-PathEntry $procPath).Equals($normTarget, [System.StringComparison]::OrdinalIgnoreCase)) {
            $matches += "PID $($p.Id) ($procPath)"
        }
    }
    return $matches
}

function Find-EngramOnPath {
    param([string]$PathString)
    $found = @()
    $seen = @{}
    foreach ($entry in ($PathString -split ";")) {
        $normDir = Normalize-PathEntry $entry
        if ([string]::IsNullOrWhiteSpace($normDir)) { continue }
        $candidate = [System.IO.Path]::Combine($normDir, "engram.exe")
        if (Test-Path -LiteralPath $candidate) {
            $key = $candidate.ToLowerInvariant()
            if (-not $seen.ContainsKey($key)) {
                $seen[$key] = $true
                $found += $candidate
            }
        }
    }
    return $found
}

function Get-EngramBinarySummary {
    param([string]$BinPath)
    try {
        $out = & $BinPath --version 2>&1
        if ($LASTEXITCODE -eq 0 -and $out) {
            return ([string]($out | Select-Object -First 1)).Trim()
        }
    } catch {}
    return "version unknown"
}

function Update-UserPathEntry {
    param(
        [string]$NormalizedDir,
        [switch]$Remove,
        [switch]$Prepend
    )
    $info = Get-RawUserPathInfo
    $rawEntries = @($info.Value -split ";" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
    $filtered = @()
    $alreadyPresent = $false

    foreach ($e in $rawEntries) {
        if ((Normalize-PathEntry $e).Equals($NormalizedDir, [System.StringComparison]::OrdinalIgnoreCase)) {
            $alreadyPresent = $true
            if (-not $Remove -and -not $Prepend) {
                $filtered += $e
            }
        } else {
            $filtered += $e
        }
    }

    if ($Remove) {
        if (-not $alreadyPresent) { return @{ Changed = $false; AlreadyPresent = $false } }
        Set-RawUserPath -NewValue ($filtered -join ";") -Kind $info.Kind
        Send-EnvironmentChangeBroadcast
        return @{ Changed = $true; AlreadyPresent = $true }
    }

    if ($Prepend) {
        $updated = @($NormalizedDir) + $filtered
        $newVal = $updated -join ";"
        $changed = ($newVal -ne $info.Value)
        if ($changed) {
            Set-RawUserPath -NewValue $newVal -Kind $info.Kind
            Send-EnvironmentChangeBroadcast
        }
        return @{ Changed = $changed; AlreadyPresent = $alreadyPresent }
    }

    if ($alreadyPresent) {
        return @{ Changed = $false; AlreadyPresent = $true }
    }
    $updated = $filtered + @($NormalizedDir)
    Set-RawUserPath -NewValue ($updated -join ";") -Kind $info.Kind
    Send-EnvironmentChangeBroadcast
    return @{ Changed = $true; AlreadyPresent = $false }
}

# Validate repository slug
$Repo = $Repo.Trim()
if ($Repo -notmatch '^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$') {
    throw "Invalid -Repo value '$Repo'. Expected GitHub 'owner/name' format (for example: code-amalps/Engram)."
}

# Resolve target architecture
if (-not [Environment]::Is64BitOperatingSystem) {
    throw "Engram Windows prebuilt binaries currently require 64-bit Windows (x86_64). Build from source on 32-bit systems."
}
$TargetTriple = "x86_64-pc-windows-msvc"

# Resolve target directory
if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    if (-not [string]::IsNullOrWhiteSpace($env:ENGRAM_INSTALL_DIR)) {
        $InstallDir = $env:ENGRAM_INSTALL_DIR
    } elseif (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        $InstallDir = [System.IO.Path]::Combine($env:LOCALAPPDATA, "Programs", "Engram", "bin")
    } else {
        throw "Could not determine default install directory because LOCALAPPDATA is unset. Pass -InstallDir <path> explicitly."
    }
}
$InstallDir = Normalize-PathEntry $InstallDir
if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    throw "Invalid -InstallDir value. Supply a valid writable directory path."
}
$DestBin = [System.IO.Path]::Combine($InstallDir, "engram.exe")

# Resolve version (explicit parameter > ENGRAM_VERSION env > latest)
if (-not $PSBoundParameters.ContainsKey('Version') -and -not [string]::IsNullOrWhiteSpace($env:ENGRAM_VERSION)) {
    $Version = $env:ENGRAM_VERSION
}
$Version = $Version.Trim()
if ($Version -ne "latest" -and $Version -notmatch '^v?[0-9]+\.[0-9]+\.[0-9]+([+-][0-9A-Za-z.-]+)?$') {
    throw "Invalid -Version value '$Version'. Use 'latest' or a semantic version such as 'v1.6.1' or '1.6.1'."
}

# Resolve GitHub token safely (never echoed or logged)
$AuthToken = if (-not [string]::IsNullOrWhiteSpace($Token)) {
    $Token
} elseif (-not [string]::IsNullOrWhiteSpace($env:GITHUB_TOKEN)) {
    $env:GITHUB_TOKEN
} else {
    ""
}

Write-Host "======================================================" -ForegroundColor Cyan
Write-Host "Engram Installer for Windows" -ForegroundColor Cyan
Write-Host "======================================================" -ForegroundColor Cyan

# ── Uninstall Mode ───────────────────────────────────────────────────────
if ($Uninstall) {
    Write-Host "Uninstalling Engram from: $InstallDir" -ForegroundColor Yellow

    $lockers = @(Get-RunningEngramLockers -TargetBinPath $DestBin)
    if ($lockers.Count -gt 0) {
        $lockerText = $lockers -join ", "
        throw "Cannot uninstall while $DestBin is running ($lockerText). Close active terminals, IDE sessions, or MCP servers using Engram and retry."
    }

    $removedBin = $false
    if (Test-Path -LiteralPath $DestBin) {
        try {
            Remove-Item -LiteralPath $DestBin -Force -ErrorAction Stop
            $removedBin = $true
            Write-Host "Removed $DestBin" -ForegroundColor Green
        } catch {
            throw "Failed to remove ${DestBin}: $($_.Exception.Message). Check directory permissions and ensure no process holds the file open."
        }
    } else {
        Write-Host "No engram.exe found at $DestBin." -ForegroundColor DarkGray
    }

    $backupPath = [System.IO.Path]::Combine($InstallDir, "engram.exe.bak")
    if (Test-Path -LiteralPath $backupPath) {
        Remove-Item -LiteralPath $backupPath -Force -ErrorAction SilentlyContinue
    }

    if ((Test-Path -LiteralPath $InstallDir) -and (@(Get-ChildItem -LiteralPath $InstallDir -Force -ErrorAction SilentlyContinue).Count -eq 0)) {
        Remove-Item -LiteralPath $InstallDir -Force -ErrorAction SilentlyContinue
        Write-Host "Removed empty directory $InstallDir" -ForegroundColor DarkGray
    }

    if (-not $NoPathUpdate) {
        $pathResult = Update-UserPathEntry -NormalizedDir $InstallDir -Remove
        if ($pathResult.Changed) {
            Write-Host "Removed $InstallDir from User PATH." -ForegroundColor Green
        }
        $currentEntries = @($env:PATH -split ";" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) -and -not (Normalize-PathEntry $_).Equals($InstallDir, [System.StringComparison]::OrdinalIgnoreCase) })
        $env:PATH = $currentEntries -join ";"
    }

    $remaining = @(Find-EngramOnPath -PathString $env:PATH)
    if ($remaining.Count -gt 0) {
        Write-Host "Note: Another engram.exe still exists on PATH:" -ForegroundColor Yellow
        foreach ($r in $remaining) {
            Write-Host "  - $r ($(Get-EngramBinarySummary $r))" -ForegroundColor Yellow
        }
    }

    if ($removedBin) {
        Write-Host "Engram uninstalled. Repository .engram/ folders and user cache (%LOCALAPPDATA%\Engram\cache) were preserved." -ForegroundColor Green
    } else {
        Write-Host "Uninstall completed (nothing to remove at $DestBin)." -ForegroundColor DarkGray
    }
    return
}

Write-Host "[Privacy & Local Governance Guarantee]" -ForegroundColor Green
Write-Host "  * 100% Local-First: Analysis and boundaries run strictly on your machine." -ForegroundColor DarkGray
Write-Host "  * Zero Exfiltration: Never uploads code, diffs, or prompts to any server." -ForegroundColor DarkGray
Write-Host "  * Zero Telemetry: No background tracking, usage beacons, or analytics." -ForegroundColor DarkGray
Write-Host "------------------------------------------------------" -ForegroundColor DarkGray

# 1. Pre-flight In-Use Check (scoped to target executable path)
$lockers = @(Get-RunningEngramLockers -TargetBinPath $DestBin)
if ($lockers.Count -gt 0) {
    $lockerText = $lockers -join ", "
    throw "Engram is currently running at $DestBin ($lockerText).`nUpgrades cannot replace an active executable. Close active terminals, IDE sessions, or MCP servers using this binary and rerun the installer.`nExisting installation preserved."
}

# 2. Verify Target Directory Is Writable Before Downloading
try {
    if (-not (Test-Path -LiteralPath $InstallDir)) {
        New-Item -ItemType Directory -Path $InstallDir -Force -ErrorAction Stop | Out-Null
    }
    $probeFile = [System.IO.Path]::Combine($InstallDir, ".engram_write_probe_" + [System.Guid]::NewGuid().ToString("N"))
    [System.IO.File]::WriteAllBytes($probeFile, @())
    Remove-Item -LiteralPath $probeFile -Force -ErrorAction SilentlyContinue
} catch {
    throw "Cannot write to install directory '$InstallDir': $($_.Exception.Message)`nChoose a user-writable directory (for example: -InstallDir `"`$env:LOCALAPPDATA\Programs\Engram\bin`") or run with appropriate permissions."
}

# 3. Resolve Release Metadata (Fail-Closed — never silently downgrade to a hardcoded tag)
$NormalizedTag = if ($Version -eq "latest") { "" } elseif ($Version.StartsWith("v")) { $Version } else { "v$Version" }
$ApiUrl = if ($Version -eq "latest") {
    "https://api.github.com/repos/$Repo/releases/latest"
} else {
    "https://api.github.com/repos/$Repo/releases/tags/$NormalizedTag"
}

Write-Host "Resolving release ($Version)..." -ForegroundColor Yellow

$Headers = @{
    "User-Agent" = "Engram-Installer-PowerShell"
    "Accept"     = "application/vnd.github.v3+json"
}
if (-not [string]::IsNullOrWhiteSpace($AuthToken)) {
    $Headers["Authorization"] = "Bearer $AuthToken"
}

$Tag = ""
$ZipAssetUrl = ""
$SumsAssetUrl = ""
$ApiResolved = $false

try {
    $Release = Invoke-RestMethod -Uri $ApiUrl -Headers $Headers -UseBasicParsing -ErrorAction Stop
    $ApiResolved = $true
    $Tag = [string]$Release.tag_name
    if ([string]::IsNullOrWhiteSpace($Tag)) {
        throw "Release metadata did not include a tag_name."
    }
    $ExpectedZipName = "engram-$Tag-$TargetTriple.zip"
    $ZipAsset = $Release.assets | Where-Object { $_.name -eq $ExpectedZipName } | Select-Object -First 1
    $SumsAsset = $Release.assets | Where-Object { $_.name -eq "SHA256SUMS" } | Select-Object -First 1

    if (-not $ZipAsset) {
        throw "Release $Tag does not contain '$ExpectedZipName'. Verify the requested version exists at https://github.com/$Repo/releases/tag/$Tag"
    }
    if (-not $SumsAsset) {
        throw "Integrity verification failed: Release $Tag is missing SHA256SUMS. Refusing to install an unverified artifact."
    }

    $ZipAssetUrl = if (-not [string]::IsNullOrWhiteSpace($AuthToken)) { $ZipAsset.url } else { $ZipAsset.browser_download_url }
    $SumsAssetUrl = if (-not [string]::IsNullOrWhiteSpace($AuthToken)) { $SumsAsset.url } else { $SumsAsset.browser_download_url }
} catch {
    $errMsg = $_.Exception.Message
    # Fail immediately on integrity/missing-asset errors or explicit 401/404 from API
    if ($ApiResolved -or $errMsg -match "missing SHA256SUMS|does not contain") {
        throw
    }
    if ($errMsg -match "\(401\)") {
        throw "GitHub API authentication failed (HTTP 401). Verify your GITHUB_TOKEN is valid and has repository read access."
    }
    if ($errMsg -match "\(404\)" -and $Version -ne "latest") {
        throw "Release '$NormalizedTag' was not found at https://github.com/$Repo/releases/tag/$NormalizedTag. Check available versions at https://github.com/$Repo/releases"
    }

    Write-Host "GitHub REST API unavailable ($errMsg). Trying direct release resolver..." -ForegroundColor Yellow
    if ($Version -eq "latest") {
        try {
            $webReq = [System.Net.HttpWebRequest]::Create("https://github.com/$Repo/releases/latest")
            $webReq.AllowAutoRedirect = $false
            $webReq.UserAgent = "Engram-Installer-PowerShell"
            $webReq.Timeout = 15000
            $webResp = $webReq.GetResponse()
            $redirectLocation = $webResp.GetResponseHeader("Location")
            $webResp.Close()
            if ($redirectLocation -match "/releases/tag/(v?[0-9A-Za-z.\-]+)$") {
                $Tag = $Matches[1]
            }
        } catch {
            $Tag = ""
        }
        if ([string]::IsNullOrWhiteSpace($Tag)) {
            throw "Could not resolve the latest release from GitHub (network error or API rate limit).`nRetry with a pinned version (-Version v1.6.1), set `$env:GITHUB_TOKEN, or download manually from https://github.com/$Repo/releases"
        }
    } else {
        $Tag = $NormalizedTag
    }
}

$ZipName = "engram-$Tag-$TargetTriple.zip"
if ([string]::IsNullOrWhiteSpace($ZipAssetUrl)) {
    $ZipAssetUrl = "https://github.com/$Repo/releases/download/$Tag/$ZipName"
}
if ([string]::IsNullOrWhiteSpace($SumsAssetUrl)) {
    $SumsAssetUrl = "https://github.com/$Repo/releases/download/$Tag/SHA256SUMS"
}

Write-Host "Found release: $Tag" -ForegroundColor Green

# 4. Download & Fail-Closed SHA-256 Checksum Verification
$TempDir = [System.IO.Path]::Combine([System.IO.Path]::GetTempPath(), "engram_install_" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TempDir -Force | Out-Null
$StagedDestBin = [System.IO.Path]::Combine($InstallDir, ".engram.exe.new." + [System.Guid]::NewGuid().ToString("N"))
$BackupBin = [System.IO.Path]::Combine($InstallDir, "engram.exe.bak")

try {
    $TempZip = [System.IO.Path]::Combine($TempDir, $ZipName)
    $TempSums = [System.IO.Path]::Combine($TempDir, "SHA256SUMS")

    $DownloadHeaders = @{ "User-Agent" = "Engram-Installer-PowerShell" }
    if (-not [string]::IsNullOrWhiteSpace($AuthToken)) {
        $DownloadHeaders["Authorization"] = "Bearer $AuthToken"
        $DownloadHeaders["Accept"] = "application/octet-stream"
    }

    Write-Host "Downloading $ZipName..." -ForegroundColor Cyan
    try {
        Invoke-WebRequest -Uri $ZipAssetUrl -Headers $DownloadHeaders -OutFile $TempZip -UseBasicParsing -ErrorAction Stop
    } catch {
        throw "Download failed for '$ZipName': $($_.Exception.Message)`nCheck network connectivity, proxy settings, or release URL (https://github.com/$Repo/releases/tag/$Tag). Existing installation preserved."
    }

    Write-Host "Downloading SHA256SUMS..." -ForegroundColor Cyan
    try {
        Invoke-WebRequest -Uri $SumsAssetUrl -Headers $DownloadHeaders -OutFile $TempSums -UseBasicParsing -ErrorAction Stop
    } catch {
        throw "Integrity verification failed: could not download SHA256SUMS ($($_.Exception.Message)).`nRefusing to install an unverified artifact. Existing installation preserved."
    }

    Write-Host "Verifying SHA-256 checksum..." -ForegroundColor Cyan
    $EscapedZip = [regex]::Escape($ZipName)
    $LinePattern = "^\s*([0-9a-fA-F]{64})\s+\*?(\./)?$EscapedZip\s*$"
    $MatchingLines = @(Get-Content -LiteralPath $TempSums -ErrorAction Stop | Where-Object { $_ -match $LinePattern })

    if ($MatchingLines.Count -eq 0) {
        throw "Integrity verification failed: no SHA-256 entry for '$ZipName' found in SHA256SUMS.`nRefusing to install an unverified artifact. Existing installation preserved."
    }
    if ($MatchingLines.Count -gt 1) {
        throw "Integrity verification failed: duplicate SHA-256 entries for '$ZipName' found in SHA256SUMS.`nManifest may be corrupt. Refusing to install. Existing installation preserved."
    }

    $null = $MatchingLines[0] -match $LinePattern
    $ExpectedHash = $Matches[1].ToLowerInvariant()
    $ActualHash = (Get-FileHash -LiteralPath $TempZip -Algorithm SHA256).Hash.ToLowerInvariant()

    if ($ExpectedHash -ne $ActualHash) {
        throw "Integrity verification failed: SHA-256 mismatch for '$ZipName'!`nExpected: $ExpectedHash`nActual:   $ActualHash`nRefusing to install a corrupted or tampered binary. Existing installation preserved."
    }
    Write-Host "Checksum verified ($ActualHash)" -ForegroundColor Green

    # 5. Staged Extraction & Pre-Installation Smoke Test
    $StagingDir = [System.IO.Path]::Combine($TempDir, "staged")
    New-Item -ItemType Directory -Path $StagingDir -Force | Out-Null
    try {
        Expand-Archive -LiteralPath $TempZip -DestinationPath $StagingDir -Force -ErrorAction Stop
    } catch {
        throw "Extraction failed for '$ZipName': $($_.Exception.Message). Existing installation preserved."
    }

    $ExtractedBin = [System.IO.Path]::Combine($StagingDir, "engram.exe")
    if (-not (Test-Path -LiteralPath $ExtractedBin)) {
        $Found = Get-ChildItem -LiteralPath $StagingDir -Filter "engram.exe" -Recurse | Select-Object -First 1
        if ($Found) { $ExtractedBin = $Found.FullName }
    }
    if (-not (Test-Path -LiteralPath $ExtractedBin)) {
        throw "Extraction failed: 'engram.exe' was not found inside '$ZipName'. Existing installation preserved."
    }

    Write-Host "Verifying staged binary..." -ForegroundColor Cyan
    $StagedVersionOutput = & $ExtractedBin --version 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "Staged binary verification failed (exit code $LASTEXITCODE): $StagedVersionOutput`nAborting installation. Existing installation preserved."
    }

    # 6. Atomic-Style Replacement with Rollback
    $HadExisting = Test-Path -LiteralPath $DestBin
    $PreviousSummary = if ($HadExisting) { Get-EngramBinarySummary $DestBin } else { "" }

    Copy-Item -LiteralPath $ExtractedBin -Destination $StagedDestBin -Force -ErrorAction Stop
    if ($HadExisting) {
        if (Test-Path -LiteralPath $BackupBin) {
            Remove-Item -LiteralPath $BackupBin -Force -ErrorAction Stop
        }
        Move-Item -LiteralPath $DestBin -Destination $BackupBin -Force -ErrorAction Stop
    }

    try {
        Move-Item -LiteralPath $StagedDestBin -Destination $DestBin -Force -ErrorAction Stop
        if ($HadExisting -and (Test-Path -LiteralPath $BackupBin)) {
            Remove-Item -LiteralPath $BackupBin -Force -ErrorAction SilentlyContinue
        }
        if ($HadExisting) {
            Write-Host "Updated engram.exe ($PreviousSummary -> $((@($StagedVersionOutput) | Select-Object -First 1)))" -ForegroundColor Green
        } else {
            Write-Host "Installed engram.exe successfully" -ForegroundColor Green
        }
    } catch {
        if ($HadExisting -and (Test-Path -LiteralPath $BackupBin) -and -not (Test-Path -LiteralPath $DestBin)) {
            Move-Item -LiteralPath $BackupBin -Destination $DestBin -Force -ErrorAction SilentlyContinue
            throw "Installation failed: $($_.Exception.Message)`nRolled back to the previous working binary at $DestBin."
        }
        throw "Installation failed: $($_.Exception.Message)"
    }

    # 7. User PATH Handling & Conflict Detection
    $PathChanged = $false
    if (-not $NoPathUpdate) {
        $pathUpdate = Update-UserPathEntry -NormalizedDir $InstallDir -Prepend:$PrependPath
        $PathChanged = $pathUpdate.Changed
        if ($PathChanged) {
            $verb = if ($PrependPath) { "Placed at front of" } else { "Added" }
            Write-Host "$verb User PATH: $InstallDir" -ForegroundColor Green
        } else {
            Write-Host "User PATH already contains: $InstallDir" -ForegroundColor DarkGray
        }

        $currentEntries = @($env:PATH -split ";" | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
        if ($PrependPath) {
            $filteredCurrent = @($currentEntries | Where-Object { -not (Normalize-PathEntry $_).Equals($InstallDir, [System.StringComparison]::OrdinalIgnoreCase) })
            $env:PATH = (@($InstallDir) + $filteredCurrent) -join ";"
        } else {
            $inCurrent = $false
            foreach ($ce in $currentEntries) {
                if ((Normalize-PathEntry $ce).Equals($InstallDir, [System.StringComparison]::OrdinalIgnoreCase)) { $inCurrent = $true; break }
            }
            if (-not $inCurrent) {
                $env:PATH = ($currentEntries + @($InstallDir)) -join ";"
            }
        }
    } else {
        Write-Host "Skipped User PATH update (-NoPathUpdate)." -ForegroundColor Yellow
    }

    if (-not $NoPathUpdate) {
        # Check effective precedence in User + Machine PATH (mirrors a newly opened terminal)
        $effectiveNewTermPath = (@(
            [Environment]::GetEnvironmentVariable("Path", "Machine"),
            [Environment]::GetEnvironmentVariable("Path", "User")
        ) | Where-Object { -not [string]::IsNullOrWhiteSpace($_) }) -join ";"
        $allBins = @(Find-EngramOnPath -PathString $effectiveNewTermPath)
        $shadowing = @()
        foreach ($b in $allBins) {
            if ((Normalize-PathEntry $b).Equals((Normalize-PathEntry $DestBin), [System.StringComparison]::OrdinalIgnoreCase)) {
                break
            }
            $shadowing += $b
        }

        if ($shadowing.Count -gt 0) {
            Write-Host ""
            Write-Host "WARNING: Another engram.exe appears earlier on PATH and will shadow this install in new terminals:" -ForegroundColor Yellow
            foreach ($s in $shadowing) {
                Write-Host "  - $s ($(Get-EngramBinarySummary $s))" -ForegroundColor Yellow
            }
            Write-Host "  To prioritize this install, re-run with -PrependPath or remove the older copy." -ForegroundColor Yellow
        }
    }

    # 8. Final Verification & Summary
    $DefaultBinNorm = if (-not [string]::IsNullOrWhiteSpace($env:LOCALAPPDATA)) {
        Normalize-PathEntry ([System.IO.Path]::Combine($env:LOCALAPPDATA, "Programs", "Engram", "bin"))
    } else {
        ""
    }
    $UninstallArgs = if ($InstallDir.Equals($DefaultBinNorm, [System.StringComparison]::OrdinalIgnoreCase)) {
        "-Uninstall"
    } else {
        "-Uninstall -InstallDir `"$InstallDir`""
    }
    Write-Host "------------------------------------------------------" -ForegroundColor DarkGray
    Write-Host "Installed Engram $Tag" -ForegroundColor Green
    Write-Host "  Version:  $(Get-EngramBinarySummary $DestBin)" -ForegroundColor White
    Write-Host "  Location: $DestBin" -ForegroundColor White
    Write-Host "  SHA-256:  $ActualHash ($ZipName)" -ForegroundColor DarkGray
    if ($NoPathUpdate) {
        Write-Host "  PATH:     unchanged (-NoPathUpdate). Run directly via `"$DestBin`" --version" -ForegroundColor Yellow
    } elseif ($PathChanged) {
        Write-Host "  PATH:     updated for User scope (open a NEW terminal to run: engram --version)" -ForegroundColor Cyan
    } else {
        Write-Host "  PATH:     already configured (open a new terminal or run: engram --version)" -ForegroundColor Cyan
    }
    Write-Host "  Uninstall: & ([scriptblock]::Create((irm https://raw.githubusercontent.com/$Repo/main/install.ps1))) $UninstallArgs" -ForegroundColor DarkGray
} finally {
    if (Test-Path -LiteralPath $StagedDestBin) {
        Remove-Item -LiteralPath $StagedDestBin -Force -ErrorAction SilentlyContinue
    }
    if (Test-Path -LiteralPath $TempDir) {
        Remove-Item -LiteralPath $TempDir -Recurse -Force -ErrorAction SilentlyContinue
    }
}
