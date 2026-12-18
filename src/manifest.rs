//! Reads and checks `dotfiles.yaml`.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

pub const FILE_NAME: &str = "dotfiles.yaml";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Linux,
    Macos,
}

impl Os {
    pub fn current() -> Result<Self> {
        match std::env::consts::OS {
            "linux" => Ok(Self::Linux),
            "macos" => Ok(Self::Macos),
            other => bail!("unsupported operating system: {other}"),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Linux => "Linux",
            Self::Macos => "macOS",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    packages: BTreeMap<String, PackageSpec>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PackageSpec {
    description: String,
    /// Offered on every system when missing.
    os: Option<Os>,
    #[serde(default)]
    private_dirs: Vec<PathBuf>,
    #[serde(default)]
    files: Vec<GeneratedFile>,
}

/// A file that is written instead of linked.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeneratedFile {
    pub path: PathBuf,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct Package {
    /// Also the name of the folder in the dotfiles repo.
    pub name: String,
    pub description: String,
    /// Folders created with mode 0700 when missing.
    pub private_dirs: Vec<PathBuf>,
    pub generated: Vec<GeneratedFile>,
    /// Files that stow links, relative to the home folder.
    pub links: Vec<PathBuf>,
}

impl Manifest {
    pub fn load(repo: &Path) -> Result<Self> {
        let path = repo.join(FILE_NAME);
        let text =
            fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()))?;
        let manifest: Self = serde_saphyr::from_str(&text)
            .with_context(|| format!("invalid manifest {}", path.display()))?;
        manifest.check(repo)?;
        Ok(manifest)
    }

    fn check(&self, repo: &Path) -> Result<()> {
        for (name, spec) in &self.packages {
            ensure!(
                is_relative_path(Path::new(name)) && !name.contains('/') && !name.starts_with('-'),
                "invalid package name '{name}'"
            );
            let paths = spec.files.iter().map(|file| &file.path);
            for path in paths.chain(&spec.private_dirs) {
                ensure!(
                    is_relative_path(path),
                    "package '{name}': '{}' must be a path inside the home folder",
                    path.display()
                );
            }
        }
        for os in [Os::Linux, Os::Macos] {
            let mut owners: HashMap<PathBuf, String> = HashMap::new();
            for package in self.packages(repo, os)? {
                let generated = package.generated.iter().map(|file| &file.path);
                for path in package.links.iter().chain(generated) {
                    if let Some(owner) = owners.insert(path.clone(), package.name.clone()) {
                        bail!(
                            "packages '{owner}' and '{}' both own '{}' on {}",
                            package.name,
                            path.display(),
                            os.label()
                        );
                    }
                }
            }
        }
        Ok(())
    }

    /// All packages offered on `os`, sorted by name.
    pub fn packages(&self, repo: &Path, os: Os) -> Result<Vec<Package>> {
        self.packages
            .iter()
            .filter(|(_, spec)| spec.os.is_none_or(|wanted| wanted == os))
            .map(|(name, spec)| {
                Ok(Package {
                    name: name.clone(),
                    description: spec.description.clone(),
                    private_dirs: spec.private_dirs.clone(),
                    generated: spec.files.clone(),
                    links: package_files(&repo.join(name))
                        .with_context(|| format!("package '{name}'"))?,
                })
            })
            .collect()
    }

    /// Finds packages by name. Fails if any name is not valid on `os`.
    pub fn select(&self, repo: &Path, os: Os, names: &[String]) -> Result<Vec<Package>> {
        let available = self.packages(repo, os)?;
        let mut selected: Vec<Package> = Vec::new();
        let mut problems = Vec::new();
        for name in names {
            if let Some(package) = available.iter().find(|package| package.name == *name) {
                if !selected.iter().any(|package| package.name == *name) {
                    selected.push(package.clone());
                }
            } else if self.packages.contains_key(name) {
                let mut problem = format!("package '{name}' is not for {}", os.label());
                if let Some(other) = self.counterpart(name, &available) {
                    problem += &format!(", use '{other}'");
                }
                problems.push(problem);
            } else {
                problems.push(format!("unknown package '{name}'"));
            }
        }
        if !problems.is_empty() {
            let names: Vec<_> = available.iter().map(|p| p.name.as_str()).collect();
            bail!(
                "{}\nvalid packages: {}",
                problems.join("\n"),
                names.join(" ")
            );
        }
        Ok(selected)
    }

    /// `git` for `git-macos` and the other way round.
    fn counterpart<'a>(&self, name: &str, available: &'a [Package]) -> Option<&'a str> {
        let base = |name: &str| {
            name.trim_end_matches("-macos")
                .trim_end_matches("-linux")
                .to_owned()
        };
        available
            .iter()
            .map(|package| package.name.as_str())
            .find(|other| base(other) == base(name))
    }
}

fn is_relative_path(path: &Path) -> bool {
    path.components().next().is_some()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

/// Lists everything stow would link, relative to the package folder.
fn package_files(root: &Path) -> Result<Vec<PathBuf>> {
    ensure!(root.is_dir(), "folder {} not found", root.display());
    // A local list would replace stow's built-in one, which is the only one known here.
    ensure!(
        !root.join(".stow-local-ignore").exists(),
        "a .stow-local-ignore inside a package is not supported"
    );
    let mut files = Vec::new();
    collect(root, Path::new(""), &mut files)?;
    files.sort();
    Ok(files)
}

fn collect(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let full = root.join(dir);
    let entries = fs::read_dir(&full).with_context(|| format!("cannot read {}", full.display()))?;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        if is_ignored(&name.to_string_lossy(), dir.as_os_str().is_empty()) {
            continue;
        }
        let path = dir.join(&name);
        // file_type() does not follow symlinks; stow links those like files.
        if entry.file_type()?.is_dir() {
            collect(root, &path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

/// Stow's built-in ignore list.
fn is_ignored(name: &str, top_level: bool) -> bool {
    const NAMES: [&str; 10] = [
        "RCS",
        "CVS",
        ".cvsignore",
        ".svn",
        "_darcs",
        ".hg",
        ".git",
        ".gitignore",
        ".gitmodules",
        ".stow-local-ignore",
    ];
    NAMES.contains(&name)
        || (name.len() > 2 && name.ends_with(",v"))
        || (name.len() > 1 && name.ends_with('~'))
        || (name.len() > 2 && name.starts_with(".#"))
        || (name.len() > 1 && name.starts_with('#') && name.ends_with('#'))
        || (top_level
            && (name.starts_with("README") || name.starts_with("LICENSE") || name == "COPYING"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_the_same_names_as_stow() {
        for name in [".git", ".gitignore", "a~", "#a#", ".#a", "a,v"] {
            assert!(is_ignored(name, false), "{name}");
        }
        assert!(is_ignored("README.md", true));
        for name in [".gitconfig", ".github", "README.md", "config", "~"] {
            assert!(!is_ignored(name, false), "{name}");
        }
    }

    #[test]
    fn rejects_paths_outside_home() {
        for path in ["/etc/passwd", "../x", "a/../../x", "", "."] {
            assert!(!is_relative_path(Path::new(path)), "{path}");
        }
        assert!(is_relative_path(Path::new(".config/a")));
    }
}
