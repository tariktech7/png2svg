<#
.SYNOPSIS
  Builds dist\png2svg-<version>.msix for the Microsoft Store.

.DESCRIPTION
  Uses the release build in target\release (run `cargo build --release` first)
  and makeappx.exe from the Windows SDK. The Store signs the package itself,
  so the upload needs no certificate.

  Name, Publisher and PublisherName come from Partner Center: open the app,
  then Product management > Product identity. Without them the package gets a
  test identity that only serves -Install.

.PARAMETER Store
  Uses the identity of png2svg in the Microsoft Store (Store ID 9PLBSM523LWQ):
  the package to upload.

.PARAMETER Install
  Signs the package with a test certificate of this user and installs it, to
  try it before the upload. Only with the test identity. Windows installs it
  once the test certificate is trusted; the script prints the one command
  (run as administrator) that does that.

.EXAMPLE
  powershell -ExecutionPolicy Bypass -File tools\make-msix.ps1 -Store
.EXAMPLE
  powershell -ExecutionPolicy Bypass -File tools\make-msix.ps1 -Install
#>
param(
    [string]$Name = "png2svg.test",
    [string]$Publisher = "CN=png2svg-test",
    [string]$PublisherName = "png2svg",
    [switch]$Store,
    [switch]$Install
)
$ErrorActionPreference = "Stop"
if ($Store) {
    # Partner Center > png2svg > Product identity.
    $Name = "DadoIT-Solutions.png2svg"
    $Publisher = "CN=5D452926-94B8-4D76-8A54-EB526A342066"
    $PublisherName = "Dado IT-Solutions"
}
$root = Split-Path -Parent $PSScriptRoot

$exe = Join-Path $root "target\release\png2svg.exe"
if (-not (Test-Path $exe)) { throw "No release build. Run: cargo build --release" }

$cargo = Get-Content (Join-Path $root "Cargo.toml") -Raw
if ($cargo -notmatch '(?m)^version\s*=\s*"(\d+)\.(\d+)\.(\d+)"') { throw "No version in Cargo.toml" }
# The Store wants four parts and the last one 0.
$version = "$($Matches[1]).$($Matches[2]).$($Matches[3]).0"

$makeappx = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
    Sort-Object FullName | Select-Object -Last 1
if (-not $makeappx) { throw "makeappx.exe not found: install the Windows SDK" }

$stage = Join-Path $root "target\msix"
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force (Join-Path $stage "Assets") | Out-Null
Copy-Item $exe $stage
Copy-Item (Join-Path $root "LICENSE") $stage
Copy-Item (Join-Path $root "store\Assets\*.png") (Join-Path $stage "Assets")

$escape = { param($s) [System.Security.SecurityElement]::Escape($s) }
$manifest = (Get-Content (Join-Path $root "store\AppxManifest.xml") -Raw).
    Replace("{{NAME}}", (& $escape $Name)).
    Replace("{{PUBLISHER}}", (& $escape $Publisher)).
    Replace("{{PUBLISHER_NAME}}", (& $escape $PublisherName)).
    Replace("{{VERSION}}", $version)
[IO.File]::WriteAllText((Join-Path $stage "AppxManifest.xml"), $manifest, (New-Object Text.UTF8Encoding $false))

# The index of the pictures. Without it Windows only finds the plain names and
# blows the small ones up on a sharp screen.
$makepri = Join-Path (Split-Path $makeappx.FullName) "makepri.exe"
if (-not (Test-Path $makepri)) { throw "makepri.exe not found: install the Windows SDK" }
$priconfig = Join-Path $root "target\priconfig.xml"
& $makepri createconfig /cf $priconfig /dq en-US /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makepri createconfig failed ($LASTEXITCODE)" }
# One file with everything: a second package for each scale is for bundles.
[xml]$xml = Get-Content $priconfig -Raw
$packaging = $xml.SelectSingleNode("//packaging")
if ($packaging) { [void]$packaging.ParentNode.RemoveChild($packaging); $xml.Save($priconfig) }
& $makepri new /pr $stage /cf $priconfig /mn (Join-Path $stage "AppxManifest.xml") /of (Join-Path $stage "resources.pri") /o | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makepri failed ($LASTEXITCODE)" }

$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Force $dist | Out-Null
$out = Join-Path $dist "png2svg-$($version -replace '\.0$','').msix"
& $makeappx.FullName pack /o /h SHA256 /d $stage /p $out | Out-Null
if ($LASTEXITCODE -ne 0) { throw "makeappx failed ($LASTEXITCODE)" }
Write-Host "built $out ($version, $Name)"

if ($Install) {
    if ($Publisher -ne "CN=png2svg-test") {
        throw "-Install needs the test identity; a Store package is installed from the Store."
    }
    $cert = Get-ChildItem Cert:\CurrentUser\My | Where-Object Subject -eq $Publisher | Select-Object -First 1
    if (-not $cert) {
        $cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject $Publisher `
            -CertStoreLocation Cert:\CurrentUser\My -NotAfter (Get-Date).AddYears(5) `
            -TextExtension @("2.5.29.19={text}")
    }
    $signtool = Join-Path (Split-Path $makeappx.FullName) "signtool.exe"
    & $signtool sign /fd SHA256 /sha1 $cert.Thumbprint /s My $out | Out-Null
    if ($LASTEXITCODE -ne 0) { throw "signtool failed ($LASTEXITCODE)" }
    $trusted = Get-ChildItem Cert:\LocalMachine\TrustedPeople | Where-Object Thumbprint -eq $cert.Thumbprint
    if (-not $trusted) {
        $cer = Join-Path $dist "png2svg-test.cer"
        Export-Certificate -Cert $cert -FilePath $cer | Out-Null
        Write-Host ""
        Write-Host "Windows does not trust the test certificate yet. Once, in a PowerShell as administrator:"
        Write-Host "  Import-Certificate -FilePath `"$cer`" -CertStoreLocation Cert:\LocalMachine\TrustedPeople"
        Write-Host "Then run this script with -Install again."
        exit 1
    }
    Get-AppxPackage -Name $Name | Remove-AppxPackage
    Add-AppxPackage -Path $out
    Write-Host "installed: start png2svg from the Start menu, or type png2svg in a new terminal"
}
