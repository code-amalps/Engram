# Windows Installation Guide

This guide covers installing, verifying, upgrading, uninstalling, and troubleshooting **Engram** on 64-bit Windows (`x86_64`) using Windows PowerShell 5.1 (live-verified). PowerShell 7+ compatibility is targeted by static inspection but has **not** yet been live-tested locally (`pwsh` is not installed on the verification host).

> **Important Security Note:** Engram's Windows release archives (`*.zip`) are **SHA-256 checked** against `SHA256SUMS` downloaded from the same GitHub release (verifying download integrity, **not** independent publisher authenticity). For stronger publisher/build provenance verification, use optional **Sigstore verification** (`-VerifyAttestation` or `gh attestation verify`). Neither `install.ps1` nor `engram.exe` is currently Authenticode-signed. Never disable or permanently weaken your system-wide PowerShell execution policy.

---

## 1. Quick Start — Three Supported Copy-Paste Commands

All three commands use the **same** PowerShell idiom (`& ([scriptblock]::Create((irm ...)))`), which accepts parameters directly, is live-verified on Windows PowerShell 5.1 (PowerShell 7+ untested locally), and does **not** close your terminal if an error occurs.

### A. Quick Install (Latest Stable)

Installs to `%LOCALAPPDATA%\Programs\Engram\bin\engram.exe`, verifies SHA-256 fail-closed, runs a staged smoke test, updates User `PATH`, and prints the installed version and path:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1)))
```

### B. Pinned Version (e.g., `v1.6.1`)

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Version v1.6.1
```

*(Both `v1.6.1` and `1.6.1` are accepted.)*

### C. Custom Installation Directory

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -InstallDir "$env:USERPROFILE\tools\engram"
```

Combine `-Version` and `-InstallDir` whenever needed:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Version v1.6.1 -InstallDir "$env:USERPROFILE\tools\engram"
```

Additional optional switches:
- `-VerifyAttestation` — require Sigstore build-provenance verification via GitHub CLI (`gh attestation verify`) before extraction (fails closed if `gh` is missing or verification fails).
- `-NoPathUpdate` — skip modifying User `PATH` (for portable or isolated installs).
- `-PrependPath` — place `-InstallDir` at the front of User `PATH` if an older `engram.exe` appears earlier.
- `-Token <pat>` (or `$env:GITHUB_TOKEN`) — optional GitHub token to avoid API rate limits (only sent to `api.github.com`, never logged).
- `-Uninstall` — remove `engram.exe` and its User `PATH` entry cleanly.

> **Trust model disclosure (remote in-memory execution):** `& ([scriptblock]::Create((irm ...)))` executes script text returned over HTTPS without prior human inspection or an Authenticode signature — the same trust boundary as `irm | iex`. If you want to inspect the script first, use Section 2. If you want zero PowerShell script execution, use Section 3.

---

## 2. Inspect-First Installation (Safer Alternative to Running Directly from URL)

Because executing remote text directly (`irm | iex` or `scriptblock::Create`) trusts the transport response without prior inspection, security-conscious users can download, inspect, verify, and run locally **without** permanently changing execution policies:

```powershell
# 1. Download the installer script to a temporary path
$script = "$env:TEMP\engram-install.ps1"
Invoke-WebRequest -Uri "https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1" -OutFile $script -UseBasicParsing

# 2. Inspect the script before running it
notepad $script
Get-FileHash -Algorithm SHA256 $script

# 3. Run it WITHOUT changing persistent execution policies:
#    Option 3a (under RemoteSigned): unblock ONLY this single verified file
Unblock-File -LiteralPath $script
& $script -Version v1.6.1

#    Option 3b (under Windows default Restricted): process-only bypass for this single run
powershell -NoProfile -ExecutionPolicy Bypass -File $script -Version v1.6.1
```

*For locked-down environments where script execution is completely disabled by Group Policy (`MachinePolicy`), use Section 3 (Manual Archive Install).*

---

## 3. Manual Archive Install (No Scripts Required)

Works even when PowerShell scripts are blocked by corporate policy:

```powershell
# 1. Download the release archive and SHA256SUMS (example: v1.6.1)
Invoke-WebRequest -Uri "https://github.com/code-amalps/Engram/releases/download/v1.6.1/engram-v1.6.1-x86_64-pc-windows-msvc.zip" -OutFile "$env:TEMP\engram.zip" -UseBasicParsing
Invoke-WebRequest -Uri "https://github.com/code-amalps/Engram/releases/download/v1.6.1/SHA256SUMS" -OutFile "$env:TEMP\SHA256SUMS" -UseBasicParsing

# 2. Verify archive SHA-256 against SHA256SUMS
Get-FileHash -Algorithm SHA256 "$env:TEMP\engram.zip"
Select-String -Path "$env:TEMP\SHA256SUMS" -Pattern "engram-v1.6.1-x86_64-pc-windows-msvc.zip"
# Only proceed if both 64-character hex digests match identically!

# 3. (Optional) Verify Sigstore provenance attestation if GitHub CLI (gh) is installed
gh attestation verify "$env:TEMP\engram.zip" --repo code-amalps/Engram

# 4. Extract to your chosen folder (the zip root contains engram.exe, README.md, LICENSE)
$dest = "$env:LOCALAPPDATA\Programs\Engram\bin"
New-Item -ItemType Directory -Path $dest -Force | Out-Null
Expand-Archive -LiteralPath "$env:TEMP\engram.zip" -DestinationPath $dest -Force
```

