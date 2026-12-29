# Installing Engram

For complete Windows PowerShell guidance (including execution-policy diagnostics, inspect-first installs, upgrades, uninstall, and manual archive setup), see **[`docs/WINDOWS_INSTALLATION.md`](WINDOWS_INSTALLATION.md)**.

## Quick Links

- **Windows (PowerShell 5.1 / 7+):** [`docs/WINDOWS_INSTALLATION.md`](WINDOWS_INSTALLATION.md)
  - Latest published release: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1)))`
  - Pinned version (use `-Version v1.6.2` once published, or pin an earlier tag such as `v1.6.1`): `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Version v1.6.2`
  - Custom directory: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -InstallDir "$env:USERPROFILE\tools\engram"`
  - Uninstall: `& ([scriptblock]::Create((irm https://raw.githubusercontent.com/code-amalps/Engram/main/install.ps1))) -Uninstall`
- **Linux / macOS:**
  ```sh
  # Latest published release
  curl -fsSL https://raw.githubusercontent.com/code-amalps/Engram/main/install.sh | sh

  # Or pin a specific release tag (use v1.6.2 once published, or an earlier tag such as v1.6.1)
  curl -fsSL https://raw.githubusercontent.com/code-amalps/Engram/main/install.sh | sh -s -- --tag v1.6.2
  ```
- **Release Assets, SBOM & Checksum Policy:** [`README.md`](../README.md#4-installation--release-checksums) and [GitHub Releases](https://github.com/code-amalps/Engram/releases) (until `v1.6.2` is published, [`v1.6.1`](https://github.com/code-amalps/Engram/releases/tag/v1.6.1) remains the latest published release).
- **Build from Source:**
  ```sh
  cargo build --release --locked
  ```
  Requires Rust `stable` (Edition `2024`), a C/C++ compiler for Tree-sitter grammars, and Git.
