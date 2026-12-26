# Contributing

Branch off `staging` and open your pull request into `staging`.

## Pull request titles

Pull requests are squash-merged, and the title becomes the commit message. [release-please](https://github.com/googleapis/release-please) reads those messages to pick the next version and write the changelog, so titles follow [Conventional Commits](https://www.conventionalcommits.org): `type: what changed`, or `type(area): what changed`. The `conventional title` check fails otherwise.

| Type | Use it for | Next version |
|---|---|---|
| `feat` | a new feature | minor: 0.2.0 → 0.3.0 |
| `fix`, `perf`, `revert` | a bug fix, a speed-up, undoing a change | patch: 0.2.0 → 0.2.1 |
| `docs`, `refactor`, `test`, `build`, `ci`, `style`, `chore` | everything users don't notice | no release, not in the changelog |

A change that breaks existing use gets a `!` after the type (`feat!: …`). It raises the minor version while we're below 1.0, and the major version after that. A `BREAKING CHANGE:` line in any commit of the branch counts too, because commit messages end up in the squash commit.

## Dependency updates

Dependabot opens pull requests each week for the crates, for the Rust version in `rust-toolchain.toml` and for the GitHub Actions, which are pinned to a commit. Their `build(deps)` and `ci(deps)` titles don't start a release, so the update ships with the next one. If users need it sooner, for example because it fixes a vulnerability, change the title to `fix(deps): …` before merging.

The `cargo audit` check looks for known vulnerabilities in `Cargo.lock`, each week and when a pull request changes that file. To run it yourself: `cargo install cargo-audit --locked`, then `cargo audit`.

## Before you push

- Run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` and `make check`.
- If you changed anything in `scripts/` or `packaging/`, run `shellcheck scripts/*.sh packaging/*.sh tests/test_packages.sh`.
- CI builds the `.deb` and `.rpm` and installs them in clean containers. To try that yourself, see the last step in `.github/workflows/ci.yml`. It needs docker.
- `cargo test` tries X11 on a virtual screen, and skips that without `Xvfb` (`sudo apt install xvfb`).
- If you changed `src/kwin.js`, run `npm ci` once, then `npm run lint` and `npm test`.
- No test runs `src/kwin_border.qml`. If you changed it, try it on KDE Plasma, on 5 and 6 if you can: `claude-focus test` while another window has the focus.
- If you changed anything in `extension/`, run `npm ci` once, then `npm run lint` and `npm test` (Node 22.18 or newer 22.x, or 24 and up), and raise the integer `version` in `extension/metadata.json` by one. release-please doesn't do that for you (see [Versioning](README.md#versioning)).
- Leave the version in `Cargo.toml` and `Cargo.lock`, the `version-name` in `extension/metadata.json`, `.release-please-manifest.json` and `CHANGELOG.md` alone. The release pull request updates them.
