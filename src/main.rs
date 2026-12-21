mod engine;
mod tui;

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Parser;

use engine::{
    default_defaults_file, default_ignores_file, default_templates_dir, default_var_sets_dir,
    home_dir, DiffKind, DiffLine, Outcome, Thempl, ThemplOpts,
};

/// A Jinja2 + YAML based config templater, with a TUI.
#[derive(Parser, Debug)]
#[command(name = "thempl", version, about)]
struct Cli {
    /// List available variable sets and exit
    #[arg(short = 'l', long = "list")]
    list_var_sets: bool,

    /// Template directory [default: ~/.config/thempl/templates]
    #[arg(short = 't', long, value_name = "DIR")]
    template_dir: Option<PathBuf>,

    /// Destination directory [default: $HOME]
    #[arg(short = 'd', long, value_name = "DIR")]
    dest_dir: Option<PathBuf>,

    /// Variable set directory [default: ~/.config/thempl/variable_sets]
    #[arg(short = 's', long, value_name = "DIR")]
    var_set_dir: Option<PathBuf>,

    /// Ignores file, YAML list of regexes [default: ~/.config/thempl/ignores.yaml]
    #[arg(short = 'i', long, value_name = "FILE")]
    ignores_file: Option<PathBuf>,

    /// Show diff between rendered templates and destination files
    #[arg(long)]
    diff: bool,

    /// Do a dry run
    #[arg(long)]
    dry: bool,

    /// Launch the interactive TUI
    #[arg(long)]
    tui: bool,

    /// Additional variable files (paths or variable set names, in order)
    #[arg(value_name = "VARIABLE_FILES")]
    variable_files: Vec<String>,
}

struct ResolvedPaths {
    templates: PathBuf,
    dest: PathBuf,
    var_sets: Option<PathBuf>,
    ignores: Option<PathBuf>,
}

fn resolve_paths(cli: &Cli) -> ResolvedPaths {
    let templates = cli
        .template_dir
        .clone()
        .unwrap_or_else(default_templates_dir);
    let dest = cli.dest_dir.clone().unwrap_or_else(home_dir);

    let var_sets_path = cli.var_set_dir.clone().unwrap_or_else(default_var_sets_dir);
    let ignores_path = cli.ignores_file.clone().unwrap_or_else(default_ignores_file);

    let var_sets = if var_sets_path.is_dir() {
        Some(var_sets_path)
    } else {
        eprintln!(
            "WARN: Variable sets directory {} not found. Skipping...",
            var_sets_path.display()
        );
        None
    };
    let ignores = if ignores_path.is_file() {
        Some(ignores_path)
    } else {
        eprintln!(
            "WARN: Ignores file {} not found. Skipping...",
            ignores_path.display()
        );
        None
    };

    ResolvedPaths {
        templates,
        dest,
        var_sets,
        ignores,
    }
}

fn build_thempl(paths: &ResolvedPaths, variable_files: Vec<String>) -> Result<Thempl> {
    Thempl::new(ThemplOpts {
        templates_path: paths.templates.clone(),
        dest_path: paths.dest.clone(),
        var_set_path: paths.var_sets.clone(),
        variable_files,
        ignores_path: paths.ignores.clone(),
    })
}

fn print_colored(out: &mut impl Write, line: &DiffLine) {
    let code = match line.kind {
        DiffKind::Header => "1",
        DiffKind::Add => "32",
        DiffKind::Del => "31",
        DiffKind::Context => "0",
        DiffKind::Notice => "33",
    };
    let _ = writeln!(out, "\x1b[{}m{}\x1b[0m", code, line.text);
}

fn render_messages(thempl: &Thempl, outcomes: &[Outcome]) {
    for outcome in outcomes {
        match outcome {
            Outcome::Ok(rendered) => match thempl.write_rendered(rendered) {
                Ok(()) => println!(
                    "Successfully rendered \"{}\"",
                    rendered.entry.dest_path.display()
                ),
                Err(e) => eprintln!(
                    "ERROR: Could not write \"{}\": {e:#}",
                    rendered.entry.dest_path.display()
                ),
            },
            Outcome::Err { entry, error } => eprintln!(
                "ERROR: Could not render \"{}\": {error}",
                entry.template_path.display()
            ),
        }
    }
}

fn run_tui(cli: &Cli, paths: &ResolvedPaths) -> Result<()> {
    let mut base_vars: Vec<String> = Vec::new();
    let defaults = default_defaults_file();
    if defaults.is_file() {
        base_vars.push(defaults.to_string_lossy().into_owned());
    } else {
        eprintln!(
            "WARN: Default variables file {} not found. Skipping...",
            defaults.display()
        );
    }

    // Single selection: if several variable sets are passed to the TUI, the
    // last one wins (same precedence rule as the CLI order).
    let mut initial_set: Option<String> = None;
    for arg in &cli.variable_files {
        if Path::new(arg).is_file() {
            base_vars.push(arg.clone());
        } else {
            initial_set = Some(arg.clone());
        }
    }

    let mut variable_files = base_vars.clone();
    if let Some(set) = &initial_set {
        variable_files.push(set.clone());
    }

    let thempl = build_thempl(paths, variable_files)?;
    for warning in &thempl.warnings {
        eprintln!("WARN: {warning}");
    }
    tui::run(thempl, base_vars, initial_set)
}

fn run(cli: Cli) -> Result<()> {
    let paths = resolve_paths(&cli);

    if cli.tui {
        return run_tui(&cli, &paths);
    }

    let mut variable_files: Vec<String> = Vec::new();
    if !cli.list_var_sets {
        let defaults = default_defaults_file();
        if defaults.is_file() {
            variable_files.push(defaults.to_string_lossy().into_owned());
        } else {
            eprintln!(
                "WARN: Default variables file {} not found. Skipping...",
                defaults.display()
            );
        }
        variable_files.extend(cli.variable_files.iter().cloned());
    }

    let thempl = build_thempl(&paths, variable_files)?;
    for warning in &thempl.warnings {
        eprintln!("WARN: {warning}");
    }

    if cli.list_var_sets {
        for set in thempl.var_sets()? {
            println!("{set}");
        }
    } else if cli.diff {
        let outcomes = thempl.render_all();
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        for outcome in &outcomes {
            match outcome {
                Outcome::Ok(rendered) => {
                    let (lines, changed, _) =
                        engine::diff_lines(&rendered.entry.dest_path, &rendered.content);
                    if !changed {
                        continue;
                    }
                    for line in &lines {
                        print_colored(&mut out, line);
                    }
                }
                Outcome::Err { entry, error } => eprintln!(
                    "ERROR: Could not render \"{}\": {error}",
                    entry.template_path.display()
                ),
            }
        }
    } else if cli.dry {
        eprintln!("WARN: Commencing dry run...");
        let outcomes = thempl.render_all();
        for outcome in &outcomes {
            match outcome {
                Outcome::Ok(rendered) => println!(
                    "Successfully dry rendered \"{}\"",
                    rendered.entry.dest_path.display()
                ),
                Outcome::Err { entry, error } => eprintln!(
                    "ERROR: Could not render \"{}\": {error}",
                    entry.template_path.display()
                ),
            }
        }
    } else {
        let outcomes = thempl.render_all();
        render_messages(&thempl, &outcomes);
    }

    Ok(())
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("CRITICAL: {e:#}");
        std::process::exit(1);
    }
}
