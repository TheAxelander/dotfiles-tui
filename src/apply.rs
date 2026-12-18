//! Changes the home folder: backups, folders, stow and generated files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail, ensure};

use crate::Env;
use crate::manifest::Package;
use crate::plan::{Action, State, exists, show};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Changed,
    Unchanged,
    Failed,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::Unchanged => "unchanged",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug)]
pub struct Report {
    pub package: String,
    pub outcome: Outcome,
    /// Backups, warnings and errors.
    pub notes: Vec<String>,
}

/// Fails with an install hint if stow is missing.
pub fn check_stow() -> Result<()> {
    match Command::new("stow").arg("--version").output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => bail!(
            "stow does not work: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ),
        Err(error) if error.kind() == ErrorKind::NotFound => bail!(
            "GNU Stow is not installed; install the 'stow' package first \
             (e.g. apt install stow, dnf install stow, pacman -S stow, brew install stow)"
        ),
        Err(error) => Err(error).context("cannot run stow"),
    }
}

/// Moves files out of the way. All packages of one run share a backup folder.
pub struct Session<'a> {
    env: &'a Env,
    backup_dir: Option<PathBuf>,
}

impl<'a> Session<'a> {
    pub fn new(env: &'a Env) -> Self {
        Self {
            env,
            backup_dir: None,
        }
    }

    /// Runs one action. Errors end up in the report, so other packages can continue.
    pub fn run(&mut self, package: &Package, action: Action) -> Report {
        let before = snapshot(self.env, package);
        let mut notes = Vec::new();
        let result = match action {
            Action::Stow | Action::Restow => self.stow(package, &mut notes),
            Action::Unstow => self.unstow(package, &mut notes),
        };
        let outcome = match result {
            Err(error) => {
                notes.push(format!("error: {error:#}"));
                Outcome::Failed
            }
            Ok(()) if snapshot(self.env, package) == before => Outcome::Unchanged,
            Ok(()) => Outcome::Changed,
        };
        Report {
            package: package.name.clone(),
            outcome,
            notes,
        }
    }

    fn stow(&mut self, package: &Package, notes: &mut Vec<String>) -> Result<()> {
        let state = State::inspect(self.env, package);
        if let Some(reason) = state.blocked {
            bail!(reason);
        }
        let mut moved = Vec::new();
        let result = self.replace(package, &state, &mut moved);
        if let Err(error) = result {
            for (path, backup) in moved.iter().rev() {
                match self.restore(path, backup) {
                    Ok(()) => notes.push(format!("restored {}", show(path))),
                    Err(error) => notes.push(format!(
                        "could not restore {}, it is still in {}: {error:#}",
                        show(path),
                        backup.display()
                    )),
                }
            }
            return Err(error);
        }
        for (path, backup) in &moved {
            notes.push(format!("backed up {} to {}", show(path), backup.display()));
        }
        Ok(())
    }

    fn replace(
        &mut self,
        package: &Package,
        state: &State,
        moved: &mut Vec<(PathBuf, PathBuf)>,
    ) -> Result<()> {
        for path in &state.conflicts {
            let backup = self.back_up(path)?;
            moved.push((path.clone(), backup));
        }
        for dir in &package.private_dirs {
            create_private_dir(&self.env.home.join(dir))?;
        }
        self.run_stow("--restow", package, &[])?;
        for file in &package.generated {
            if state.to_write.contains(&file.path) {
                let path = self.env.home.join(&file.path);
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent)
                        .with_context(|| format!("cannot create {}", parent.display()))?;
                }
                fs::write(&path, &file.content)
                    .with_context(|| format!("cannot write {}", path.display()))?;
            }
        }
        Ok(())
    }

    fn unstow(&self, package: &Package, notes: &mut Vec<String>) -> Result<()> {
        // Stow 2.3 refuses to unstow if something else is in place of a link,
        // while 2.4 skips it. Ignoring these paths gives the same result for both.
        let state = State::inspect(self.env, package);
        let foreign: Vec<_> = state
            .conflicts
            .iter()
            .chain(&state.foreign_parents)
            .map(PathBuf::as_path)
            .collect();
        self.run_stow("--delete", package, &foreign)?;
        for file in &package.generated {
            let path = self.env.home.join(&file.path);
            let is_file = fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file());
            match fs::read_to_string(&path) {
                Ok(text) if is_file && text == file.content => fs::remove_file(&path)
                    .with_context(|| format!("cannot remove {}", path.display()))?,
                _ if exists(&path) => notes.push(format!(
                    "warning: kept {} because it was edited; it may refer to files that are gone",
                    show(&file.path)
                )),
                _ => {}
            }
        }
        Ok(())
    }

    fn run_stow(&self, mode: &str, package: &Package, ignored: &[&Path]) -> Result<()> {
        // HOME and the working folder point away from the user's ~/.stowrc and
        // ~/.stow-global-ignore, which could change what stow does.
        let output = Command::new("stow")
            .args([mode, "--no-folding", "--dir"])
            .arg(&self.env.repo)
            .arg("--target")
            .arg(&self.env.home)
            .args(ignored.iter().map(|path| ignore_option(path)))
            .arg(&package.name)
            .env("HOME", "/")
            .env_remove("STOW_DIR")
            .current_dir("/")
            .output()
            .context("cannot run stow")?;
        ensure!(
            output.status.success(),
            "stow failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        Ok(())
    }

    fn back_up(&mut self, path: &Path) -> Result<PathBuf> {
        let dir = match &self.backup_dir {
            Some(dir) => dir.clone(),
            None => {
                let dir = create_backup_dir(&self.env.home)?;
                self.backup_dir.insert(dir).clone()
            }
        };
        let backup = dir.join(path);
        create_private_dir(backup.parent().unwrap_or(&dir))?;
        move_path(&self.env.home.join(path), &backup)?;
        Ok(backup)
    }

    fn restore(&self, path: &Path, backup: &Path) -> Result<()> {
        let original = self.env.home.join(path);
        if let Ok(meta) = fs::symlink_metadata(&original) {
            // Only a new link or a generated file can be here; never remove a folder.
            ensure!(!meta.is_dir(), "a folder is in the way");
            fs::remove_file(&original)?;
        }
        move_path(backup, &original)
    }
}

