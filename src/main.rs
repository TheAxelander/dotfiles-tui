use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use anyhow::{Context, Result, ensure};
use clap::Parser;

use dotfiles_tui::apply::{Outcome, Report, Session, check_stow};
use dotfiles_tui::manifest::{Manifest, Os, Package};
use dotfiles_tui::plan::{Action, State};
use dotfiles_tui::{Env, ui};

/// Pick, stow and unstow dotfiles packages with GNU Stow.
///
/// Without package names an interactive list opens.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Packages to stow or re-stow without the interactive list
    packages: Vec<String>,

    /// Dotfiles folder with a dotfiles.yaml [default: ~/.dotfiles]
    #[arg(long, value_name = "PATH")]
    dir: Option<PathBuf>,

    /// Print what would be done for the named packages and change nothing
    #[arg(long, requires = "packages", conflicts_with = "list")]
    dry_run: bool,

    /// Print all packages with their status
    #[arg(long, conflicts_with = "packages")]
    list: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(&args) {
        Ok(code) => code,
        Err(error) => fail(&error, 1),
    }
}

fn fail(error: &anyhow::Error, code: u8) -> ExitCode {
    eprintln!("error: {error:#}");
    ExitCode::from(code)
}

fn run(args: &Args) -> Result<ExitCode> {
    let home = std::env::home_dir()
        .filter(|home| home.is_absolute())
        .context("HOME is not set")?;
    let repo = args.dir.clone().unwrap_or_else(|| home.join(".dotfiles"));
    let env = Env::new(&home, &repo, Os::current()?)?;
    let manifest = Manifest::load(&env.repo)?;

    if args.list {
        list(&env, &manifest.packages(&env.repo, env.os)?);
        return Ok(ExitCode::SUCCESS);
    }
    if args.packages.is_empty() {
        ensure!(
            std::io::stdin().is_terminal() && std::io::stdout().is_terminal(),
            "the interactive list needs a terminal; name the packages to stow instead"
        );
        check_stow()?;
        let reports = ui::run(&env, manifest.packages(&env.repo, env.os)?)?;
        reports.iter().for_each(print_report);
        return Ok(exit_code(&reports));
    }

    let packages = match manifest.select(&env.repo, env.os, &args.packages) {
        Ok(packages) => packages,
        Err(error) => return Ok(fail(&error, 2)),
    };
    if args.dry_run {
        dry_run(&env, &packages);
        return Ok(ExitCode::SUCCESS);
    }
    check_stow()?;
    let mut session = Session::new(&env);
    let mut reports = Vec::new();
    for package in &packages {
        let report = session.run(package, Action::Restow);
        print_report(&report);
        reports.push(report);
    }
    Ok(exit_code(&reports))
}

fn list(env: &Env, packages: &[Package]) {
    for package in packages {
        println!(
            "{:<14}{:<12}{}",
            package.name,
            State::inspect(env, package).status.label(),
            package.description
        );
    }
}

fn dry_run(env: &Env, packages: &[Package]) {
    for package in packages {
        let state = State::inspect(env, package);
        if let Some(action) = Action::new(state.status, true) {
            println!("{}: {}", package.name, action.label());
            for step in state.steps(action, package) {
                println!("  {step}");
            }
        }
    }
}

/// `<package>: <outcome>` on stdout is meant to be read by scripts.
fn print_report(report: &Report) {
    println!("{}: {}", report.package, report.outcome.label());
    for line in report.notes.iter().flat_map(|note| note.lines()) {
        match report.outcome {
            Outcome::Failed => eprintln!("  {line}"),
            _ => println!("  {line}"),
        }
    }
}

fn exit_code(reports: &[Report]) -> ExitCode {
    let failed = reports.iter().any(|r| r.outcome == Outcome::Failed);
    ExitCode::from(u8::from(failed))
}
