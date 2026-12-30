# This is a destructive installation test. Only run it on a disposable GitHub-hosted VM.
$ErrorActionPreference = 'Stop'
if ($env:GITHUB_ACTIONS -ne 'true' -or $env:RUNNER_OS -ne 'Windows' -or $env:RUNNER_ENVIRONMENT -ne 'github-hosted') {
    throw 'Installer acceptance requires a disposable GitHub-hosted Windows runner.'
}
$root = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$version = (Get-Content -LiteralPath (Join-Path $root 'app/package.json') -Raw | ConvertFrom-Json).version
if ($version -notmatch '^\d+\.\d+\.\d+$') { throw 'Invalid candidate version' }
$dist = Join-Path $root 'dist'
$setup = Join-Path $dist "tauri-nsis\FileKit-$version-Tauri-x64-setup.exe"
$checksum = ((Get-Content -LiteralPath "$setup.sha256" -Raw).Trim() -split '\s+')[0]
$location = Join-Path $env:ProgramFiles 'FileKit'
$app = Join-Path $location 'file-toolbox-tauri.exe'
$marker = Join-Path $location '.file-toolbox-tauri-installed'
$uninstaller = Join-Path $location 'uninstall.exe'
if (Test-Path -LiteralPath $location) { throw 'Existing installation detected' }

function Invoke-InstallerCheck([string]$Path, [string]$Digest) {
    if ($Digest -notmatch '^[a-fA-F0-9]{64}$' -or (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $Digest) {
        throw "Installer checksum mismatch for $Path"
    }
    $process = Start-Process -WindowStyle Hidden -FilePath $Path -ArgumentList '/S' -PassThru -Wait
    if ($process.ExitCode -ne 0) { throw "Installer exited with $($process.ExitCode)" }
    foreach ($asset in @($app, $marker, $uninstaller)) {
        if (!(Test-Path -LiteralPath $asset -PathType Leaf)) { throw "Missing installed file $asset" }
    }
}

if ($env:BASE_TAG) {
    if ($env:BASE_TAG -notmatch '^v(\d+\.\d+\.\d+)$') { throw 'Invalid base tag' }
    $previous = $Matches[1]
    if ([version]$previous -ge [version]$version) { throw 'Base version must precede candidate' }
    if ($env:BASE_SHA256 -notmatch '^[a-fA-F0-9]{64}$') { throw 'Missing previous installer checksum' }
    $name = "FileKit-$previous-Tauri-x64-setup.exe"
    gh release download $env:BASE_TAG --repo $env:GITHUB_REPOSITORY --pattern $name --dir $env:RUNNER_TEMP
    if ($LASTEXITCODE) { throw 'Could not fetch previous installer' }
    Invoke-InstallerCheck (Join-Path $env:RUNNER_TEMP $name) $env:BASE_SHA256
}
Invoke-InstallerCheck $setup $checksum
$installed = (Get-Item -LiteralPath $app).VersionInfo.ProductVersion
if ($installed -notmatch ('^' + [regex]::Escape($version) + '(?:$|[+.-])')) { throw 'Installed version mismatch' }
node (Join-Path $PSScriptRoot 'smoke_native.cjs') $app
if ($LASTEXITCODE) { throw 'Installed worker failed' }
$process = Start-Process -WindowStyle Hidden -FilePath $uninstaller -ArgumentList '/S' -PassThru -Wait
if ($process.ExitCode -ne 0) { throw 'Uninstaller failed' }
foreach ($asset in @($app, $marker)) {
    if (Test-Path -LiteralPath $asset) { throw "Uninstaller left $asset behind" }
}
[PSCustomObject]@{
    candidate = $version
    installed = $installed
    upgradedFrom = $env:BASE_TAG
    sha256 = $checksum
    workerPassed = $true
    uninstalled = $true
} | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dist 'installer-acceptance.json') -Encoding utf8
