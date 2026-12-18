# dotfiles-tui

Pick, stow and unstow dotfiles packages in the terminal. [GNU Stow](https://www.gnu.org/software/stow/) creates the links. Made for [my dotfiles repo](https://github.com/TheAxelander/dotfiles), but works with any repo that has a `dotfiles.yaml`.

## Install

Needs `stow`. Binaries exist for Linux (x86_64, aarch64) and macOS (Apple Silicon):

```bash
mkdir -p ~/.local/bin
curl -fL -o ~/.local/bin/dotfiles-tui \
  "https://github.com/TheAxelander/dotfiles-tui/releases/latest/download/dotfiles-tui-$(uname -s)-$(uname -m)"
chmod +x ~/.local/bin/dotfiles-tui
```

## Usage

```bash
dotfiles-tui                      # interactive list
dotfiles-tui git zsh ssh          # stow or re-stow these packages without the list
dotfiles-tui --dry-run git zsh    # only print what would be done
dotfiles-tui --list               # packages and their status
dotfiles-tui --dir ~/other-repo   # default: ~/.dotfiles
```

In the list, the checkbox is what you want and the status is what exists now. Packages that are already stowed start checked.

| Status | Checked | Unchecked |
|---|---|---|
| `not stowed`, `conflict` | stow | nothing |
| `stowed`, `partial` | re-stow | unstow |

Nothing changes before you confirm.

### What happens to existing files

- Files in the way are moved to `~/.local/state/dotfiles-tui/backups/<timestamp>/`. If stow fails, they are moved back.
- If a parent folder such as `~/.config` is itself a symlink to somewhere else, the package is refused.
- Unstowing removes only links of that package. Backups are not restored automatically.

### Scripts

Each package prints `<name>: changed`, `<name>: unchanged` or `<name>: failed`. Packages that are not named are left alone.

| Exit code | Meaning |
|---|---|
| 0 | Success |
| 1 | At least one package failed, or another error |
| 2 | Unknown package or wrong arguments; nothing was changed |

## dotfiles.yaml

```yaml
packages:
  git:                            # name of the folder in the repo
    description: Git config
    os: linux                     # linux or macos; both if missing
  git-macos:
    description: Git config for macOS
    os: macos
  ssh:
    description: SSH hosts
    private_dirs: [.ssh]          # created with mode 0700 if missing
  zsh:
    description: zsh config
    files:                        # written instead of linked
      - path: .zshrc
        content: |
          source "$HOME/.config/myzsh/.zshrc"
```

| Key | Required | Meaning |
|---|---|---|
| `description` | yes | Text shown in the list |
| `os` | no | `linux` or `macos`. Without it, the package is offered on both |
| `private_dirs` | no | Folders to create with mode 0700 if they are missing |
| `files` | no | Files to write instead of link, each with `path` and `content` |

- Folders that are not listed are not offered.
- A file under `files` is left alone if it already contains the given lines, so you can add your own. Unstowing removes it only if it was not edited.
- Two packages for the same system cannot own the same file.
- Stow's built-in ignore list applies. A `.stow-local-ignore` inside a package is not supported.

## Development

```bash
cargo test    # needs stow; only uses temporary home folders
```

To release:

1. Add a section such as `## 1.1 (2027-01-31)` at the top of [CHANGELOG.md](CHANGELOG.md). It becomes the release notes.
2. Set the version in `Cargo.toml` (`1.1.0` for `1.1`) and run `cargo check` to update `Cargo.lock`.
3. Push a tag with the same version as the changelog: `1.1`.

## AI disclosure

This repo has been fully created using [Claude](https://claude.com/claude-code).