Then add `$dest` to your User `PATH` via **Settings → System → About → Advanced system settings → Environment Variables**, or run `"$dest\engram.exe" --version`.

---

## 4. Verify Your Installation

Open a **new** PowerShell or Command Prompt window (existing terminals do not reload `PATH`):

```powershell
engram --version
Get-Command engram -All | Select-Object Source
```

If multiple `engram.exe` paths appear, the **first** path listed is the one executed in new terminals. Remove stale copies or re-run the installer with `-PrependPath`.

---

## 5. Upgrade

Re-run the quick-install command (or pinned-version command):

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1)))
```

Before replacing `engram.exe`, the installer:
1. Checks whether an `engram.exe` process is running **from that target path** and aborts cleanly with its PID if locked (close active terminals, IDE sessions, or MCP servers first).
2. Verifies the new archive's SHA-256 checksum and runs `--version` on the staged executable.
3. Replaces `engram.exe` via same-directory backup swap with automatic rollback on failure.

Existing repository `.engram/` configs and user caches under `%LOCALAPPDATA%\Engram\cache` are preserved. Optionally run `engram analyze` inside existing repositories after upgrading.

---

## 6. Uninstall

Default directory:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Uninstall
```

Custom directory:

```powershell
& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Uninstall -InstallDir "$env:USERPROFILE\tools\engram"
```

Uninstall removes `engram.exe`, cleans up the directory **only if empty**, and removes that entry from User `PATH` (never touching Machine `PATH`, unrelated files, repository `.engram/` folders, or `%LOCALAPPDATA%\Engram\cache`).

---

## 7. Diagnosing PowerShell Execution-Policy Errors

### Why `irm ... | iex` worked while `.\install.ps1` failed

| Method | Triggers `ExecutionPolicy`? | Why |
|---|:---:|---|
| `irm ... \| iex` or `& ([scriptblock]::Create((irm ...)))` | No | Executes text in memory without a file path or Mark-of-the-Web (`Zone.Identifier`). |
| Downloaded `.\install.ps1` under `RemoteSigned` | **Yes** | Browsers / `Invoke-WebRequest` attach Mark-of-the-Web (`ZoneId=3`). `RemoteSigned` requires internet-origin `.ps1` files to be Authenticode-signed. |
| Local `.\install.ps1` under default `Restricted` | **Yes** | Windows client default `Restricted` blocks **all** `.ps1` files regardless of signature or origin. |

### Safe Diagnostics & Fixes

```powershell
# Inspect effective execution policies across all scopes
Get-ExecutionPolicy -List

# Inspect whether a downloaded script has Mark-of-the-Web (Zone.Identifier)
Get-Item -LiteralPath .\install.ps1 -Stream *

# Check signature status (currently expected: NotSigned)
Get-AuthenticodeSignature .\install.ps1 | Format-List Status, StatusMessage
```

**Recommended fixes (do NOT run `Set-ExecutionPolicy Unrestricted`):**
1. Use the copy-paste `scriptblock::Create` command from Section 1.
2. For a verified local copy under `RemoteSigned`: run `Unblock-File -LiteralPath .\install.ps1` (clears Mark-of-the-Web for that single file only).
3. For a verified local copy under `Restricted`: run `powershell -NoProfile -ExecutionPolicy Bypass -File .\install.ps1 -Version v1.6.1` (applies only to that single process; persistent policy stays untouched).
4. If `MachinePolicy` or `UserPolicy` is enforced by an organization, use Section 3 (Manual Archive Install).

### Why `install.ps1` is not Authenticode-signed yet

Legitimate Windows code signing requires an OV/EV Code Signing Certificate or Azure Trusted Signing subscription. Self-signed certificates are untrusted on other developers' machines and do not solve SmartScreen or `RemoteSigned` warnings. Signing `install.ps1` and `engram.exe` is tracked as a future release-engineering enhancement.

---

## 8. Troubleshooting

| Symptom | Cause | Action |
|---|---|---|
| `is not digitally signed. You cannot run this script...` | Unsigned local `.ps1` blocked by `RemoteSigned` / `Restricted` | Use Section 1, `Unblock-File` (single file), or `-ExecutionPolicy Bypass -File` (single process). |
| `engram` still shows an older version after installing to a custom dir | Another `engram.exe` appears earlier on `PATH` | Run `Get-Command engram -All`, remove the old copy, or re-run with `-PrependPath`. |
| `engram is not recognized` in current terminal | Current terminal loaded `PATH` before installation | Open a **new** PowerShell / Command Prompt window (or run `& "$env:LOCALAPPDATA\Programs\Engram\bin\engram.exe" --version`). |
| `Engram is currently running at ... (PID ...)` | Active `engram.exe` holds the file lock | Close IDE/MCP sessions or stop that PID, then rerun. |
| `Could not resolve the latest release from GitHub` | Offline, proxy, or GitHub API rate limit (HTTP 403) | Retry with `-Version v1.6.1`, set `$env:GITHUB_TOKEN`, or use Section 3. |
| `Cannot write to install directory` | Target folder lacks write permissions | Choose a user-writable folder such as `"$env:LOCALAPPDATA\Programs\Engram\bin"`. |
| `SHA-256 mismatch` or `missing SHA256SUMS` | Corrupted/incomplete download or tampered manifest | Installer aborts safely without modifying any existing install. Retry on a stable network and report if reproducible. |
