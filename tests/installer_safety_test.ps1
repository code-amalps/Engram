<#
.SYNOPSIS
    Automated End-to-End Safety, Security, and UX Verification Suite for Engram Installers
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

Add-Type -AssemblyName System.IO.Compression.FileSystem -ErrorAction Stop

Write-Host "[TEST] Running Engram Installer Safety & Security Test Suite" -ForegroundColor Cyan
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

function New-CraftedZip {
    param(
        [string]$ZipPath,
        [string[]]$EntryNames
    )
    if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force }
    $zip = [System.IO.Compression.ZipFile]::Open($ZipPath, [System.IO.Compression.ZipArchiveMode]::Create)
    try {
        foreach ($en in $EntryNames) {
            $entry = $zip.CreateEntry($en)
            $sw = New-Object System.IO.StreamWriter($entry.Open())
            $sw.Write("payload")
            $sw.Dispose()
        }
    } finally {
        $zip.Dispose()
    }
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
    $ZipV160 = Join-Path $SandboxRoot "engram-v1.6.0-x86_64-pc-windows-msvc.zip"
    $HashV160 = New-StubEngramZip -VersionLabel "1.6.0" -ExitCode 0 -ZipPath $ZipV160

    $ZipV161 = Join-Path $SandboxRoot "engram-v1.6.1-x86_64-pc-windows-msvc.zip"
    $HashV161 = New-StubEngramZip -VersionLabel "1.6.1" -ExitCode 0 -ZipPath $ZipV161

    $ZipBroken = Join-Path $SandboxRoot "engram-v1.6.2-x86_64-pc-windows-msvc.zip"
    $HashBroken = New-StubEngramZip -VersionLabel "1.6.2-broken" -ExitCode 42 -ZipPath $ZipBroken

    $MakeReleaseObj = {
        param($tag, $zipName, $includeSums, $zipUrlOverride = "", $sumsUrlOverride = "")
        $dlZip = if ($zipUrlOverride) { $zipUrlOverride } else { "https://github.com/code-amalps/Engram/releases/download/$tag/$zipName" }
        $dlSums = if ($sumsUrlOverride) { $sumsUrlOverride } else { "https://github.com/code-amalps/Engram/releases/download/$tag/SHA256SUMS" }
        $assets = @(
            [PSCustomObject]@{ name = $zipName; url = "https://api.github.com/repos/code-amalps/Engram/releases/assets/1"; browser_download_url = $dlZip }
        )
        if ($includeSums) {
            $assets += [PSCustomObject]@{ name = "SHA256SUMS"; url = "https://api.github.com/repos/code-amalps/Engram/releases/assets/2"; browser_download_url = $dlSums }
        }
        [PSCustomObject]@{ tag_name = $tag; assets = $assets }
    }

    # 1. Fresh install
    Write-Host "`n1. Fresh install (latest)" -ForegroundColor Yellow
    $Dir1 = Join-Path $SandboxRoot "fresh_install"
    $Sums1 = Join-Path $SandboxRoot "sums_v161.txt"
    Set-Content -LiteralPath $Sums1 -Value "$HashV161  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Invoke-InstallerWithMock -Params @{ InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $Sums1 $out -Force } else { Copy-Item $ZipV161 $out -Force } } | Out-Null
    $Installed1 = (& (Join-Path $Dir1 "engram.exe") --version | Out-String).Trim()
    Assert-Condition ($Installed1 -eq "engram 1.6.1") "Fresh install deploys working v1.6.1 binary ($Installed1)"

    # 2. Upgrade v1.6.0 -> v1.6.1
    Write-Host "`n2. Upgrade (v1.6.0 -> v1.6.1)" -ForegroundColor Yellow
    $Dir2 = Join-Path $SandboxRoot "upgrade_install"
    $Sums0 = Join-Path $SandboxRoot "sums_v160.txt"
    Set-Content -LiteralPath $Sums0 -Value "$HashV160  engram-v1.6.0-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Invoke-InstallerWithMock -Params @{ Version = "v1.6.0"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.0" "engram-v1.6.0-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $Sums0 $out -Force } else { Copy-Item $ZipV160 $out -Force } } | Out-Null
    $Before = (& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()
    Invoke-InstallerWithMock -Params @{ Version = "1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $Sums1 $out -Force } else { Copy-Item $ZipV161 $out -Force } } | Out-Null
    $After = (& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()
    Assert-Condition ($Before -eq "engram 1.6.0" -and $After -eq "engram 1.6.1" -and -not (Test-Path -LiteralPath (Join-Path $Dir2 "engram.exe.bak"))) "Upgrade v1.6.0 -> v1.6.1 clean with no leftover .bak"

    # 3. Binary-mode SHA256SUMS (*filename) & CRLF
    Write-Host "`n3. Binary-mode SHA256SUMS (*filename)" -ForegroundColor Yellow
    $Dir3 = Join-Path $SandboxRoot "star_sums"
    $SumsStar = Join-Path $SandboxRoot "sums_star.txt"
    Set-Content -LiteralPath $SumsStar -Value "$HashV161 *engram-v1.6.1-x86_64-pc-windows-msvc.zip`r`n" -Encoding ASCII
    Invoke-InstallerWithMock -Params @{ Version = "v1.6.1"; InstallDir = $Dir3; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $SumsStar $out -Force } else { Copy-Item $ZipV161 $out -Force } } | Out-Null
    Assert-Condition (Test-Path -LiteralPath (Join-Path $Dir3 "engram.exe")) "Binary-mode '*filename' SHA256SUMS accepted"

    # 4. Checksum mismatch
    Write-Host "`n4. Checksum mismatch (fail-closed)" -ForegroundColor Yellow
    $BadSums = Join-Path $SandboxRoot "sums_bad.txt"
    Set-Content -LiteralPath $BadSums -Value ("0" * 64 + "  engram-v1.6.1-x86_64-pc-windows-msvc.zip") -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects SHA-256 mismatch" -ExpectedPattern "SHA-256 mismatch" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $BadSums $out -Force } else { Copy-Item $ZipV160 $out -Force } }
    Assert-Condition (((& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()) -eq "engram 1.6.1") "Existing binary preserved after checksum mismatch"

    # 5. Missing SHA256SUMS
    Write-Host "`n5. Missing SHA256SUMS asset (fail-closed)" -ForegroundColor Yellow
    Expect-InstallerFailure -TestName "Rejects release without SHA256SUMS" -ExpectedPattern "missing SHA256SUMS" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $false } `
        -MockWebRequest { param($u, $h, $out) }

    # 6. Duplicate SHA256SUMS entries
    Write-Host "`n6. Duplicate SHA256SUMS entries (fail-closed)" -ForegroundColor Yellow
    $DupSums = Join-Path $SandboxRoot "sums_dup.txt"
    Set-Content -LiteralPath $DupSums -Value "$HashV161  engram-v1.6.1-x86_64-pc-windows-msvc.zip`n$HashV160  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects duplicate manifest entries" -ExpectedPattern "duplicate SHA-256" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $DupSums $out -Force } else { Copy-Item $ZipV161 $out -Force } }

    # 7. Network interruption
    Write-Host "`n7. Network interruption during download" -ForegroundColor Yellow
    Expect-InstallerFailure -TestName "Handles mid-download network failure" -ExpectedPattern "Download failed" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) throw "Connection reset by peer (simulated)" }
    Assert-Condition (((& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()) -eq "engram 1.6.1") "Existing binary preserved after network interruption"

    # 8. Broken staged binary
    Write-Host "`n8. Staged binary smoke-test failure" -ForegroundColor Yellow
    $BrokenSums = Join-Path $SandboxRoot "sums_broken.txt"
    Set-Content -LiteralPath $BrokenSums -Value "$HashBroken  engram-v1.6.2-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects staged binary returning exit 42" -ExpectedPattern "Staged binary verification failed" `
        -Params @{ Version = "v1.6.2"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.2" "engram-v1.6.2-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $BrokenSums $out -Force } else { Copy-Item $ZipBroken $out -Force } }
    Assert-Condition (((& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()) -eq "engram 1.6.1") "Existing binary preserved after broken staged binary"

    # 9. Input validation & no v1.5.2 fallback & drive-root guard
    Write-Host "`n9. Input validation, drive-root guard & no v1.5.2 fallback" -ForegroundColor Yellow
    Expect-InstallerFailure -TestName "Rejects invalid -Version" -ExpectedPattern "Invalid -Version" `
        -Params @{ Version = "../../evil"; InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) }
    Expect-InstallerFailure -TestName "Rejects invalid -Repo" -ExpectedPattern "Invalid -Repo" `
        -Params @{ Repo = "not-a-slug"; InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) }
    Expect-InstallerFailure -TestName "Rejects drive-root -InstallDir" -ExpectedPattern "Invalid -InstallDir" `
        -Params @{ InstallDir = "C:\"; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) }
    Assert-Condition (-not $InstallerSource.Contains("v1.5.2")) "No hardcoded v1.5.2 fallback remains in install.ps1"

    # 10. Download URL origin & HTTPS enforcement (Security S1)
    Write-Host "`n10. Download URL scheme & host allowlist" -ForegroundColor Yellow
    Expect-InstallerFailure -TestName "Rejects HTTP downgrade URL" -ExpectedPattern "expected HTTPS scheme" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true "http://github.com/code-amalps/Engram/releases/download/v1.6.1/engram-v1.6.1-x86_64-pc-windows-msvc.zip" } `
        -MockWebRequest { param($u, $h, $out) }
    Expect-InstallerFailure -TestName "Rejects unexpected download host" -ExpectedPattern "unexpected host" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true "https://evil.example/engram.zip" } `
        -MockWebRequest { param($u, $h, $out) }

    # 11. Archive traversal & corrupt archive checks (Security S2)
    Write-Host "`n11. Archive zip-slip, rooted entry, duplicate exe & corrupt zip" -ForegroundColor Yellow
    $ZipSlip = Join-Path $SandboxRoot "slip.zip"
    $HashSlip = New-CraftedZip -ZipPath $ZipSlip -EntryNames @("engram.exe", "..\escaped.txt")
    $SumsSlip = Join-Path $SandboxRoot "sums_slip.txt"
    Set-Content -LiteralPath $SumsSlip -Value "$HashSlip  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects zip-slip path traversal entry" -ExpectedPattern "path traversal" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $SumsSlip $out -Force } else { Copy-Item $ZipSlip $out -Force } }

    $ZipRooted = Join-Path $SandboxRoot "rooted.zip"
    $HashRooted = New-CraftedZip -ZipPath $ZipRooted -EntryNames @("C:\Windows\Temp\evil.exe", "engram.exe")
    $SumsRooted = Join-Path $SandboxRoot "sums_rooted.txt"
    Set-Content -LiteralPath $SumsRooted -Value "$HashRooted  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects rooted archive entry" -ExpectedPattern "unsafe rooted entry" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $SumsRooted $out -Force } else { Copy-Item $ZipRooted $out -Force } }

    $ZipDupExe = Join-Path $SandboxRoot "dupexe.zip"
    $HashDupExe = New-CraftedZip -ZipPath $ZipDupExe -EntryNames @("engram.exe", "sub/engram.exe")
    $SumsDupExe = Join-Path $SandboxRoot "sums_dupexe.txt"
    Set-Content -LiteralPath $SumsDupExe -Value "$HashDupExe  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects duplicate engram.exe in archive" -ExpectedPattern "multiple 'engram.exe'" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $SumsDupExe $out -Force } else { Copy-Item $ZipDupExe $out -Force } }

    $ZipCorrupt = Join-Path $SandboxRoot "corrupt.zip"
    Set-Content -LiteralPath $ZipCorrupt -Value "not a valid zip file" -Encoding ASCII
    $HashCorrupt = (Get-FileHash -LiteralPath $ZipCorrupt -Algorithm SHA256).Hash.ToLowerInvariant()
    $SumsCorrupt = Join-Path $SandboxRoot "sums_corrupt.txt"
    Set-Content -LiteralPath $SumsCorrupt -Value "$HashCorrupt  engram-v1.6.1-x86_64-pc-windows-msvc.zip" -Encoding ASCII
    Expect-InstallerFailure -TestName "Rejects corrupt archive cleanly" -ExpectedPattern "Extraction failed" `
        -Params @{ Version = "v1.6.1"; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
        -MockWebRequest { param($u, $h, $out) if ($u -match "SHA256SUMS|/assets/2") { Copy-Item $SumsCorrupt $out -Force } else { Copy-Item $ZipCorrupt $out -Force } }
    Assert-Condition (((& (Join-Path $Dir2 "engram.exe") --version | Out-String).Trim()) -eq "engram 1.6.1") "Existing binary preserved after corrupt archive"

    # 12. Concurrent installation mutex (Security S5)
    Write-Host "`n12. Concurrent install/uninstall mutex protection" -ForegroundColor Yellow
    $DirMutex = Join-Path $SandboxRoot "mutex_dir"
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $mHash = ([System.BitConverter]::ToString($sha.ComputeHash([System.Text.Encoding]::UTF8.GetBytes($DirMutex.ToLowerInvariant())))).Replace("-", "").Substring(0, 16)
    $sha.Dispose()
    $testMutex = New-Object System.Threading.Mutex($false, "Local\EngramInstaller_$mHash")
    $null = $testMutex.WaitOne(0)
    try {
        # Hold mutex from a separate thread/process so same-thread reentry doesn't bypass
        $psCmd = "`$m = New-Object System.Threading.Mutex(`$false, 'Local\EngramInstaller_$mHash'); try { `$null = `$m.WaitOne(0); & ([scriptblock]::Create((Get-Content -LiteralPath '$InstallerPath' -Raw))) -InstallDir '$DirMutex' -NoPathUpdate } finally { `$m.Dispose() }"
        # Release parent lock first? Better: hold lock on parent thread, run child process!
        $prevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            $mOut = & powershell.exe -NoProfile -ExecutionPolicy Bypass -Command "& ([scriptblock]::Create((Get-Content -LiteralPath '$InstallerPath' -Raw))) -InstallDir '$DirMutex' -NoPathUpdate" 2>&1
            $mExit = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $prevEap
        }
        Assert-Condition ($mExit -ne 0 -and ($mOut | Out-String) -match "already in progress") "Concurrent install blocked by per-directory mutex (exit $mExit)"
    } finally {
        $testMutex.ReleaseMutex()
        $testMutex.Dispose()
    }

    # 13. Token redaction on HTTP 401 & download error (Security S3)
    Write-Host "`n13. Token redaction on HTTP 401 and download failure" -ForegroundColor Yellow
    $Secret = "ghp_TEST_SECRET_TOKEN_987654321"
    $err401 = ""
    try {
        Invoke-InstallerWithMock -Params @{ Version = "v1.6.1"; InstallDir = $Dir1; Token = $Secret; NoPathUpdate = $true } `
            -MockRestMethod { param($u, $h) throw "The remote server returned an error: (401) Unauthorized ($Secret)." } `
            -MockWebRequest { param($u, $h, $out) } | Out-Null
    } catch { $err401 = $_.Exception.Message }
    Assert-Condition (($err401 -match "HTTP 401") -and (-not $err401.Contains($Secret))) "HTTP 401 reported cleanly without leaking token"

    $errDl = ""
    try {
        Invoke-InstallerWithMock -Params @{ Version = "v1.6.1"; InstallDir = $Dir1; Token = $Secret; NoPathUpdate = $true } `
            -MockRestMethod { param($u, $h) & $MakeReleaseObj "v1.6.1" "engram-v1.6.1-x86_64-pc-windows-msvc.zip" $true } `
            -MockWebRequest { param($u, $h, $out) throw "Header dump: Authorization: Bearer $Secret" } | Out-Null
    } catch { $errDl = $_.Exception.Message }
    Assert-Condition (($errDl -match "\[REDACTED\]") -and (-not $errDl.Contains($Secret))) "Download error redacts secret token"

    # 14. Uninstall & directory hygiene
    Write-Host "`n14. Uninstall & directory hygiene" -ForegroundColor Yellow
    $KeepFile = Join-Path $Dir2 "keep.txt"
    Set-Content -LiteralPath $KeepFile -Value "user_file"
    Invoke-InstallerWithMock -Params @{ Uninstall = $true; InstallDir = $Dir2; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) } | Out-Null
    Assert-Condition ((-not (Test-Path -LiteralPath (Join-Path $Dir2 "engram.exe"))) -and (Test-Path -LiteralPath $KeepFile)) "Uninstall removes engram.exe while preserving unrelated files"
    Invoke-InstallerWithMock -Params @{ Uninstall = $true; InstallDir = $Dir1; NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) } | Out-Null
    Assert-Condition (-not (Test-Path -LiteralPath $Dir1)) "Uninstall removes empty install directory"

    # 15. Missing write permissions
    Write-Host "`n15. Missing/invalid write permissions" -ForegroundColor Yellow
    $BlockerFile = Join-Path $SandboxRoot "not_a_dir"
    Set-Content -LiteralPath $BlockerFile -Value "block"
    Expect-InstallerFailure -TestName "Reports actionable unwritable directory error" -ExpectedPattern "Cannot write to install directory" `
        -Params @{ Version = "v1.6.1"; InstallDir = (Join-Path $BlockerFile "sub"); NoPathUpdate = $true } `
        -MockRestMethod { param($u, $h) } -MockWebRequest { param($u, $h, $out) }

    # 16. File invocation error exits non-zero
    Write-Host "`n16. File invocation error exits non-zero without hanging" -ForegroundColor Yellow
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        $errOut = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $InstallerPath -Version "invalid_ver" -NoPathUpdate 2>&1
        $childExit = $LASTEXITCODE
    } finally {
        $ErrorActionPreference = $prevEap
    }
    Assert-Condition ($childExit -ne 0 -and ($errOut | Out-String) -match "Invalid -Version") "powershell -File exits non-zero ($childExit) with actionable error"

    # 17. install.sh parity & PS 5.1 AST syntax check
    Write-Host "`n17. install.sh parity & PowerShell AST syntax check" -ForegroundColor Yellow
    $ShContent = Get-Content -LiteralPath $InstallShPath -Raw
    Assert-Condition ($ShContent.Contains("--tag|--version)") -and $ShContent.Contains("get_asset_api_url()")) "install.sh flag parsing and API asset download intact"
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
