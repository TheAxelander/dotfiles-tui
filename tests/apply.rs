//! Runs real stow, always in a temporary home folder.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use dotfiles_tui::Env;
use dotfiles_tui::apply::{Outcome, Report, Session};
use dotfiles_tui::manifest::{Manifest, Os, Package};
use dotfiles_tui::plan::{Action, State, Status};
use tempfile::TempDir;

const MANIFEST: &str = r#"
packages:
  git:
    description: Git config
    os: linux
  git-macos:
    description: Git config for macOS
    os: macos
  kitty:
    description: kitty terminal
  ssh:
    description: SSH hosts
    private_dirs: [.ssh]
  zsh:
    description: zsh config
    files:
      - path: .zshrc
        content: |
          source "$HOME/.config/myzsh/.zshrc"
"#;
const ZSHRC: &str = "source \"$HOME/.config/myzsh/.zshrc\"\n";

struct Sandbox {
    _dir: TempDir,
    env: Env,
}

impl Sandbox {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let home = dir.path().join("home");
        let repo = home.join(".dotfiles");
        for (path, text) in [
            ("dotfiles.yaml", MANIFEST),
            ("git/.gitconfig", "linux"),
            ("git/README.md", "ignored by stow"),
            ("git-macos/.gitconfig", "macos"),
            ("kitty/.config/kitty/kitty.conf", "kitty"),
            ("kitty/.config/kitty/theme.conf", "theme"),
            ("other/.config/kitty/kitty.conf", "unlisted package"),
            ("ssh/.ssh/config", "ssh"),
            ("zsh/.config/myzsh/.zshrc", "zsh"),
        ] {
            write(&repo.join(path), text);
        }
        let env = Env::new(&home, &repo, Os::Linux).unwrap();
        Self { _dir: dir, env }
    }

    fn home(&self, path: &str) -> PathBuf {
        self.env.home.join(path)
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.home(path)).unwrap()
    }

    fn is_link(&self, path: &str) -> bool {
        self.home(path).is_symlink()
    }

    fn package(&self, name: &str) -> Package {
        let manifest = Manifest::load(&self.env.repo).unwrap();
        manifest
            .select(&self.env.repo, self.env.os, &[name.to_owned()])
            .unwrap()
            .remove(0)
    }

    fn run(&self, name: &str, action: Action) -> Report {
        Session::new(&self.env).run(&self.package(name), action)
    }

    #[track_caller]
    fn expect(&self, name: &str, action: Action, outcome: Outcome) -> String {
        let report = self.run(name, action);
        assert_eq!(report.outcome, outcome, "{report:?}");
        report.notes.join("\n")
    }

    fn status(&self, name: &str) -> Status {
        State::inspect(&self.env, &self.package(name)).status
    }

    /// Files in all backup folders, relative to the folder of their run.
    fn backups(&self) -> Vec<(String, String)> {
        let root = self.home(".local/state/dotfiles-tui/backups");
        let mut found = Vec::new();
        for run in fs::read_dir(root).into_iter().flatten().flatten() {
            assert_eq!(mode(&run.path()), 0o700);
            collect(&run.path(), &run.path(), &mut found);
        }
        found.sort();
        found
    }

    /// Runs the binary with HOME set to the temporary home folder.
    fn cli(&self, args: &[&str]) -> (i32, String, String) {
        let Output {
            status,
            stdout,
            stderr,
        } = Command::new(env!("CARGO_BIN_EXE_dotfiles-tui"))
            .args(args)
            .env("HOME", &self.env.home)
            .output()
            .unwrap();
        (
            status.code().unwrap(),
            String::from_utf8(stdout).unwrap(),
            String::from_utf8(stderr).unwrap(),
        )
    }
}

