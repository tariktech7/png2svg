# Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).

## What is signed

The Windows files of each release on
[GitHub Releases](https://github.com/tariktech7/png2svg/releases):
`png2svg-setup.exe`, `png2svg.exe` and the `png2svg.exe` inside
`png2svg-portable.zip`. They are built from the tagged source of this
repository by the [release workflow](.github/workflows/release.yml) on
GitHub's own build machines, never on a personal computer. Only files built
from this repository are signed, nothing from anyone else.

The Microsoft Store version is signed by Microsoft, not by this certificate.

## Team

| Role | Members |
|---|---|
| Authors (write and commit the code) | [tariktech7](https://github.com/tariktech7) |
| Reviewers (review changes from anyone who is not a committer) | [tariktech7](https://github.com/tariktech7) |
| Approvers (approve each signing request) | [tariktech7](https://github.com/tariktech7) |

Every member uses multi-factor authentication for GitHub and SignPath.

## Privacy

This program will not transfer any information to other networked systems
unless specifically requested by the user or the person installing or
operating it. The one exception is the update check of the GitHub version: at
start it reads the public list of releases from `api.github.com`; nothing is
sent, and `PNG2SVG_NO_UPDATE=1` turns it off. See [PRIVACY.md](PRIVACY.md).

## Installing and removing

The setup program installs per user without administrator rights, changes no
default program and uninstalls completely from *Settings > Apps*. The portable
version changes nothing on the system.
