# Installing Engram

For complete Windows PowerShell guidance (including execution-policy diagnostics, inspect-first installs, upgrades, uninstall, and manual archive setup), see **[`docs/WINDOWS_INSTALLATION.md`](WINDOWS_INSTALLATION.md)**.

## Quick Links

- **Windows (PowerShell 5.1 / 7+):** [`docs/WINDOWS_INSTALLATION.md`](WINDOWS_INSTALLATION.md)
  - Latest stable: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1)))`
  - Pinned version: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Version v1.6.1`
  - Custom directory: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -InstallDir "$env:USERPROFILE\tools\engram"`
  - Uninstall: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Uninstall`
- **Linux / macOS:**
  ```sh
  curl -fsSL https://raw.githubusercontent.com/code-amalps/Engram/main/install.sh | sh -s -- --tag v1.6.1
  ```
- **Latest Release Assets & Verified `v1.6.1` Checksums:** [`README.md`](../README.md#4-installation--verified-v161-checksums) and [GitHub Releases](https://github.com/code-amalps/Engram/releases/tag/v1.6.1).
- **Build from Source:**
  ```sh
  cargo build --release --locked
  ```
  Requires Rust `stable` (Edition `2024`), a C/C++ compiler for Tree-sitter grammars, and Git.
