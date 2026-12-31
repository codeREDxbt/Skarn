# Signing Skarn releases

[Manual download verification](docs/install.md) is available for users. This maintainer guide covers how `.github/workflows/release.yml` signs release checksums
with **Minisign (Ed25519)** and optionally signs Windows binaries with
Authenticode (`signtool.exe`). Policy and SignPath Foundation status live in
[CODE_SIGNING.md](CODE_SIGNING.md).

## 1. Minisign (Ed25519) manifest signing (active)

All official `v*.*.*` releases sign the unified `SHA256SUMS.txt` covering the
Windows installer and both Linux packages in an isolated `sign-release` job
scoped to the protected `release-signing` GitHub Environment:

- **Pinned tool:** Minisign `2.0.1` (archive SHA-256
  `a6e6f0eb5affcd13b730fcd04acc0537c9260ef03eee0b510af2c35255c4273d`).
- **Pinned public key:**
  `RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI`
  (mirrored in `crates/skarn-ai/src/updates.rs` and
  `apps/skarn-gpui/src/updates.rs`).
- **Trusted comment format:** `tag:vX.Y.Z repo:coderedxbt/skarn`.
- **Verification mode:** Pre-hashed (`minisign -V -H`), rejecting legacy
  signatures (`allow_legacy = false`).

### Required `release-signing` Environment secrets

Configure these under **Settings → Environments → `release-signing` →
Environment secrets**:

| Secret | Contents |
| --- | --- |
| `MINISIGN_SECRET_KEY` | Full contents of the encrypted Minisign Ed25519 secret key file. |
| `MINISIGN_PASSWORD` | Password protecting `MINISIGN_SECRET_KEY`. |

The `sign-release` job runs with `permissions: {}`, writes the key to a
`0600` temporary file removed in a `trap`, signs `SHA256SUMS.txt` into
`SHA256SUMS.txt.minisig`, and verifies both the signature and exact trusted
comment before uploading the signed manifest. `publish-release` re-verifies all
6 release assets against the pinned public key after uploading the draft
release.

### Verify a release locally with Minisign

```bash
minisign -V -H -P RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI \
  -m SHA256SUMS.txt -x SHA256SUMS.txt.minisig
sha256sum -c --ignore-missing SHA256SUMS.txt
```

## 2. Optional Windows Authenticode signing (`signtool.exe`)

Authenticode signing is **optional** until SignPath Foundation approval is
complete (`REQUIRE_AUTHENTICODE = false` in `apps/skarn-gpui/src/updates.rs`).
When `SIGNING_CERT_BASE64` is provided, `.github/workflows/release.yml` signs
two files with SHA-256 and an RFC 3161 timestamp from
`https://timestamp.digicert.com`:

1. `target/release/skarn-gpui.exe` (packaged as `Skarn.exe`), before the
   installer is compiled.
2. `installer/output/Skarn-Setup-<version>.exe`, after the installer is
   compiled.

Each signature is verified with `signtool verify /pa /v`. The installer
verification step also checks the expected Authenticode state:

- Signing enabled: `Get-AuthenticodeSignature` must report `Valid`.
- Signing disabled: it must report `NotSigned`. A half-signed artifact fails
  the release.

### Optional repository secrets & variable

Add these under **Settings → Secrets and variables → Actions**:

| Name | Type | Contents / Effect |
| --- | --- | --- |
| `SIGNING_CERT_BASE64` | Secret | Base64-encoded exportable Authenticode `.pfx`/`.p12` certificate and private key. |
| `SIGNING_CERT_PASSWORD` | Secret | Password protecting that `.pfx` file. |
| `SIGNING_REQUIRED` | Variable | Set to `true` to make missing Authenticode secrets a hard failure. |

Generate `SIGNING_CERT_BASE64` on a trusted machine, never in the repository:

```powershell
[Convert]::ToBase64String([IO.File]::ReadAllBytes('C:\path\to\skarn-signing.pfx'))
```

`.gitignore` excludes `*.pfx`, `*.pem`, and `*.key`. Never commit signing
material, passwords, or base64-encoded certificates.

### Behaviour matrix (Authenticode)

| `SIGNING_CERT_BASE64` | `SIGNING_CERT_PASSWORD` | `SIGNING_REQUIRED` | Result |
| --- | --- | --- | --- |
| empty | any | not `true` | Unsigned Windows installer (`NotSigned`); Minisign still signs `SHA256SUMS.txt`. |
| empty | any | `true` | Release fails before building. |
| set | empty | any | Release fails: a certificate without a password is unusable. |
| set | set | any | Binary and installer are Authenticode-signed and verified, alongside Minisign. |

Verify a downloaded Windows installer's Authenticode status locally with:

```powershell
Get-AuthenticodeSignature .\Skarn-Setup-<version>.exe | Format-List Status, SignerCertificate, TimeStamperCertificate
```

## Operational notes

- The temporary `.pfx` is written to `%RUNNER_TEMP%\skarn-signing.pfx` and
  deleted in a `finally` block; it is never uploaded as an artifact.
- Rotating the Minisign key requires updating `SKARN_RELEASE_MINISIGN_PUBKEY`
  in `crates/skarn-ai/src/updates.rs`, `apps/skarn-gpui/src/updates.rs`,
  `.github/workflows/release.yml`, and docs in a coordinated release before
  retiring the old key.

## Why this matters for updates

The in-app updater is **enabled** (`UPDATES_ENABLED = true`)
and enforces **fail-closed Minisign (Ed25519)** verification over
`SHA256SUMS.txt.minisig` (plus exact `tag:`/`repo:` trusted-comment matching
and streaming SHA-256 verification) before any Windows or Linux update is
installed. Windows Authenticode remains log-only
(`REQUIRE_AUTHENTICODE = false`) pending SignPath Foundation approval and never
bypasses Minisign verification.