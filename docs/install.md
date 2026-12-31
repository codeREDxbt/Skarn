# Install Skarn

[Documentation](README.md) / Installation

## Verify your download

From the [latest published release](https://github.com/codeREDxbt/Skarn/releases/latest), save **one** package and both verification files in a new folder.

- [SHA256SUMS.txt](https://github.com/codeREDxbt/Skarn/releases/latest/download/SHA256SUMS.txt) lists the SHA-256 digest for each package.
- [SHA256SUMS.txt.minisig](https://github.com/codeREDxbt/Skarn/releases/latest/download/SHA256SUMS.txt.minisig) authenticates that list.

Open PowerShell or a Linux shell in that folder. With [Minisign](https://jedisct1.github.io/minisign/) installed, run this command on either platform.

```text
minisign -V -H -P RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI -m SHA256SUMS.txt -x SHA256SUMS.txt.minisig
```

**Stop if verification fails** or if the trusted comment does not match the release tag and repository. For example, for v0.2.1 the exact comment is `tag:v0.2.1 repo:coderedxbt/skarn`. Next, check the package itself. The signature covers the list, so this second check matters.

### Windows

Requires x64 Windows 10 version 1809 (build 17763) or later, including Windows 11. Run in PowerShell.

```powershell
$installers = @(Get-ChildItem -File -Filter 'Skarn-Setup-*.exe')
if ($installers.Count -ne 1) { throw 'Keep exactly one Skarn installer in this folder' }
$file = $installers[0].Name
$pattern = '^[0-9a-f]{64}  ' + [regex]::Escape($file) + '$'
$entry = @(Get-Content SHA256SUMS.txt | Where-Object { $_ -match $pattern })
if ($entry.Count -ne 1) { throw 'Expected one installer entry in the manifest' }
if ((Get-FileHash -Algorithm SHA256 -LiteralPath $file).Hash -ne $entry[0].Substring(0,64)) {
    throw 'Installer checksum mismatch'
}
Write-Output 'Installer verified against the manifest'
```

After both checks pass, open the verified installer. Windows may show **Unknown publisher** because Authenticode signing is pending. See the [signing policy](../CODE_SIGNING.md). Remove Skarn through Windows **Settings → Apps**.

### Linux

Requires x86_64, glibc 2.35+, Wayland or X11 and a working Vulkan driver. Check the downloaded package from the same folder.

```bash
sha256sum -c --ignore-missing SHA256SUMS.txt
```

Continue only if the command succeeds and prints **OK** for the exact filename you plan to install. Choose one installation method. The examples below use `0.2.1`. Substitute the version printed in your verified filename if it differs.

#### Debian or Ubuntu

```bash
sudo apt install ./skarn_0.2.1_amd64.deb
```

To remove the package, run `sudo apt remove skarn`.

#### Linux archive

```bash
tar -xzf skarn-0.2.1-x86_64-linux.tar.gz
./skarn-0.2.1-x86_64-linux/install.sh
```

The script installs under `~/.local/skarn.app` and creates `~/.local/bin/skarn`. If `skarn` is unavailable in your shell, launch that path directly or add `~/.local/bin` to `PATH`. Keep the extracted installer for removal with `./skarn-0.2.1-x86_64-linux/install.sh --uninstall`.

## Updates

Open **Settings → Updates**. The updater verifies the signed manifest, release tag, repository and package digest before installation. If a check fails, keep the existing installation and confirm the release files are from the same tag. Report suspected tampering [privately](../SECURITY.md).

[Start a session →](sessions.md)