fn collect(root: &Path, dir: &Path, found: &mut Vec<(String, String)>) {
    for entry in fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            collect(root, &path, found);
        } else {
            let text = match fs::read_link(&path) {
                Ok(target) => format!("-> {}", target.display()),
                Err(_) => fs::read_to_string(&path).unwrap(),
            };
            let name = path.strip_prefix(root).unwrap().display().to_string();
            found.push((name, text));
        }
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn backup(path: &str, text: &str) -> (String, String) {
    (path.to_owned(), text.to_owned())
}

#[test]
fn fresh_install_links_files_into_real_folders() {
    let sandbox = Sandbox::new();
    assert_eq!(sandbox.status("kitty"), Status::NotStowed);
    for name in ["git", "kitty", "ssh", "zsh"] {
        sandbox.expect(name, Action::Stow, Outcome::Changed);
        assert_eq!(sandbox.status(name), Status::Stowed, "{name}");
    }
    assert!(!sandbox.is_link(".config") && !sandbox.is_link(".config/kitty"));
    assert!(sandbox.is_link(".config/kitty/kitty.conf"));
    assert!(!sandbox.home("README.md").exists());
    assert_eq!(sandbox.read(".zshrc"), ZSHRC);
    assert_eq!(mode(&sandbox.home(".ssh")), 0o700);
    assert!(sandbox.backups().is_empty());
}

#[test]
fn second_run_is_unchanged() {
    let sandbox = Sandbox::new();
    for name in ["git", "kitty", "ssh", "zsh"] {
        sandbox.expect(name, Action::Stow, Outcome::Changed);
        sandbox.expect(name, Action::Restow, Outcome::Unchanged);
    }
}

#[test]
fn existing_files_are_backed_up() {
    let sandbox = Sandbox::new();
    write(&sandbox.home(".gitconfig"), "old git");
    write(&sandbox.home(".config/kitty/kitty.conf"), "old kitty");
    write(&sandbox.home(".config/kitty/mine.conf"), "untouched");
    assert_eq!(sandbox.status("git"), Status::Conflict);
    assert_eq!(sandbox.status("kitty"), Status::Conflict);

    let notes = sandbox.expect("git", Action::Stow, Outcome::Changed);
    assert!(notes.contains("backed up ~/.gitconfig to"), "{notes}");
    sandbox.expect("kitty", Action::Stow, Outcome::Changed);
    assert_eq!(
        sandbox.backups(),
        [
            backup(".config/kitty/kitty.conf", "old kitty"),
            backup(".gitconfig", "old git"),
        ]
    );
    assert_eq!(sandbox.read(".config/kitty/mine.conf"), "untouched");
    assert_eq!(sandbox.read(".gitconfig"), "linux");
}

#[test]
fn foreign_links_are_backed_up() {
    let sandbox = Sandbox::new();
    // Broken, absolute, and from a package that is not in the manifest.
    symlink("nowhere", sandbox.home(".gitconfig")).unwrap();
    fs::create_dir_all(sandbox.home(".config/kitty")).unwrap();
    let absolute = sandbox.home(".dotfiles/kitty/.config/kitty/theme.conf");
    symlink(&absolute, sandbox.home(".config/kitty/theme.conf")).unwrap();
    let unlisted = "../../.dotfiles/other/.config/kitty/kitty.conf";
    symlink(unlisted, sandbox.home(".config/kitty/kitty.conf")).unwrap();

    assert_eq!(sandbox.status("kitty"), Status::Conflict);
    sandbox.expect("git", Action::Stow, Outcome::Changed);
    sandbox.expect("kitty", Action::Stow, Outcome::Changed);
    assert_eq!(sandbox.read(".config/kitty/kitty.conf"), "kitty");
    assert_eq!(
        sandbox.backups(),
        [
            backup(".config/kitty/kitty.conf", &format!("-> {unlisted}")),
            backup(
                ".config/kitty/theme.conf",
                &format!("-> {}", absolute.display())
            ),
            backup(".gitconfig", "-> nowhere"),
        ]
    );
}

