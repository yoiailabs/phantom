# Phantom

Give each coding task a name, a separate directory and a note explaining why it
exists. Run commands by name without leaving your current directory. Phantom
uses Git worktrees underneath; it does not launch agents, open PRs or merge code.

[日本語](README.ja.md) · [CLI reference](docs/commands.md) · [Agent skill](skills/phantom/SKILL.md)

## Install the preview

[Phantom v9.0.0-preview.1](https://github.com/yoiailabs/phantom/releases/tag/v9.0.0-preview.1)
requires Git 2.44+ on macOS or Linux (arm64 or x64). This is an opt-in
prerelease. Sign in with a recent version of GitHub CLI, then verify and
install the preview from an empty directory. Check for an existing
`~/.local/bin/phantom` first: the installer can replace it.

```sh
gh release download v9.0.0-preview.1 --repo yoiailabs/phantom --pattern install.sh &&
gh attestation verify install.sh --repo yoiailabs/phantom --signer-workflow yoiailabs/phantom/.github/workflows/release-compile.yml &&
sh install.sh --version v9.0.0-preview.1 --verify-attestation
```

Add `~/.local/bin` to your `PATH` if needed. Alternatively, download the
archive for your platform from the release and verify it against `SHA256SUMS`.

## Build from source

To build instead, use the Rust version pinned in `rust-toolchain.toml`.
From this checkout:

```sh
cargo build --locked
export PATH="$PWD/target/debug:$PATH"
phantom help
```

## One workspace per task

In a repository with at least one commit:

```sh
phantom create login --note 'Investigate a timeout after sign-in'
phantom exec login -- git status --short
phantom note login --append 'Only reproducible after token refresh'
phantom list
phantom show login
phantom path login
```

`create` prints an absolute path. `exec` forwards the exact arguments after
`--`, standard streams and exit status. A workspace separates files, not
credentials or processes. Only run commands you trust.

The first nonblank line of the note appears in `list`. Read it with
`phantom note login`, replace it with `phantom note login 'New purpose'` or
pipe text into `phantom note login -`. Notes are local and never part of a
commit. Use `.` inside a workspace, e.g. `phantom note .`. Use
`phantom list --json` for the full records.

## Choose a base

Phantom uses the locally recorded default branch without refreshing remote
refs. In a partial clone, Git may download missing objects during checkout.
If the repository has a `develop` branch, you can override the base once or
set it for future workspaces in that repository:

```sh
phantom config get base
phantom create preview --base develop
phantom config set base develop
phantom config unset base
phantom remove preview
```

## Copy local settings on creation

Available in [source builds](#build-from-source), not in `v9.0.0-preview.1`.
To bring local settings into new workspaces, put a `.worktreeinclude` file
at the root of the primary checkout. For example:

```gitignore
/.env
config/**/*.local
!config/prod.local
```

`phantom create` copies the root `.env` and matching files under `config/`
except `config/prod.local`. Only files Git ignores in **both** the primary
checkout and the new workspace qualify. Copies are independent, not synced.
Even an unchanged copy blocks removal until you move it out. Phantom skips
copying if it can't verify the primary checkout or if a sparse checkout
leaves out tracked files.

Review the patterns before sharing local data with a task. To skip the file
entirely, run `phantom create review --no-include`.
[Matching rules and recovery](docs/commands.md#copying-ignored-files).

## Clean up

Save any note you still need, then run from outside the workspace:

```sh
phantom remove login --dry-run
phantom remove login
```

Removal deletes the directory and note but **keeps the branch and commits**.
It refuses changed, untracked or ignored files, including `.env`, as well as
an active `phantom exec`. [Safety and recovery](docs/commands.md#removal).

## Agent skill

```sh
phantom skill show
phantom skill install
```

This writes the bundled CLI manual to `~/.agents/skills/phantom/SKILL.md`.
Use `phantom skill install --dir "$HOME/.claude/skills"` for a different
skills directory. No agent login, GitHub account or download is required.

See the [changelog](CHANGELOG.md), [contributing guide](CONTRIBUTING.md) and [MIT license](LICENSE).
