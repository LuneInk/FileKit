# Only release Redistributables for the x64 toolchain, never files from System32 or debug_nonredist.
$ErrorActionPreference = 'Stop'
# An npm process launched from pwsh may pass its v7 module path to Windows
# PowerShell. Use the built-in Authenticode and hashing modules of this host.
$env:PSModulePath = Join-Path $PSHOME 'Modules'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$names = @('msvcp140.dll', 'msvcp140_1.dll', 'vcruntime140.dll', 'vcruntime140_1.dll')
$roots = @()
if ($env:VCToolsRedistDir) { $roots += $env:VCToolsRedistDir }
$locator = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
if (Test-Path -LiteralPath $locator) {
    $installations = & $locator -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath -sort
    foreach ($install in $installations) {
        $base = Join-Path $install 'VC\Redist\MSVC'
        if (Test-Path -LiteralPath $base) {
            $roots += Get-ChildItem -Directory -LiteralPath $base -Filter '14.*' | Sort-Object Name -Descending | Select-Object -ExpandProperty FullName
        }
    }
}
foreach ($root in $roots) {
    $x64 = Join-Path $root 'x64'
    if (!(Test-Path -LiteralPath $x64)) { continue }
    foreach ($dir in Get-ChildItem -LiteralPath $x64 -Directory -Filter 'Microsoft.VC*.CRT') {
        if ($dir.Name -notmatch '^Microsoft\.VC14[3-9]\.CRT$') { continue }
        $files = foreach ($name in $names) {
            $file = Join-Path $dir.FullName $name
            if (!(Test-Path -LiteralPath $file -PathType Leaf)) { continue }
            $sig = Get-AuthenticodeSignature -LiteralPath $file
            if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch '(^|, )O=Microsoft Corporation(,|$)') {
                throw "Unverified Microsoft runtime file $file ($($sig.Status))"
            }
            [PSCustomObject]@{
                file = $file
                version = (Get-Item -LiteralPath $file).VersionInfo.FileVersion
                sha256 = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
            }
        }
        if (@($files).Count -eq $names.Count) {
            ConvertTo-Json -InputObject $files -Compress
            exit 0
        }
    }
}
throw 'Missing Visual Studio x64 redistributable runtime. Install MSVC v143 or later, or set VCToolsRedistDir to its VC\Redist\MSVC\<version> folder.'
