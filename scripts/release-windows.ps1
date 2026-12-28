# Run only from a trusted checkout. This prepares local release assets and
# verifies them with the desktop's updater. It never pushes or publishes.
param(
    [string]$Repository = 'Riqqqque/Stratanote',
    [string]$SigningFolder = (Join-Path $env:LOCALAPPDATA 'StratanoteRelease'),
    [string]$MakeNsis = 'makensis.exe'
)
$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
(Get-Process -Id $PID).PriorityClass = 'BelowNormal'
$env:CARGO_BUILD_JOBS = $env:RAYON_NUM_THREADS = $env:GOMAXPROCS = '2'

if ($Repository -cnotmatch '^[a-zA-Z0-9_.-]+/[a-zA-Z0-9_.-]+$') { throw 'Check the repository owner and name.' }
if ($env:TAURI_SIGNING_PRIVATE_KEY -or $env:TAURI_SIGNING_PRIVATE_KEY_PATH -or $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD) {
    throw 'Run in a fresh shell without signing variables.'
}
$version = (Get-Content -LiteralPath 'package.json' -Raw | ConvertFrom-Json).version
if ($version -cnotmatch '^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$') { throw 'Expected a stable version.' }
$nsis = (Get-Command $MakeNsis -CommandType Application).Source
$dest = Join-Path (Get-Location) "artifacts\release-$version\assets"
if (Test-Path -LiteralPath $dest) { throw "Refusing to replace release assets in $dest" }
$keyPath = Join-Path $SigningFolder 'windows.key'
$passwordFile = Join-Path $SigningFolder 'windows.dpapi'
foreach ($item in $keyPath, "$keyPath.pub", $passwordFile) {
    if (!(Test-Path -LiteralPath $item -PathType Leaf)) { throw 'Missing local signing identity.' }
}
$env:STRATANOTE_UPDATE_KEY = (Get-Content -LiteralPath 'native/update.pub' -Raw).Trim()
$env:STRATANOTE_UPDATE_REPO = $Repository
if ($env:STRATANOTE_UPDATE_KEY -cne (Get-Content -LiteralPath "$keyPath.pub" -Raw).Trim()) { throw 'Signing identity does not match the project.' }

node scripts/native.mjs
if ($LASTEXITCODE) { throw 'Desktop build failed.' }
$stage = (Resolve-Path 'native/target/stage').Path
$app = Get-Item -LiteralPath "$stage/Stratanote.exe"
if ($app.VersionInfo.ProductVersion -cne $version -or $app.VersionInfo.ProductName -ne 'Stratanote') { throw 'Wrong app metadata.' }
& $nsis /V2 "/DVERSION=$version" "/DST=$stage" native/installer.nsi
if ($LASTEXITCODE) { throw 'Setup build failed.' }
$file = "Stratanote-$version-x64-setup.exe"
$setup = Get-Item -LiteralPath "native/target/release/$file"
if ($setup.VersionInfo.ProductVersion -cne $version) { throw 'Wrong setup metadata.' }
if ($setup.Length -gt 256MB) { throw 'Setup exceeds the update size limit.' }

# Only the signer receives the key path and decrypted password. No private
# material is passed as a command-line argument or written to the project.
$password = Get-Content -LiteralPath $passwordFile -Raw | ConvertTo-SecureString
try {
    $env:TAURI_SIGNING_PRIVATE_KEY_PATH = $keyPath
    $env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD = [Net.NetworkCredential]::new('', $password).Password
    node node_modules/@tauri-apps/cli/tauri.js signer sign --app-version $version $setup.FullName | Out-Null
    if ($LASTEXITCODE) { throw 'Signing failed.' }
} finally {
    $password.Dispose()
    Remove-Item Env:TAURI_SIGNING_PRIVATE_KEY_PASSWORD, Env:TAURI_SIGNING_PRIVATE_KEY_PATH -ErrorAction SilentlyContinue
}
$manifest = @{
    version = $version
    pub_date = [DateTime]::UtcNow.ToString('o')
    platforms = @{ 'windows-x86_64' = @{
        url = "https://github.com/$Repository/releases/download/v$version/$file"
        signature = (Get-Content -LiteralPath "$($setup.FullName).sig" -Raw).Trim()
    } }
}
$env:STRATANOTE_PACKAGE = $setup.FullName
$env:STRATANOTE_MANIFEST = Join-Path $setup.Directory.FullName 'latest.json'
[IO.File]::WriteAllText($env:STRATANOTE_MANIFEST, ($manifest | ConvertTo-Json -Depth 8), [Text.UTF8Encoding]::new($false))
$flags = @("--remap-path-prefix=$env:USERPROFILE=/profile")
if ($env:CARGO_HOME) { $flags += "--remap-path-prefix=$env:CARGO_HOME=/cargo" }
$flags += "--remap-path-prefix=$((Get-Location).Path)=/source"
$env:CARGO_ENCODED_RUSTFLAGS = $flags -join [char]31
$result = cargo test --release --locked --manifest-path native/Cargo.toml --bin Stratanote -- --ignored --exact updates::tests::verify_release_package
$result | Write-Output
if ($LASTEXITCODE -or !($result -match 'test result: ok\. 1 passed')) { throw 'Updater verification failed or was skipped.' }

[void](New-Item -Path $dest -ItemType Directory)
Copy-Item -LiteralPath $setup.FullName, "$($setup.FullName).sig", $env:STRATANOTE_MANIFEST -Destination $dest
foreach ($item in $file, "$file.sig", 'latest.json') {
    $digest = (Get-FileHash -LiteralPath "$dest\$item" -Algorithm SHA256).Hash
    if ($digest -ne (Get-FileHash -LiteralPath "$($setup.Directory.FullName)\$item").Hash) { throw "Copy failed for $item" }
    "$digest  $item" | Add-Content -LiteralPath "$dest\SHA256SUMS.txt" -Encoding Ascii
}
Write-Output "Verified local Windows assets in $dest"