#[test]
fn a_file_in_place_of_a_folder_is_backed_up() {
    let sandbox = Sandbox::new();
    write(&sandbox.home(".config/kitty"), "a file");
    sandbox.expect("kitty", Action::Stow, Outcome::Changed);
    assert_eq!(sandbox.backups(), [backup(".config/kitty", "a file")]);
    assert_eq!(sandbox.status("kitty"), Status::Stowed);
}

#[test]
fn a_symlinked_parent_folder_is_refused() {
    let sandbox = Sandbox::new();
    fs::create_dir(sandbox.home("elsewhere")).unwrap();
    symlink("elsewhere", sandbox.home(".config")).unwrap();
    let notes = sandbox.expect("kitty", Action::Stow, Outcome::Failed);
    assert!(notes.contains("~/.config is a symlink"), "{notes}");
    assert!(sandbox.is_link(".config"));
    assert_eq!(fs::read_dir(sandbox.home("elsewhere")).unwrap().count(), 0);
}

#[test]
fn a_symlinked_private_folder_is_refused() {
    let sandbox = Sandbox::new();
    fs::create_dir(sandbox.home("elsewhere")).unwrap();
    symlink("elsewhere", sandbox.home(".ssh")).unwrap();
    sandbox.expect("ssh", Action::Stow, Outcome::Failed);
    assert!(sandbox.is_link(".ssh"));
}

#[test]
fn folders_linked_by_older_stow_calls_are_recognized() {
    let sandbox = Sandbox::new();
    fs::create_dir(sandbox.home(".config")).unwrap();
    symlink(
        "../.dotfiles/kitty/.config/kitty",
        sandbox.home(".config/kitty"),
    )
    .unwrap();
    assert_eq!(sandbox.status("kitty"), Status::Stowed);
    sandbox.expect("kitty", Action::Restow, Outcome::Changed);
    assert!(!sandbox.is_link(".config/kitty"));
    assert!(sandbox.is_link(".config/kitty/kitty.conf"));
    assert!(sandbox.backups().is_empty());
}

#[test]
fn restow_completes_partial_packages_and_removes_outdated_links() {
    let sandbox = Sandbox::new();
    sandbox.expect("kitty", Action::Stow, Outcome::Changed);
    fs::remove_file(sandbox.home(".config/kitty/kitty.conf")).unwrap();
    assert_eq!(sandbox.status("kitty"), Status::Partial);
    sandbox.expect("kitty", Action::Restow, Outcome::Changed);
    assert_eq!(sandbox.status("kitty"), Status::Stowed);

    fs::remove_file(sandbox.env.repo.join("kitty/.config/kitty/theme.conf")).unwrap();
    assert!(sandbox.is_link(".config/kitty/theme.conf"));
    sandbox.expect("kitty", Action::Restow, Outcome::Changed);
    assert!(!sandbox.is_link(".config/kitty/theme.conf"));
}

#[test]
fn zshrc_is_replaced_once_and_then_kept() {
    let sandbox = Sandbox::new();
    write(&sandbox.home(".zshrc"), "# from the distribution\n");
    sandbox.expect("zsh", Action::Stow, Outcome::Changed);
    assert_eq!(sandbox.read(".zshrc"), ZSHRC);
    assert_eq!(
        sandbox.backups(),
        [backup(".zshrc", "# from the distribution\n")]
    );

    let edited = format!("{ZSHRC}alias x=y\n");
    write(&sandbox.home(".zshrc"), &edited);
    assert_eq!(sandbox.status("zsh"), Status::Stowed);
    sandbox.expect("zsh", Action::Restow, Outcome::Unchanged);
    assert_eq!(sandbox.read(".zshrc"), edited);
}

#[test]
fn unstow_removes_only_own_links() {
    let sandbox = Sandbox::new();
    for name in ["git", "kitty"] {
        sandbox.expect(name, Action::Stow, Outcome::Changed);
    }
    fs::remove_file(sandbox.home(".config/kitty/theme.conf")).unwrap();
    write(&sandbox.home(".config/kitty/theme.conf"), "real file");
    assert_eq!(sandbox.status("kitty"), Status::Partial);

    sandbox.expect("kitty", Action::Unstow, Outcome::Changed);
    assert!(!sandbox.is_link(".config/kitty/kitty.conf"));
    assert_eq!(sandbox.read(".config/kitty/theme.conf"), "real file");
    assert!(sandbox.is_link(".gitconfig"));
    let source = sandbox.env.repo.join("kitty/.config/kitty/kitty.conf");
    assert!(source.exists());
}

