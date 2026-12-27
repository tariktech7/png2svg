# Run inside an interactive Windows test session. No install or registry changes.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Exe,
    [string]$ReportRoot = $env:TEMP,
    [switch]$RequireSoftware
)
$ErrorActionPreference = 'Stop'
$Exe = (Resolve-Path -LiteralPath $Exe).Path
$out = Join-Path $ReportRoot ("renderer-" + [Guid]::NewGuid().ToString('N'))
[void](New-Item -ItemType Directory -Force -Path $out)
Write-Output "Evidence: $out"
Add-Type -AssemblyName System.Drawing

# An original, deterministic image: these two colors must appear in the actual
# rendered editor, not just in a successfully created window or a CLI image.
$fixture = Join-Path $out 'two-colors.png'
$bmp = New-Object System.Drawing.Bitmap 64,64
$g = [Drawing.Graphics]::FromImage($bmp)
try {
    $g.FillRectangle([Drawing.Brushes]::Cyan, 0, 0, 32, 64)
    $g.FillRectangle([Drawing.Brushes]::Magenta, 32, 0, 32, 64)
    $bmp.Save($fixture, [Drawing.Imaging.ImageFormat]::Png)
} finally { $g.Dispose(); $bmp.Dispose() }

function Test-Editor([string]$Name, [bool]$OpenFixture) {
    $shot = Join-Path $out "$Name.bmp"
    $start = New-Object Diagnostics.ProcessStartInfo
    $start.FileName = $Exe
    $start.UseShellExecute = $false
    $start.CreateNoWindow = $true
    $start.RedirectStandardError = $true
    $start.EnvironmentVariables['LOCALAPPDATA'] = Join-Path $out 'profile'
    $start.EnvironmentVariables['PNG2SVG_NO_UPDATE'] = '1'
    $start.EnvironmentVariables['PNG2SVG_SHOT'] = $shot
    $start.EnvironmentVariables.Remove('WGPU_POWER_PREF')
    $start.EnvironmentVariables.Remove('PNG2SVG_RENDERER')
    $start.EnvironmentVariables.Remove('PNG2SVG_SHOT_POSE')
    if ($OpenFixture) {
        $start.Arguments = '"' + $fixture + '"'
        $start.EnvironmentVariables['PNG2SVG_SHOT_POSE'] = 'original'
    }
    $p = [Diagnostics.Process]::Start($start)
    try {
        $errorText = $p.StandardError.ReadToEndAsync()
        $timedOut = -not $p.WaitForExit(90000)
        if ($timedOut) {
            $p.Kill()
            if (-not $p.WaitForExit(5000)) { throw "$Name did not stop after timeout" }
        }
        $log = $errorText.GetAwaiter().GetResult()
        Set-Content -LiteralPath (Join-Path $out "$Name.log") -Value $log
        Write-Output $log
        if ($timedOut) { throw "$Name did not capture a frame and close within 90 seconds." }
        if ($p.ExitCode -ne 0) { throw "$Name exited $($p.ExitCode)" }
        if ($log -notmatch 'png2svg renderer: backend=Dx12;') { throw 'DX12 was not confirmed.' }
        if ($RequireSoftware -and $log -notmatch 'backend=Dx12; device_type=Cpu;') {
            throw 'Not a software-adapter test: the selected DX12 adapter is not CPU.'
        }
    } finally { $p.Dispose() }
    $img = [Drawing.Bitmap]::new($shot)
    try {
        if ($img.Width -lt 320 -or $img.Height -lt 240) { throw "$Name frame too small" }
        $colors = New-Object 'System.Collections.Generic.HashSet[int]'
        $cyan = 0; $magenta = 0
        for ($y=0; $y -lt $img.Height; $y+=4) {
            for ($x=0; $x -lt $img.Width; $x+=4) {
                $c = $img.GetPixel($x,$y)
                [void]$colors.Add($c.ToArgb())
                if ($c.R -lt 40 -and $c.G -gt 210 -and $c.B -gt 210) { $cyan++ }
                if ($c.R -gt 210 -and $c.G -lt 40 -and $c.B -gt 210) { $magenta++ }
            }
        }
        if ($colors.Count -lt 16) { throw "$Name returned a blank or near-blank frame" }
        if ($OpenFixture -and ($cyan -lt 16 -or $magenta -lt 16)) {
            throw "Fixture colors missing in painted editor (cyan=$cyan, magenta=$magenta)"
        }
    } finally { $img.Dispose() }
}
Test-Editor 'start' $false
Test-Editor 'picture' $true
$svg = Join-Path $out 'two-colors.svg'
& $Exe convert $fixture -o $svg
if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $svg)) { throw 'CLI conversion failed' }
[xml]$result = Get-Content -Raw -LiteralPath $svg
if ($result.DocumentElement.LocalName -ne 'svg' -or -not $result.DocumentElement.HasChildNodes) {
    throw 'CLI output was not a populated SVG.'
}
Write-Output 'Passed: default launch, rendered input, clean exits and CLI export.'
