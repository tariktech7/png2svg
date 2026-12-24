[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('\A[0-9]+\.[0-9]+\.[0-9]+\z')]
    [string]$Version,

    [string]$Out = ''
)

$ErrorActionPreference = 'Stop'

if (-not $Out) {
    $Out = Join-Path (Split-Path -Parent $PSScriptRoot) 'dist\winget'
}

$identifier = 'tariktech7.png2svg'
$repository = 'https://github.com/tariktech7/png2svg'
$installerUrl = "$repository/releases/download/v$Version/png2svg-setup.exe"
$schemaVersion = '1.9.0'
$tempInstaller = Join-Path ([System.IO.Path]::GetTempPath()) "png2svg-winget-$([guid]::NewGuid()).exe"

try {
    Invoke-WebRequest -UseBasicParsing -Uri $installerUrl -OutFile $tempInstaller
    $sha256 = (Get-FileHash -LiteralPath $tempInstaller -Algorithm SHA256).Hash
} finally {
    if (Test-Path -LiteralPath $tempInstaller) {
        Remove-Item -LiteralPath $tempInstaller -Force
    }
}

$versionManifest = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.version.$schemaVersion.schema.json

PackageIdentifier: $identifier
PackageVersion: '$Version'
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $schemaVersion
"@

$installerManifest = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.installer.$schemaVersion.schema.json

PackageIdentifier: $identifier
PackageVersion: '$Version'
InstallerType: exe
Scope: user
InstallModes:
  - silent
  - interactive
InstallerSwitches:
  Silent: '/quiet'
  SilentWithProgress: '/quiet'
UpgradeBehavior: install
FileExtensions:
  - png
  - jpg
  - jpeg
  - jfif
  - webp
  - heic
  - heif
  - avif
  - gif
  - tif
  - tiff
  - bmp
  - ico
  - pspj
Installers:
  - Architecture: x64
    InstallerUrl: $installerUrl
    InstallerSha256: '$sha256'
    AppsAndFeaturesEntries:
      - DisplayName: png2svg
        Publisher: png2svg contributors
        ProductCode: png2svg
ManifestType: installer
ManifestVersion: $schemaVersion
"@

$localeManifest = @"
# yaml-language-server: `$schema=https://aka.ms/winget-manifest.defaultLocale.$schemaVersion.schema.json

PackageIdentifier: $identifier
PackageVersion: '$Version'
PackageLocale: en-US
Publisher: tariktech7
PublisherUrl: https://github.com/tariktech7
PublisherSupportUrl: $repository/issues
PrivacyUrl: $repository/blob/main/PRIVACY.md
PackageName: png2svg
PackageUrl: $repository
License: MIT
LicenseUrl: $repository/blob/main/LICENSE
ShortDescription: Turns PNG, JPEG, WebP, HEIC and other pictures into clean SVG vector graphics, offline.
Description: Convert images to SVG, edit colours, and export STL or multicolour 3MF for 3D printing. All conversion runs locally.
Tags:
  - svg
  - vector
  - converter
  - png
  - 3d-print
ReleaseNotesUrl: $repository/releases/tag/v$Version
ManifestType: defaultLocale
ManifestVersion: $schemaVersion
"@

$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
$manifestDir = Join-Path $outputPath "manifests\t\tariktech7\png2svg\$Version"
[System.IO.Directory]::CreateDirectory($manifestDir) | Out-Null

$manifests = @{
    "$identifier.yaml" = $versionManifest
    "$identifier.installer.yaml" = $installerManifest
    "$identifier.locale.en-US.yaml" = $localeManifest
}
foreach ($file in $manifests.Keys) {
    $path = Join-Path $manifestDir $file
    [System.IO.File]::WriteAllText($path, $manifests[$file] + [Environment]::NewLine)
}

Write-Output $manifestDir
