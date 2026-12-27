<#
.SYNOPSIS
    Automated End-to-End Safety and UX Verification Suite for Engram Installers
.DESCRIPTION
    Executes the real install.ps1 script inside isolated temp sandboxes using -NoPathUpdate
    and child-scope HTTP stubs (zero network calls, zero mutation of real User PATH or installs).
    Also preserves install.sh static contract checks.
#>

$ErrorActionPreference = "Stop"
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RepoRoot = Split-Path -Parent $ScriptDir
$InstallerPath = Join-Path $RepoRoot "install.ps1"
$InstallShPath = Join-Path $RepoRoot "install.sh"

Write-Host "[TEST] Running Engram Installer Safety & UX Test Suite" -ForegroundColor Cyan
Write-Host "======================================================" -ForegroundColor DarkGray

$Passed = 0
$Failed = 0

function Assert-Condition {
    param([bool]$Condition, [string]$Message)
    if ($Condition) {
        Write-Host "  [PASS] $Message" -ForegroundColor Green
        $script:Passed++
    } else {
        Write-Host "  [FAIL] $Message" -ForegroundColor Red
        $script:Failed++
    }
}

$InstallerSource = Get-Content -LiteralPath $InstallerPath -Raw

# Build a deterministic valid dummy zip containing a runnable .cmd? No, Windows needs a real .exe for `& $ExtractedBin --version`.
# Use a small compiled C# stub executable built in temp so smoke-test execution is 100% genuine.
$SandboxRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("engram_inst_suite_" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $SandboxRoot -Force | Out-Null

function New-StubEngramZip {
    param(
        [string]$VersionLabel,
        [int]$ExitCode,
        [string]$ZipPath
    )
    $work = Join-Path $SandboxRoot ("stub_" + [System.Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $work -Force | Out-Null
    $exePath = Join-Path $work "engram.exe"
    $cs = "using System; class Program { static int Main(string[] args) { Console.WriteLine(""engram $VersionLabel""); return $ExitCode; } }"
    Add-Type -TypeDefinition $cs -OutputAssembly $exePath -OutputType ConsoleApplication
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
    Compress-Archive -Path $exePath -DestinationPath $ZipPath -Force
    return (Get-FileHash -LiteralPath $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Invoke-InstallerWithMock {
    param(
        [hashtable]$Params,
        [scriptblock]$MockRestMethod,
        [scriptblock]$MockWebRequest
    )
    $script:MockRest = $MockRestMethod
    $script:MockWeb = $MockWebRequest
    & {
        function Invoke-RestMethod {
            param($Uri, $Headers, [switch]$UseBasicParsing, $ErrorAction)
            & $script:MockRest $Uri $Headers
        }
        function Invoke-WebRequest {
            param($Uri, $Headers, $OutFile, [switch]$UseBasicParsing, $ErrorAction)
            & $script:MockWeb $Uri $Headers $OutFile
        }
        $sb = [scriptblock]::Create($InstallerSource)
        & $sb @Params
    }
}

function Expect-InstallerFailure {
    param(
        [string]$TestName,
        [string]$ExpectedPattern,
        [hashtable]$Params,
        [scriptblock]$MockRestMethod,
        [scriptblock]$MockWebRequest
    )
    $threw = $false
    $msg = ""
    try {
        Invoke-InstallerWithMock -Params $Params -MockRestMethod $MockRestMethod -MockWebRequest $MockWebRequest | Out-Null
    } catch {
        $threw = $true
        $msg = $_.Exception.Message
    }
    Assert-Condition ($threw -and ($msg -match $ExpectedPattern)) "$TestName (error: $msg)"
}

try {
    # Pre-build real PE stub archives for v1.6.0, v1.6.1, and broken-exit
    $ZipV160 = Join-Path $SandboxRoot "engram-v1.6.0-x86_64-pc-windows-msvc.zip"
    $HashV160 = New-StubEngramZip -VersionLabel "1.6.0" -ExitCode 0 -ZipPath $ZipV160

    $ZipV161 = Join-Path $SandboxRoot "engram-v1.6.1-x86_64-pc-windows-msvc.zip"
    $HashV161 = New-StubEngramZip -VersionLabel "1.6.1" -ExitCode 0 -ZipPath $ZipV161

    $ZipBroken = Join-Path $SandboxRoot "engram-v1.6.2-x86_64-pc-windows-msvc.zip"
    $HashBroken = New-StubEngramZip -VersionLabel "1.6.2-broken" -ExitCode 42 -ZipPath $ZipBroken

    $MakeReleaseObj = {
        param($tag, $zipName, $includeSums)
        $assets = @(
            [PSCustomObject]@{ name = $zipName; url = "https://mock.local/api/$zipName"; browser_download_url = "https://mock.local/dl/$zipName" }
        )
        if ($includeSums) {
            $assets += [PSCustomObject]@{ name = "SHA256SUMS"; url = "https://mock.local/api/SHA256SUMS"; browser_download_url = "https://mock.local/dl/SHA256SUMS" }
        }
        [PSCustomObject]@{ tag_name = $tag; assets = $assets }
    }

    # ── 1. Fresh install (default latest) ───────────────────────────────
    Write-Host "`n1. Fresh install (latest)" -ForegroundColor Yellow
    $Dir1 = Join-Path $SandboxRoot "fresh_install"
    $Sums1 = Join-Path $SandboxRoot "sums_v161.txt"
    Set-Content -LiteralPath $Sums1 -Value "$HashV161  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Invoke-InstallerWithMock -Params @{ InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS") { Copy-Item $Sums1 $out -Force } else { Copy-Item $ZipV161 $out -Force } } | Out-Null
    $Installed1 = (& (Join-Path $Dir1 "engram.exe") --version | Out-String).Trim()
    Assert-Condition ($Installed1 -eq "engram 1.6.1") "Fresh install deploys working v1.6.1 binary ($Installed1)"

    # ── 2. Upgrade v1.6.0 -> v1.6.1 ─────────────────────────────────────
    Write-Host "`n2. Upgrade (v1.6.0 -> v1.6.1)" -ForegroundColor Yellow
    $Dir2 = Join-Path $SandboxRoot "upgrade_install"
    $Sums0 = Join-Path $SandboxRoot "sums_v160.txt"
    Set-Content -LiteralPath $Sums0 -Value "$HashV160  engram-v1.6.0-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Invoke-InstallerWithMock -Params @{ Version = "v1.6.0"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.0" "engram-v1.6.0-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS") { Copy-Item $Sums0 $out -Force } else { Copy-Item $ZipV160 $out -Force } } | Out-Null
    $Before = (& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()
    Invoke-InstallerWithMock -Params @{ Version = "1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS") { Copy-Item $Sums1 $out -Force } else { Copy-Item $ZipV161 $out -Force } } | Out-Null
    $After = (& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()
    $HasBak = Test-Path -LiteralPath (Join-Path $Dir2 "engram.exe.bak")
    Assert-Condition ($Before -eq "engram 1.6.0" -and $After -eq "engram 1.6.1" -and -not $HasBak) "Upgrade v1.6.0 -> v1.6.1 clean with no leftover .bak"

    # ── 3. Binary-mode SHA256SUMS (*filename) & CRLF ────────────────────
    Write-Host "`n3. Binary-mode SHA256SUMS (*filename)" -ForegroundColor Yellow
    $Dir3 = Join-Path $SandboxRoot "star_sums"
    $SumsStar = Join-Path $SandboxRoot "sums_star.txt"
    Set-Content -LiteralPath $SumsStar -Value "$HashV161 *engram-v1.6.1-x86_64-pc-windows-msvc.zip`r`n" -Encoding ASCII
    Invoke-InstallerWithMock -Params @{ Version = "v1.6.1"; InstallDir = $Dir3; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS") { Copy-Item $SumsStar $out -Force } else { Copy-Item $ZipV161 $out -Force } } | Out-Null
    Assert-Condition (Test-Path -LiteralPath (Join-Path $Dir3 "engram.exe")) "Binary-mode '*filename' SHA256SUMS accepted"

    # ── 4. Checksum mismatch fails closed & preserves existing binary ───
    Write-Host "`n4. Checksum mismatch (fail-closed)" -ForegroundColor Yellow
    $BadSums = Join-Path $SandboxRoot "sums_bad.txt"
    Set-Content -LiteralPath $BadSums -Value ("0" * 64 + "  engram-v1.6.1-x86_64-pc-windows-msvc.zip") -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects SHA-256 mismatch" -ExpectedPattern "SHA-256 mismatch" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS") { Copy-Item $BadSums $out -Force } else { Copy-Item $ZipV160 $out -Force } }
    Assert-Condition (((& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()) -eq "engram 1.6.1") "Existing binary preserved after checksum mismatch"

    # ── 5. Missing SHA256SUMS asset rejected ────────────────────────────
    Write-Host "`n5. Missing SHA256SUMS asset (fail-closed)" -ForegroundColor Yellow
    Expect-InstallerFailure -TestName "Rejects release without SHA256SUMS" -ExpectedPattern "missing SHA256SUMS" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $false } `
        -MockWebRequest { param($u, $h, $out) }

    # ── 6. Duplicate SHA256SUMS entries rejected ────────────────────────
    Write-Host "`n6. Duplicate SHA256SUMS entries (fail-closed)" -ForegroundColor Yellow
    $DupSums = Join-Path $SandboxRoot "sums_dup.txt"
    Set-Content -LiteralPath $DupSums -Value "$HashV161  engram-v1.6.1-x86_64-pc-windows-msvc.zip`n$HashV160  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects duplicate manifest entries" -ExpectedPattern "duplicate SHA-256" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS") { Copy-Item $DupSums $out -Force } else { Copy-Item $ZipV161 $out -Force } }

    # ── 7. Network interruption fails cleanly & preserves existing ──────
    Write-Host "`n7. Network interruption during download" -ForegroundColor Yellow
    Expect-InstallerFailure -TestName "Handles mid-download network failure" -ExpectedPattern "Download failed" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) throw "Connection reset by peer (simulated)" }
    Assert-Condition (((& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()) -eq "engram 1.6.1") "Existing binary preserved after network interruption"

    # ── 8. Broken staged binary rejected before replacing existing ──────
    Write-Host "`n8. Staged binary smoke-test failure" -ForegroundColor Yellow
    $BrokenSums = Join-Path $SandboxRoot "sums_broken.txt"
    Set-Content -LiteralPath $BrokenSums -Value "$HashBroken  engram-v1.6.2-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects staged binary returning exit 42" -ExpectedPattern "Staged binary verification failed" `
        -Params @{ Version = "v1.6.2"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.2" "engram-v1.6.2-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS") { Copy-Item $BrokenSums $out -Force } else { Copy-Item $ZipBroken $out -Force } }
    Assert-Condition (((& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()) -eq "engram 1.6.1") "Existing binary preserved after broken staged binary"

    # ── 9. Input validation & no hardcoded v1.5.2 fallback ──────────────
    Write-Host "`n9. Input validation & no v1.5.2 fallback" -ForegroundColor Yellow
    Expect-InstallerFailure -TestName "Rejects invalid -Version" -ExpectedPattern "Invalid -Version" `
        -Params @{ Version = "../../evil"; InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) }
    Expect-InstallerFailure -TestName "Rejects invalid -Repo" -ExpectedPattern "Invalid -Repo" `
        -Params @{ Repo = "not-a-slug"; InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) }
    Assert-Condition (-not $InstallerSource.Contains("v1.5.2")) "No hardcoded v1.5.2 fallback remains in install.ps1"

    # ── 10. Token redaction on HTTP 401 ─────────────────────────────────
    Write-Host "`n10. Token redaction on HTTP 401" -ForegroundColor Yellow
    $Secret = "ghp_TEST_SECRET_TOKEN_987654321"
    $err401 = ""
    try {
        Invoke-InstallerWithMock -Params @{ Version = "v1.6.1"; InstallDir = $Dir1; Token = $Secret; NoPathUpdate = $true } `
            -MockRestMethod { param($u, $h) throw "The remote server returned an error: (401) Unauthorized." } `
            -MockWebRequest { param($u, $h, $out) } | Out-Null
    } catch {
        $err401 = $_.Exception.Message
    }
    Assert-Condition (($err401 -match "HTTP 401") -and (-not $err401.Contains($Secret))) "HTTP 401 reported cleanly without leaking token"

    # ── 11. Uninstall & empty-dir cleanup (preserves non-empty dir) ─────
    Write-Host "`n11. Uninstall & directory hygiene" -ForegroundColor Yellow
    $KeepFile = Join-Path $Dir2 "keep.txt"
    Set-Content -LiteralPath $KeepFile -Value "user_file"
    Invoke-InstallerWithMock -Params @{ Uninstall = $true; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) } | Out-Null
    Assert-Condition ((-not (Test-Path -LiteralPath (Join-Path $Dir2 "engram.exe"))) -and (Test-Path -LiteralPath $KeepFile)) "Uninstall removes engram.exe while preserving unrelated files"
    Remove-Item -LiteralPath $KeepFile -Force
    Invoke-InstallerWithMock -Params @{ Uninstall = $true; InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) } | Out-Null
    Assert-Condition (-not (Test-Path -LiteralPath $Dir1)) "Uninstall removes empty install directory"

    # ── 12. Missing write permissions (file blocking InstallDir) ────────
    Write-Host "`n12. Missing/invalid write permissions" -ForegroundColor Yellow
    $BlockerFile = Join-Path $SandboxRoot "not_a_dir"
    Set-Content -LiteralPath $BlockerFile -Value "block"
    Expect-InstallerFailure -TestName "Reports actionable unwritable directory error" -ExpectedPattern "Cannot write to install directory" `
        -Params @{ Version = "v1.6.1"; InstallDir = (Join-Path $BlockerFile "sub"); NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) }

    # ── 13. PowerShell MOTW / file invocation exit code ─────────────────
    Write-Host "`n13. File invocation error exits non-zero without hanging" -ForegroundColor Yellow
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $errOut = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $InstallerPath -Version "invalid_ver" -NoPathUpdate 2>&1
        $childExit = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    Assert-Condition ($childExit -ne 0 -and ($errOut | Out-String) -match "Invalid -Version") "powershell -File exits non-zero ($childExit) with actionable error"

    # ── 14. Static install.sh contract parity ───────────────────────────
    Write-Host "`n14. install.sh parity checks" -ForegroundColor Yellow
    $ShContent = Get-Content -LiteralPath $InstallShPath -Raw
    Assert-Condition ($ShContent.Contains("--tag|--version)") -and $ShContent.Contains("get_asset_api_url()")) "install.sh flag parsing and API asset download intact"

    # ── 15. Syntax check (PS 5.1 AST parser) ────────────────────────────
    Write-Host "`n15. PowerShell AST syntax check" -ForegroundColor Yellow
    $tokens = $null; $parseErrors = $null
    $null = [System.Management.Automation.Language.Parser]::ParseFile($InstallerPath, [ref]$tokens, [ref]$parseErrors)
    Assert-Condition ($parseErrors.Count -eq 0) "install.ps1 parses cleanly with 0 AST errors"

} finally {
    if (Test-Path -LiteralPath $SandboxRoot) {
        Remove-Item -LiteralPath $SandboxRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}

Write-Host "======================================================" -ForegroundColor DarkGray
Write-Host "Test Results: $Passed Passed, $Failed Failed" -ForegroundColor $(if ($Failed -eq 0) { "Green" } else { "Red" })

if ($Failed -gt 0) {
    exit 1
}
