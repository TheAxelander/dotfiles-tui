//! Read-only: compares a package with the home folder.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::Env;
use crate::manifest::{GeneratedFile, Package};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Stowed,
    Partial,
    NotStowed,
    Conflict,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stowed => "stowed",
            Self::Partial => "partial",
            Self::NotStowed => "not stowed",
            Self::Conflict => "conflict",
        }
    }

    /// At least one link of the package exists.
    pub fn is_present(self) -> bool {
        matches!(self, Self::Stowed | Self::Partial)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Stow,
    Restow,
    Unstow,
}

impl Action {
    /// What to do when the user wants a package to be present (`wanted`) or not.
    pub fn new(status: Status, wanted: bool) -> Option<Self> {
        match (wanted, status.is_present()) {
            (true, false) => Some(Self::Stow),
            (true, true) => Some(Self::Restow),
            (false, true) => Some(Self::Unstow),
            (false, false) => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stow => "stow",
            Self::Restow => "re-stow",
            Self::Unstow => "unstow",
        }
    }
}

/// Current state of one package in the home folder. All paths are relative to it.
#[derive(Debug, Clone)]
pub struct State {
    pub status: Status,
    /// Files or foreign symlinks that have to be moved away before stowing.
    pub conflicts: Vec<PathBuf>,
    /// Generated files that have to be written.
    pub to_write: Vec<PathBuf>,
    /// Parent folders that are foreign symlinks.
    pub foreign_parents: Vec<PathBuf>,
    /// Set when there are foreign parents, so stowing is refused.
    pub blocked: Option<String>,
}

enum Target {
    Missing,
    Linked,
    /// This path is in the way. It can be a parent of the file.
    Conflict(PathBuf),
    /// This parent folder is a symlink that does not belong to the package.
    ForeignParent(PathBuf),
}

impl State {
    pub fn inspect(env: &Env, package: &Package) -> Self {
        let mut conflicts = BTreeSet::new();
        let mut to_write = Vec::new();
        let mut foreign_parents = BTreeSet::new();
        let mut linked = 0;

        for path in &package.links {
            match inspect_link(env, package, path) {
                Target::Missing => {}
                Target::Linked => linked += 1,
                Target::Conflict(path) => {
                    conflicts.insert(path);
                }
                Target::ForeignParent(path) => {
                    foreign_parents.insert(path);
                }
            }
        }
        for file in &package.generated {
            match inspect_parents(env, package, &file.path) {
                Some(Target::ForeignParent(path)) => {
                    foreign_parents.insert(path);
                    continue;
                }
                Some(Target::Conflict(path)) => {
                    conflicts.insert(path);
                }
                _ => {
                    if has_content(&env.home.join(&file.path), file) {
                        continue;
                    }
                    if exists(&env.home.join(&file.path)) {
                        conflicts.insert(file.path.clone());
                    }
                }
            }
            to_write.push(file.path.clone());
        }
        for dir in &package.private_dirs {
            // The folder itself may be a foreign symlink too.
            if let Some(Target::ForeignParent(path)) = inspect_parents(env, package, &dir.join("_"))
            {
                foreign_parents.insert(path);
            }
        }

        let complete = linked == package.links.len() && to_write.is_empty();
        let status = if linked > 0 && complete && foreign_parents.is_empty() {
            Status::Stowed
        } else if linked > 0 {
            Status::Partial
        } else if !conflicts.is_empty() || !foreign_parents.is_empty() {
            Status::Conflict
        } else {
            Status::NotStowed
        };
        let blocked = (!foreign_parents.is_empty()).then(|| {
            let paths: Vec<_> = foreign_parents.iter().map(|path| show(path)).collect();
            format!(
                "{} is a symlink that does not belong to this package; replace it with a real folder first",
                paths.join(", ")
            )
        });
        Self {
            status,
            conflicts: conflicts.into_iter().collect(),
            to_write,
            foreign_parents: foreign_parents.into_iter().collect(),
            blocked,
        }
    }

