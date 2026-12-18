//! Pick, stow and unstow dotfiles packages with GNU Stow.

pub mod apply;
pub mod manifest;
pub mod plan;
pub mod ui;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use manifest::Os;

/// Where to read packages from and where to link them to.
#[derive(Debug, Clone)]
pub struct Env {
    pub home: PathBuf,
    pub repo: PathBuf,
    pub os: Os,
}

impl Env {
    /// Both folders must exist; they are canonicalized so that links can be compared reliably.
    pub fn new(home: &Path, repo: &Path, os: Os) -> Result<Self> {
        let canonical = |path: &Path, what: &str| {
            path.canonicalize()
                .with_context(|| format!("{what} {} not found", path.display()))
        };
        Ok(Self {
            home: canonical(home, "home folder")?,
            repo: canonical(repo, "dotfiles folder")?,
            os,
        })
    }
}
