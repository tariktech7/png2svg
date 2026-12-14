# Contributing to png2svg

For a bug, open a [GitHub issue](https://github.com/tariktech7/png2svg/issues/new)
with the app version, Windows version, exact steps and what you expected.
For an export issue, include the format (SVG, STL or 3MF), settings and a small
sample you have permission to share. For a CLI issue, include the command.

## Development

Use current stable Rust (1.88 or newer) on Windows with the MSVC C++ Build Tools. From the repository root:

```powershell
cargo test --locked
cargo run --locked -- --version
cargo run --locked -- convert testdata/logo-interlaced.png -o demo.svg
```

For changes to tracing or export, add a small regression test and explain what
the output should preserve. For UI changes, include a screenshot if it helps
review the change. Keep unrelated changes in separate pull requests.

Maintainer release instructions: [docs/RELEASING.md](docs/RELEASING.md).
