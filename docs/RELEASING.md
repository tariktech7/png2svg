# Releasing

Every release goes out on GitHub and in the Microsoft Store together, with the
same version number and the same build. A version that is only in one place is
not released.

1. Raise the project version in `Cargo.toml`, `installer/Cargo.toml`, both
   `Cargo.lock` files, and `VERSION` in `mcp/server.js`. Update `NEEDS` in
   `mcp/server.js` if the MCP server depends on the change.
2. Run `cargo test --locked` and `tools\package.bat` to try the build locally. It makes,
   from one build, `png2svg-setup.exe`, `png2svg-portable.zip` and
   `png2svg.exe` for GitHub (the in-app updater downloads `png2svg.exe`) and
   `png2svg-<version>.msix` for the Store.
   Then run `cargo test --locked --release --manifest-path installer/Cargo.toml`.
3. Before tagging, write and commit short notes in
   `docs/release-notes/v<version>.md`. Commit the release changes, tag
   `v<version>`, and push the commit and tag. The tag starts the
   [release workflow](../.github/workflows/release.yml). It checks that the
   tag, app and installer versions match and runs both Rust test suites.
   It builds the files from the tagged source and, once SignPath is set up,
   sends the three GitHub files for signing.
4. SignPath: approve the signing request (see [CODE_SIGNING.md](../CODE_SIGNING.md)).
5. The workflow publishes the GitHub release as *Latest* with the release
   files. It uses the notes file committed before tagging when present and
   generates release notes otherwise.
6. Microsoft Store (Partner Center > png2svg, Store ID `9PLBSM523LWQ`): take
   `png2svg-store-msix` from the workflow run, *Update* the submission, replace
   the package under *Packages*, put the same notes under *What's new in this
   version*, and submit for certification. See [STORE.md](STORE.md).
7. Once the Store has certified it (usually one to three days), check that
   <https://apps.microsoft.com/detail/9PLBSM523LWQ> shows the new version.

Submit the first winget version by hand. After it is accepted and `WINGET_TOKEN`
is set, the release workflow submits later versions after publishing on GitHub.
See [WINGET.md](WINGET.md).