/// Stow 2.3 refuses to unstow if anything else is in place of a link.
#[test]
fn unstow_leaves_foreign_links_alone() {
    let sandbox = Sandbox::new();
    // A name with regex characters, next to one it would match.
    for name in ["a+(b).conf", "aab.conf"] {
        write(&sandbox.env.repo.join("kitty/.config/kitty").join(name), "");
    }
    for foreign in ["nowhere", "/etc/hosts", "../../.dotfiles/git/.gitconfig"] {
        sandbox.expect("kitty", Action::Restow, Outcome::Changed);
        let path = sandbox.home(".config/kitty/a+(b).conf");
        fs::remove_file(&path).unwrap();
        symlink(foreign, &path).unwrap();
        sandbox.expect("kitty", Action::Unstow, Outcome::Changed);
        assert_eq!(fs::read_link(&path).unwrap(), Path::new(foreign));
        assert!(!sandbox.is_link(".config/kitty/aab.conf"));
        assert!(!sandbox.is_link(".config/kitty/kitty.conf"));
    }
}

#[test]
fn unstow_does_not_enter_foreign_folders() {
    let sandbox = Sandbox::new();
    write(&sandbox.env.repo.join("kitty/.kittyrc"), "");
    sandbox.expect("kitty", Action::Stow, Outcome::Changed);
    fs::rename(sandbox.home(".config"), sandbox.home("elsewhere")).unwrap();
    symlink("elsewhere", sandbox.home(".config")).unwrap();
    assert_eq!(sandbox.status("kitty"), Status::Partial);

    sandbox.expect("kitty", Action::Unstow, Outcome::Changed);
    assert!(!sandbox.is_link(".kittyrc"));
    assert!(sandbox.is_link(".config"));
    assert!(sandbox.is_link("elsewhere/kitty/kitty.conf"));
}

#[test]
fn unstow_with_a_file_in_place_of_a_folder() {
    let sandbox = Sandbox::new();
    write(&sandbox.env.repo.join("kitty/.kittyrc"), "");
    sandbox.expect("kitty", Action::Stow, Outcome::Changed);
    fs::remove_dir_all(sandbox.home(".config/kitty")).unwrap();
    write(&sandbox.home(".config/kitty"), "a file");
    sandbox.expect("kitty", Action::Unstow, Outcome::Changed);
    assert!(!sandbox.is_link(".kittyrc"));
    assert_eq!(sandbox.read(".config/kitty"), "a file");
}

#[test]
fn unstow_keeps_an_edited_zshrc() {
    let sandbox = Sandbox::new();
    sandbox.expect("zsh", Action::Stow, Outcome::Changed);
    sandbox.expect("zsh", Action::Unstow, Outcome::Changed);
    assert!(!sandbox.home(".zshrc").exists());

    sandbox.expect("zsh", Action::Stow, Outcome::Changed);
    write(&sandbox.home(".zshrc"), &format!("{ZSHRC}alias x=y\n"));
    let notes = sandbox.expect("zsh", Action::Unstow, Outcome::Changed);
    assert!(notes.contains("warning: kept ~/.zshrc"), "{notes}");
    assert!(sandbox.home(".zshrc").exists());
}

#[test]
fn backups_are_restored_when_stow_fails() {
    let sandbox = Sandbox::new();
    write(&sandbox.home(".gitconfig"), "old git");
    // Stow refuses packages that contain absolute symlinks.
    symlink("/etc/hosts", sandbox.env.repo.join("git/.absolute")).unwrap();
    let notes = sandbox.expect("git", Action::Stow, Outcome::Failed);
    assert!(notes.contains("stow failed"), "{notes}");
    assert!(notes.contains("restored ~/.gitconfig"), "{notes}");
    assert_eq!(sandbox.read(".gitconfig"), "old git");
    assert!(!sandbox.is_link(".gitconfig"));
}

