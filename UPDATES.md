# Windows updates

Stratanote publishes complete, current-user Windows x64 installers through GitHub Releases. The native desktop runs without Node, Tauri or a webview. The release workflow uses the Tauri CLI only as a build-time signing tool so the same keys, signature format, tag names and feed work with earlier update clients.

## Installing and updating

Install the [official Windows setup EXE](https://github.com/Riqqqque/Stratanote/releases/latest) once. In Settings, check manually for updates or opt into automatic updates on clean exit. An ordinary source push leaves installed copies unchanged. Builds without an embedded public key and repository have no release channel. An unsigned development build needs a one-time manual installation of a configured release.

The checker accepts stable versions above the running version. It downloads the selected Windows installer over HTTPS and verifies the signature and the version embedded in the signed comment. The package stays in memory until installation. Closing during download discards it. Staged updates expire after 24 hours. A failed check or download leaves the installed copy unchanged.

Manual installation requests a restart. Automatic installation on quit leaves the app closed. Save changes and resolve conflicts first. Close other Stratanote windows too. If the installer cannot get exclusive access to the executable within 30 seconds, it stops without terminating another process. The app can confirm the handoff to Windows, but an installer failure after exit may only be apparent when you reopen the app and check its version.

The installer keeps the existing installation directory and Windows uninstall record. First installs default to %LOCALAPPDATA%\Stratanote. Each package replaces the executable, embedded UI and cloud icon, Inter font, license notices, MCP helper and uninstaller together. The Start menu shortcut targets the same path. Windows can temporarily cache an older icon. Vaults, settings, history and backups stay outside the package file list. Independently hosted servers and separately configured clients have their own release cycles.

## Local signing and publication

The official feed is [latest.json](https://github.com/Riqqqque/Stratanote/releases/latest/download/latest.json). The Windows installer has a detached updater signature. Authenticode is separate and Windows can show an unknown publisher warning. Never publish an installer from a plain development build.

The maintainer signs on a trusted Windows machine. The public verification key is in [native/update.pub](native/update.pub). The private signing folder is outside this repository and restricted to the signing account. It contains a password-protected Tauri `windows.key`, the matching `windows.key.pub` and the password protected for that Windows user by `ConvertFrom-SecureString` in `windows.dpapi`. Keep an independent, encrypted offline recovery copy of the key **and** its password. The Windows-protected file alone is not portable. Never put the private files in Git or upload them as assets.

1. Review the source, run `npm ci`, and increase the version with `npm run version:prepare -- X.Y.Z`. Run the checks in the [README](README.md). Use a clean trusted checkout on the signing account.
2. Run `npm run release:windows`. For NSIS outside PATH pass `-- -MakeNsis "path-to-makensis.exe"`. The script builds the native app and complete setup, signs the version and bytes, checks them with the app’s verifier, and creates four files under `artifacts/release-X.Y.Z/assets`. It refuses to overwrite an existing candidate.
3. Check the installer and staged files and test the upgrade. Push the reviewed revision with a matching `vX.Y.Z` tag. Create a draft GitHub release for that tag and attach only the four verified files. Recheck their hashes before publishing as the latest stable release. Publishing activates the update for opted-in users.
4. Set `STRATANOTE_UPDATE_REPO` and `STRATANOTE_UPDATE_KEY` to the repository and public key used in the build. Set `STRATANOTE_PACKAGE` to the local setup file. Run `cargo test --release --locked --manifest-path native/Cargo.toml -- --ignored --exact updates::tests::verify_live_channel`. This downloads the public installer, checks its bytes and signature for a previous version, and confirms the current app receives no update.

## Optional hosted signing

The hosted signing job is disabled by default. Use one signing path per release. The job runs only when the repository variable `STRATANOTE_CI_SIGNING` equals `enabled`. Configure the protected environment before enabling it.

1. Use a public GitHub repository. Keep the owner, repository name and app identifier `app.stratanote.desktop` stable. Protect release tags and restrict the `windows-release` environment to reviewed tags and trusted maintainers. Require approval for signing. Review the entire tagged revision before providing access to signing secrets.
2. On a trusted machine, follow the [signing instructions](https://v2.tauri.app/plugin/updater/#signing-updates). Generate a dedicated password-protected key outside the checkout. Keep a separate offline recovery copy.
3. In the GitHub environment, set the variable `STRATANOTE_UPDATE_KEY` to the public key file contents. Set the secrets `TAURI_SIGNING_PRIVATE_KEY` and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` to the private key contents and password. Keep secrets out of source, logs and build artifacts. The workflow embeds `STRATANOTE_UPDATE_REPO` from the repository name supplied by GitHub.
4. Allow the workflow to create draft releases. Windows Authenticode requires separate signing credentials. Without that step, a first installation can show an unknown publisher warning. If Authenticode is added, sign the setup file **before** generating the updater signature and checksum.

## Prepare a release with hosted signing

1. Make the product changes. For branding changes edit `src-tauri/icons/mark.svg`. The native build regenerates the icon for the executable, installer and uninstaller.
2. Run `npm run version:prepare -- 0.1.1 --dry-run` with the next stable version. Remove `--dry-run` to update the npm, native Rust and legacy desktop versions in seven files. Review the changes. This command never commits or uploads.
3. When authorized to release, push the approved commit with a matching stable tag such as `v0.1.1`. The [Windows release workflow](.github/workflows/windows-release.yml) checks the tag, runs JS, collaboration, backup and native Rust tests, builds the staged Windows executable and creates a current-user NSIS installer. It signs the full package with `tauri signer sign --app-version`. An additional Rust test exercises the actual release manifest, public key, installer and signature, including mismatched versions and altered bytes. The workflow stops at a **draft**.
4. Inspect the setup file, detached `.sig`, `SHA256SUMS.txt` and [static update manifest](https://v2.tauri.app/plugin/updater/#static-json-file). Complete the checks below in a disposable Windows profile. After approval, publish the draft as the latest stable release. Avoid marking unrelated releases as latest in this repository.
5. Verify that `https://github.com/Riqqqque/Stratanote/releases/latest/download/latest.json` and the advertised installer download work while signed out. Test from the prior installed release, including manual update with restart and automatic update on quit.

For a local unsigned package with NSIS 3 on PATH, run the following from the project root after `npm ci`. Keep release environment variables unset for development builds.

```powershell
node scripts/native.mjs
if ($LASTEXITCODE) { throw 'Native build failed' }
$version = (Get-Content package.json -Raw | ConvertFrom-Json).version
$stage = (Resolve-Path native/target/stage).Path
makensis "/DVERSION=$version" "/DST=$stage" native/installer.nsi
```

The output is `native/target/release/Stratanote-VERSION-x64-setup.exe`. The stage can also be relative to `native/`, for example `/DST=target\stage`. The script packages only the five expected staged files. Do not distribute an unconfigured local package as an update-enabled release.

## Release checks and recovery

- Test clean install, migration from the previous NSIS package, same-version repair, downgrade refusal, uninstall and restart. Verify the executable version, icons, shortcut, font, notices and MCP file. Use a disposable profile with synthetic Unicode notes, unsaved changes, a recoverable deletion and an unresolved conflict. Verify that a save failure blocks installation and that settings and notes survive uninstall.
- Exercise offline checks, interrupted transfers, timeouts, incorrect platform or tag, same and older versions, bad signatures, mismatched signed versions, simultaneous installers, another open app instance and insufficient disk space. Downloads have a 1 MiB manifest limit and 256 MiB installer limit. The installer uses a unique temporary EXE for handoff. Windows may retain that file in its temporary directory.
- Setup extracts into a reserved `.stratanote-setup` directory under the installation folder. It keeps prior package files until every replacement succeeds. If setup is interrupted, close all instances and rerun the same official installer manually so it can recover its recorded transaction. Keep the previous validated installer and a separate vault backup. A normal rollback is a corrected release with a higher version.
- If a release needs withdrawal, remove it from the latest channel and issue a corrected version. A previously staged, validly signed package can still run before expiry. Never replace bytes under a published version.
- Preserve the signing key. For planned rotation, prepare a separately reviewed bridge release signed by the old key that embeds the replacement key, with a migration path for clients that miss it. The normal workflow expects matching keys. If the key is lost or compromised, stop publishing, secure the repository and distribute a separately verified replacement installer.

The ordinary Rust suite checks version parsing, release URLs, platform selection and trusted comment matching. The ignored `verify_release_package` test requires a signed release artifact. A local build or unit test alone cannot verify public delivery, Windows setup, restart behavior, rollback or shell icon refresh.
