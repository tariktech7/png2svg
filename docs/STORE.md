# Microsoft Store

The Store version is the same program in an MSIX package. Microsoft signs the
package after certification, so Windows installs it without the SmartScreen
warning, and the Store keeps it up to date.

What differs from the setup:

- No update check: the program sees it runs from a package
  (`update::store_managed`) and leaves updates to the Store. The package asks
  for no network access.
- "Open with" for PNG, JPEG, BMP and `.pspj`, and the `png2svg` command in a
  terminal, come from the manifest (`store/AppxManifest.xml`), not from the
  registry. Uninstalling removes them.

## Build

```powershell
cargo build --release
powershell -ExecutionPolicy Bypass -File tools\make-msix.ps1 -Store
```

`-Store` uses the identity Partner Center gave png2svg (Store ID
`9PLBSM523LWQ`, <https://apps.microsoft.com/detail/9PLBSM523LWQ>). The result
is `dist\png2svg-<version>.msix`; upload it unsigned.

## Try it first

```powershell
powershell -ExecutionPolicy Bypass -File tools\make-msix.ps1 -Install
```

This builds a package with a test identity, signs it with a test certificate of
your own and installs it. The first time, Windows has to trust that
certificate: the script prints the one command to run as administrator.
Remove the test copy with `Get-AppxPackage png2svg.test | Remove-AppxPackage`.

## New version

Raise the version in `Cargo.toml`, build with `-Store`, then in Partner Center
open png2svg, *Update* the submission, replace the package under *Packages*,
add a line to *What's new*, and submit. Certification usually takes one to
three days.

Notes from the first submission: a full-trust desktop app needs a privacy
policy URL (PRIVACY.md) and a short reason for `runFullTrust` under
*Submission options*; screenshots must be at least 1366 x 768. Screenshots
show only pictures drawn for png2svg: no logos, clubs, flags or pictures of
others (the Windows wallpapers are not ours to show).