#[test]
fn manifest_rejects_two_owners_on_the_same_system() {
    let sandbox = Sandbox::new();
    // git and git-macos both own .gitconfig, which is fine.
    Manifest::load(&sandbox.env.repo).unwrap();
    let text = format!("{MANIFEST}  other:\n    description: second owner\n");
    write(&sandbox.env.repo.join("dotfiles.yaml"), &text);
    let error = Manifest::load(&sandbox.env.repo).unwrap_err().to_string();
    assert!(
        error.contains("both own '.config/kitty/kitty.conf'"),
        "{error}"
    );
}

#[test]
fn packages_depend_on_the_system() {
    let sandbox = Sandbox::new();
    let manifest = Manifest::load(&sandbox.env.repo).unwrap();
    let names = |os| -> Vec<String> {
        let packages = manifest.packages(&sandbox.env.repo, os).unwrap();
        packages.into_iter().map(|package| package.name).collect()
    };
    assert_eq!(names(Os::Linux), ["git", "kitty", "ssh", "zsh"]);
    assert_eq!(names(Os::Macos), ["git-macos", "kitty", "ssh", "zsh"]);

    let error = manifest
        .select(&sandbox.env.repo, Os::Macos, &["git".to_owned()])
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("'git' is not for macOS, use 'git-macos'"),
        "{error}"
    );
}

#[test]
fn cli_reports_changes() {
    let sandbox = Sandbox::new();
    let (code, stdout, _) = sandbox.cli(&["kitty", "zsh", "kitty"]);
    assert_eq!(
        (code, stdout.as_str()),
        (0, "kitty: changed\nzsh: changed\n")
    );
    let (code, stdout, _) = sandbox.cli(&["kitty"]);
    assert_eq!((code, stdout.as_str()), (0, "kitty: unchanged\n"));
    // Packages that are not named stay as they are.
    assert_eq!(sandbox.status("zsh"), Status::Stowed);
    let (_, stdout, _) = sandbox.cli(&["--list"]);
    assert!(stdout.contains("ssh           not stowed"), "{stdout}");
}

#[test]
fn cli_checks_all_names_first() {
    let sandbox = Sandbox::new();
    let (code, _, stderr) = sandbox.cli(&["kitty", "4"]);
    assert_eq!(code, 2);
    assert!(stderr.contains("unknown package '4'"), "{stderr}");
    assert!(stderr.contains("valid packages:"), "{stderr}");
    assert_eq!(sandbox.status("kitty"), Status::NotStowed);
}

#[test]
fn cli_continues_after_a_failure() {
    let sandbox = Sandbox::new();
    symlink("/tmp", sandbox.home(".config")).unwrap();
    let (code, stdout, _) = sandbox.cli(&["kitty", "ssh"]);
    assert_eq!(
        (code, stdout.as_str()),
        (1, "kitty: failed\nssh: changed\n")
    );
}

#[test]
fn cli_dry_run_changes_nothing() {
    let sandbox = Sandbox::new();
    write(&sandbox.home(".zshrc"), "old");
    let (code, stdout, _) = sandbox.cli(&["--dry-run", "zsh"]);
    assert_eq!(code, 0);
    assert!(stdout.contains("back up ~/.zshrc"), "{stdout}");
    assert_eq!(sandbox.read(".zshrc"), "old");
    assert!(!sandbox.home(".config").exists() && !sandbox.home(".local").exists());
}

#[test]
fn cli_needs_a_terminal_for_the_list() {
    // Output is captured, so there is no terminal.
    let (code, _, stderr) = Sandbox::new().cli(&[]);
    assert_eq!(code, 1);
    assert!(stderr.contains("needs a terminal"), "{stderr}");
}