/// Stow takes a Perl regex and matches it against the path relative to home.
fn ignore_option(path: &Path) -> String {
    let mut option = "--ignore=^".to_owned();
    for char in path.to_string_lossy().chars() {
        if char.is_ascii() && !char.is_ascii_alphanumeric() {
            option.push('\\');
        }
        option.push(char);
    }
    option
}

fn create_private_dir(path: &Path) -> Result<()> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .with_context(|| format!("cannot create {}", path.display()))
}

fn create_backup_dir(home: &Path) -> Result<PathBuf> {
    let root = home.join(".local/state/dotfiles-tui/backups");
    create_private_dir(&root)?;
    let output = Command::new("date")
        .arg("+%Y-%m-%d_%H-%M-%S")
        .output()
        .context("cannot run date")?;
    let timestamp = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    ensure!(!timestamp.is_empty(), "date returned nothing");
    for attempt in 1.. {
        let name = match attempt {
            1 => timestamp.clone(),
            _ => format!("{timestamp}_{attempt}"),
        };
        let dir = root.join(name);
        match DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => return Ok(dir),
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(error).with_context(|| format!("cannot create {}", dir.display()));
            }
        }
    }
    unreachable!("the loop only ends by returning")
}

fn move_path(from: &Path, to: &Path) -> Result<()> {
    let context = || format!("cannot move {} to {}", from.display(), to.display());
    match fs::rename(from, to) {
        // ~/.config can be on another file system than ~/.local.
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            let output = Command::new("mv")
                .arg("--")
                .args([from, to])
                .output()
                .with_context(context)?;
            ensure!(
                output.status.success(),
                "{}: {}",
                context(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
            Ok(())
        }
        result => result.with_context(context),
    }
}

/// Everything an action can change, to tell `changed` from `unchanged`.
#[derive(PartialEq, Eq)]
struct Snapshot {
    /// All symlinks next to the package's files, which includes outdated ones.
    links: BTreeMap<PathBuf, PathBuf>,
    /// Paths of the package that exist.
    present: BTreeSet<PathBuf>,
    generated: Vec<Option<Vec<u8>>>,
}

fn snapshot(env: &Env, package: &Package) -> Snapshot {
    let mut links = BTreeMap::new();
    let mut present = BTreeSet::new();
    let mut folders = BTreeSet::new();
    let generated = package.generated.iter().map(|file| &file.path);
    for path in package
        .links
        .iter()
        .chain(generated)
        .chain(&package.private_dirs)
    {
        for part in path.ancestors().filter(|p| !p.as_os_str().is_empty()) {
            let full = env.home.join(part);
            if exists(&full) {
                present.insert(full.clone());
            }
            folders.extend(full.parent().map(Path::to_owned));
        }
    }
    for folder in folders {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            if let Ok(target) = fs::read_link(entry.path()) {
                links.insert(entry.path(), target);
            }
        }
    }
    let generated = package
        .generated
        .iter()
        .map(|file| fs::read(env.home.join(&file.path)).ok())
        .collect();
    Snapshot {
        links,
        present,
        generated,
    }
}