    /// Describes what `action` will do, one line per step.
    pub fn steps(&self, action: Action, package: &Package) -> Vec<String> {
        if action == Action::Unstow {
            let mut steps = vec!["remove the links of this package".to_owned()];
            steps.extend(
                package
                    .generated
                    .iter()
                    .map(|file| format!("remove {} unless it was edited", show(&file.path))),
            );
            return steps;
        }
        if let Some(reason) = &self.blocked {
            return vec![format!("will fail: {reason}")];
        }
        let mut steps: Vec<_> = self
            .conflicts
            .iter()
            .map(|path| format!("back up {}", show(path)))
            .collect();
        steps.push(format!("link {} file(s)", package.links.len()));
        steps.extend(
            self.to_write
                .iter()
                .map(|path| format!("write {}", show(path))),
        );
        steps
    }
}

pub fn show(path: &Path) -> String {
    format!("~/{}", path.display())
}

/// True for anything at `path`, including broken symlinks.
pub fn exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// True if the file already contains all lines of the generated file.
/// Lines that were added to it do not matter.
fn has_content(path: &Path, file: &GeneratedFile) -> bool {
    fs::read_to_string(path).is_ok_and(|text| {
        let wanted = file.content.lines().map(str::trim);
        wanted
            .filter(|line| !line.is_empty())
            .all(|line| text.lines().any(|existing| existing.trim() == line))
    })
}

fn inspect_link(env: &Env, package: &Package, path: &Path) -> Target {
    if let Some(target) = inspect_parents(env, package, path) {
        return target;
    }
    let full = env.home.join(path);
    if !exists(&full) {
        Target::Missing
    } else if points_to(&full, &env.repo.join(&package.name).join(path)) {
        Target::Linked
    } else {
        Target::Conflict(path.to_owned())
    }
}

/// Checks the folders between home and `path`. `None` means there is nothing special.
fn inspect_parents(env: &Env, package: &Package, path: &Path) -> Option<Target> {
    let mut parents: Vec<_> = path
        .ancestors()
        .skip(1)
        .filter(|parent| !parent.as_os_str().is_empty())
        .collect();
    parents.reverse();
    for parent in parents {
        let full = env.home.join(parent);
        let Ok(meta) = fs::symlink_metadata(&full) else {
            return Some(Target::Missing);
        };
        if meta.is_symlink() {
            // Without --no-folding, stow links whole folders.
            let own = points_to(&full, &env.repo.join(&package.name).join(parent));
            return Some(if own {
                Target::Linked
            } else {
                Target::ForeignParent(parent.to_owned())
            });
        }
        if !meta.is_dir() {
            return Some(Target::Conflict(parent.to_owned()));
        }
    }
    None
}

/// True if `link` is a symlink to `source`. Stow only accepts relative links as its own.
fn points_to(link: &Path, source: &Path) -> bool {
    let Ok(target) = fs::read_link(link) else {
        return false;
    };
    if target.is_absolute() {
        return false;
    }
    let target = link.parent().unwrap_or(Path::new("/")).join(target);
    // Resolve the folder only: the source itself can be a symlink.
    let resolve = |path: &Path| {
        let folder = path.parent()?.canonicalize().ok()?;
        Some(folder.join(path.file_name()?))
    };
    resolve(&target).is_some_and(|target| Some(target) == resolve(source))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_follows_checkbox_and_status() {
        use Status::*;
        for status in [NotStowed, Conflict] {
            assert_eq!(Action::new(status, true), Some(Action::Stow));
            assert_eq!(Action::new(status, false), None);
        }
        for status in [Stowed, Partial] {
            assert_eq!(Action::new(status, true), Some(Action::Restow));
            assert_eq!(Action::new(status, false), Some(Action::Unstow));
        }
    }
}
