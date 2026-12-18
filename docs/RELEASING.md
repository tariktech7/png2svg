# Releasing

Every release goes out on GitHub and in the Microsoft Store together, with the
same version number and the same build. A version that is only in one place is
not released.

1. Raise `version` in `Cargo.toml` and `installer/Cargo.toml` (and the
   `NEEDS` line in `mcp/server.js` if the MCP server depends on the change).
2. `cargo test`, then `tools\package.bat`. It builds, from one build:
   - `dist\png2svg-setup.exe`, `dist\png2svg-portable.zip`, `dist\png2svg.exe`
     for GitHub (the in-app updater downloads `png2svg.exe`),
   - `dist\png2svg-<version>.msix` for the Store.
3. Commit, tag `v<version>`, push both.
4. GitHub: a release for the tag, marked *Latest*, with the three files and
   short notes: what changed, which file is for what, known limits.
5. Microsoft Store (Partner Center > png2svg, Store ID `9PLBSM523LWQ`):
   *Update* the submission, replace the package under *Packages* with the new
   `.msix`, put the same notes under *What's new in this version*, and submit
   for certification. See [STORE.md](STORE.md).
6. Once the Store has certified it (usually one to three days), check that
   <https://apps.microsoft.com/detail/9PLBSM523LWQ> shows the new version.
