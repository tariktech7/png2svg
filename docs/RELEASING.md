# Releasing png2svg

1. Bump and commit the versions in `Cargo.toml`, `Cargo.lock`,
   `installer/Cargo.toml` and `installer/Cargo.lock`.
2. Wait for the Windows workflow on the release commit to pass. Tag that exact
   commit (for example `git tag -a v1.11.1 -m "png2svg v1.11.1"`) and push the
   tag. Do not move an existing published tag.
3. Wait for the workflow **on the tag**. Download and unpack its
   `png2svg-windows-x64` artifact. Use the four files inside it, not the outer
   Actions artifact ZIP. Confirm the tag run and release record point to the
   same commit.
4. Create a draft GitHub release for the tag. Attach `png2svg.exe`,
   `png2svg-setup.exe`, `png2svg-portable.zip` and `SHA256SUMS.txt`. The app's
   updater needs the bare EXE under that exact name.
5. Publish only after all four files are present. Download the three binaries
   from the public release, compare SHA-256 against the manifest and check that
   the public latest release is the expected version.
