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
