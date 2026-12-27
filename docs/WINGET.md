# Publishing on winget

## First submission

From the repository root, generate the manifests for the current published
release. This example uses `2.0.2`. Use `-Out` to change the output root.

```powershell
.\tools\winget-manifest.ps1 -Version 2.0.2
$manifest = '.\dist\winget\manifests\t\tariktech7\png2svg\2.0.2'
```

Fork [`microsoft/winget-pkgs`](https://github.com/microsoft/winget-pkgs), copy the
version folder into the matching path under `manifests\t\tariktech7\png2svg\`,
and open a pull request. You can also submit with `wingetcreate submit $manifest`.

## Local testing

Enable local manifest installs once from an elevated terminal with
`winget settings --enable LocalManifestFiles`, then run these commands with
`$manifest` set to the generated version folder.

```powershell
winget validate --manifest $manifest
winget install --manifest $manifest
```

## Later releases

Once the first submission is accepted, add a GitHub classic personal access
token with the `public_repo` scope as the repository Actions secret
`WINGET_TOKEN`. The release workflow then opens a winget-pkgs update PR
automatically after publishing each tagged GitHub release.

## Windows renderer verification (candidate branch)

Run the gate on the exact build proposed for WinGet, not on a locally rebuilt
copy. The default editor on Windows uses Direct3D 12; wgpu prefers hardware
and may select Windows' CPU adapter (WARP) if no suitable hardware is present.
A usable D3D12 device and window surface are still required. If a previously
working system has an OpenGL 2+ driver but fails with D3D12, set
`PNG2SVG_RENDERER=glow` for that process to use the previous renderer.
Do **not** set it for the gate. The CLI does not start either renderer.

1. The separate branch CI builds with the normal static CRT, runs both test
   suites, installs the candidate with the real `/quiet` switch and tests the
   installed executable. It uploads frame captures and adapter logs. This is
   **not** a vGPU-disabled Sandbox test unless independently demonstrated.
2. On a Windows host with Windows Sandbox, put the candidate setup and
   `tools/check-windows-renderer.ps1` in a dedicated local folder containing
   **only these files**. Configure a `.wsb` as below, changing the host path.
   Never uninstall an existing personal installation as part of this test.
   The mapped folder is read-only and the guest has no network access.

   ```xml
   <Configuration>
     <VGpu>Disable</VGpu>
     <Networking>Disable</Networking>
     <ClipboardRedirection>Disable</ClipboardRedirection>
     <MappedFolders><MappedFolder>
       <HostFolder>C:\png2svg-renderer-candidate</HostFolder>
       <SandboxFolder>C:\candidate</SandboxFolder>
       <ReadOnly>true</ReadOnly>
     </MappedFolder></MappedFolders>
   </Configuration>
   ```
3. In the **fresh guest** run PowerShell. No graphics drivers or tools should
   be installed. `-RequireSoftware` requires the *actual* selected Direct3D
   adapter to report CPU; disabling vGPU by itself is not proof.

   ```powershell
   $setup = 'C:\candidate\png2svg-setup.exe'
   Get-FileHash $setup -Algorithm SHA256
   $p = Start-Process $setup '/quiet' -Wait -PassThru
   if ($p.ExitCode -ne 0) { throw "Setup failed: $($p.ExitCode)" }
   $exe = "$env:LOCALAPPDATA\Programs\png2svg\png2svg.exe"
   Get-FileHash $exe -Algorithm SHA256
   powershell -NoProfile -ExecutionPolicy Bypass -File C:\candidate\check-windows-renderer.ps1 -Exe $exe -RequireSoftware
   if ($LASTEXITCODE -ne 0) { throw "GUI/CLI check failed" }
   $p = Start-Process $setup '/uninstall','/quiet' -Wait -PassThru
   if ($p.ExitCode -ne 0) { throw "Uninstall failed: $($p.ExitCode)" }
   ```

The check opens the normal empty editor, then opens a cyan/magenta fixture,
reads the actual rendered frames back from the renderer, checks the colored
image pixels, waits for clean exits and converts the fixture to SVG via CLI.
It uses a temporary editor profile and disables network update checks.
Record the Windows build, exact hashes, adapter name/type, exit codes and
frame evidence **before** closing Sandbox. Also run the same check without
`-RequireSoftware` on a GPU-equipped machine and verify the logged adapter
is hardware. For a new public version, still validate and install the real
WinGet manifests and wait for Microsoft's review; this gate cannot approve it.
