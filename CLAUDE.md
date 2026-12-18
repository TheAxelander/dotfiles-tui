# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Commands

```bash
cargo test --locked                                          # needs GNU Stow in PATH
cargo test --test apply fresh_install                        # one integration test (name filter)
cargo test --lib ui::tests                                   # unit tests of one module
cargo fmt --check                                            # CI fails on this
cargo clippy --locked --all-targets -- -D warnings           # CI fails on this
```

`cargo run` without `--dir` reads `~/.dotfiles`, and stowing always targets the real `$HOME`. To try changes by hand, set `HOME` to a temporary folder, or use only `--list` or `--dry-run`.

## Architecture

A Rust library plus a thin binary around GNU Stow. The README documents user-visible behavior (status table, exit codes, `dotfiles.yaml` keys); keep it in sync when that changes.

Data flows in one direction:

1. `manifest.rs` parses `dotfiles.yaml` and turns it into `Package`s for one OS, including the list of files stow would link (`Package.links`).
2. `plan.rs` is read-only. `State::inspect` compares a package with the home folder and yields a `Status`, the conflicts, the generated files to write and, if stowing must be refused, `blocked`. `Action::new(status, wanted)` is the only place that decides what to do. `State::steps` produces the text for the confirm screen and `--dry-run`.
3. `apply.rs` makes all changes to the home folder. `Session::run` never returns an error; failures go into the `Report`, so the other packages continue.
4. `main.rs` (CLI) and `ui.rs` (ratatui) are two front ends for the same `State`/`Action`/`Session` code. Naming packages on the command line always runs `Restow`; unstowing is only possible in the UI.

`Env` (home, repo, OS) is passed everywhere instead of reading `$HOME` or the current OS, which is what lets tests use a temporary home. `Env::new` canonicalizes both folders, and link comparison relies on that.

### Constraints that are easy to break

- The tool predicts what stow will do, so its logic has to match stow's: `is_ignored` in `manifest.rs` copies stow's built-in ignore list, and `points_to` in `plan.rs` accepts only relative links because stow does not treat absolute ones as its own.
- `run_stow` sets `HOME=/`, removes `STOW_DIR` and runs in `/`, so that the user's `.stowrc` and `.stow-global-ignore` have no effect. It always uses `--no-folding`, but `plan.rs` must still recognize whole folders linked by earlier stow calls without that flag.
- Stow 2.3 (Ubuntu 24.04) and 2.4 must both work. 2.3 refuses to unstow a package if something else is in place of one of its links, so `Session::unstow` passes `--ignore` for those paths.
- `changed` or `unchanged` comes from comparing `snapshot()` before and after the action, not from stow's output. Anything new that an action can modify must be added to `Snapshot`.
- Conflicting files are moved to the backup folder before stow runs and moved back if a later step fails. Steps that can fail belong in `Session::replace`, so that this rollback covers them.
- `<name>: <outcome>` lines on stdout are read by scripts. Error details go to stderr.
- `Manifest::check` validates packages for both systems, not only the current one.

### Tests

`tests/apply.rs` runs the real `stow` and the compiled binary in a `Sandbox` with a temporary home. `ui.rs` has its own unit tests that press keys and check the rendered screen.

## Releases

See "Development" in the README. The release workflow runs on a pushed version tag and fails unless `Cargo.toml` has the matching version (tag `1.1` → `1.1.0`) and `CHANGELOG.md` has a `## 1.1 (date)` section, which becomes the release notes. The asset names match `uname -s`-`uname -m`, which the install command in the README depends on.
