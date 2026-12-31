# Code Signing Policy

## Status

Skarn's application to the [SignPath Foundation](https://signpath.org/) for free open-source Windows Authenticode code signing is **pending**.

Until SignPath signing is active:

- Official Windows installers (`Skarn-Setup-<version>.exe`) are distributed **unsigned** (`NotSigned`) and covered by the signed checksum manifest. See [download verification](docs/install.md#verify-your-download).
- Automatic in-app updates are **enabled** (`UPDATES_ENABLED = true`) using fail-closed **Minisign (Ed25519)** verification pinned to public key `RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI` over `SHA256SUMS.txt.minisig` (with `tag:` and `repo:` trusted-comment verification) signed via the protected `release-signing` GitHub Environment.
- Windows Authenticode enforcement (`REQUIRE_AUTHENTICODE = false`) remains **log-only** while SignPath Foundation approval is pending and never bypasses Minisign verification.

For current CI signing mechanics (secrets and verification steps), see [SIGNING.md](SIGNING.md).

## Attribution

Once code signing via SignPath is active:

> Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Scope of Signed Artifacts

Once enabled, only official CI-built release artifacts produced from `https://github.com/codeREDxbt/Skarn` will be submitted for signing:

- `Skarn.exe` (packaged from the `skarn-gpui` release build)
- `Skarn-Setup-<version>.exe` (Inno Setup installer)

Signing requirements:

- **Source & trigger:** Built exclusively by `.github/workflows/release.yml` in GitHub Actions from annotated `v*` release tags (matching `v*.*.*`) pointing to commits already merged to `main`.
- **Key custody:** Private signing keys reside exclusively in SignPath's hardware security module (HSM). No private keys, `.pfx` files, or signing credentials are stored in the repository, developer machines, or CI secrets.
- **No ad-hoc signing:** Local developer builds, pull request artifacts, forks, and third-party binaries are never signed with the project certificate.

## Team Roles

| Role | Members | Responsibilities |
| --- | --- | --- |
| **Committers** | `@codeREDxbt` | Author and merge reviewed changes to `main` and create release tags for verified builds. |
| **Reviewers** | `@codeREDxbt` | Review pull requests, release metadata, and CI results before release tags are cut. |
| **Approvers** | `@codeREDxbt` | Manually inspect and approve every signing request in SignPath before a signature is issued. |

Every signing request requires **manual approval**. Before approving, the approver verifies:

1. Source repository matches `https://github.com/codeREDxbt/Skarn`.
2. Originating GitHub Actions workflow run is `.github/workflows/release.yml`.
3. Git tag is an expected annotated `v*` release tag matching the release version.
4. Target commit SHA is on `main` and matches the intended release commit.
5. Submitted artifacts match the expected `Skarn.exe` and `Skarn-Setup-<version>.exe` outputs and checksums.

All project members listed above enforce two-factor authentication (2FA) on their GitHub and SignPath accounts.

## Privacy & Network Access Policy

Skarn Studio **does not collect** analytics, telemetry, usage metrics, or crash reports, and **does not phone home** to any developer-operated server.

Skarn uses the operating system keyring for provider keys when available. A plaintext `.api_key` fallback and the optional Brave Search key in `settings.json` require care when sharing settings or backups. See [credential storage](SECURITY.md#workspace-trust-model).

Network activity can include provider requests, CLI authentication, tool and browser traffic, and automatic or manual update checks for Skarn and external CLIs. External programs have their own network and credential policies.

## Reporting Security Issues or Certificate Misuse

If you suspect unauthorized signing, certificate misuse, a tampered release artifact, or any security vulnerability, follow the private disclosure process in [SECURITY.md](SECURITY.md). Please do not open a public issue for security reports.
