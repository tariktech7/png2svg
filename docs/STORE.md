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
powershell -ExecutionPolicy Bypass -File tools\make-msix.ps1 -Name <Package/Identity/Name> -Publisher "<Package/Identity/Publisher>" -PublisherName "<Package/Properties/PublisherDisplayName>"
```

The three values are in Partner Center under *Product management > Product
identity*. The result is `dist\png2svg-<version>.msix`; upload it unsigned.

## Try it first

```powershell
powershell -ExecutionPolicy Bypass -File tools\make-msix.ps1 -Install
```

This builds a package with a test identity, signs it with a test certificate of
your own and installs it. The first time, Windows has to trust that
certificate: the script prints the one command to run as administrator.
Remove the test copy with `Get-AppxPackage png2svg.test | Remove-AppxPackage`.

## First submission

1. Create a developer account at <https://storedeveloper.microsoft.com>
   (individual, free; it asks for an ID check).
2. Partner Center > *Apps and games* > *New product* > *MSIX or PWA app*, and
   reserve the name **png2svg**.
3. Build with the values from *Product identity* (above).
4. Fill in the submission: pricing (free), category *Photo & video*, a privacy
   policy URL (the program collects nothing; a page in this repository is
   enough), at least one screenshot (`docs/img/*.png`), and the description.
5. Under *Packages*, upload the `.msix`. Certification usually takes one to
   three days.

For every new version: raise the version in `Cargo.toml`, build, and upload the
new package in a new submission.
