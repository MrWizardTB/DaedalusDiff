//! Daedalus Diff: compare two files or folders and merge three-way, on
//! the Daedalus platform (theme, brand, the IDE's line diff).
//!
//! ```text
//! daedalus-diff                              start screen
//! daedalus-diff LEFT RIGHT                   two files or two folders
//! daedalus-diff --unified LEFT RIGHT         print a unified diff (exit 1 when they differ)
//! daedalus-diff --merge LOCAL BASE REMOTE [-o MERGED]
//! ```
//! As a git mergetool the exit code says whether the merge was saved with
//! every conflict resolved (0) or not (1).

// Release builds on Windows: no console window behind the app.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod model;

/// The brand accent (#B9BC2E): the logo, selections and highlights.
pub const ACCENT: egui::Color32 = egui::Color32::from_rgb(185, 188, 46);

/// [`ACCENT`] at `alpha` for tinted fills.
pub fn accent_tint(alpha: u8) -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(185, 188, 46, alpha)
}

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Launch {
    Start,
    Compare(PathBuf, PathBuf),
    Unified(PathBuf, PathBuf),
    Merge {
        local: PathBuf,
        base: PathBuf,
        remote: PathBuf,
        output: PathBuf,
    },
    Help,
}

pub const USAGE: &str = "Usage:
  daedalus-diff                                   open the start screen
  daedalus-diff LEFT RIGHT                        compare two files or two folders
  daedalus-diff --unified LEFT RIGHT              print a unified diff (exit 1 if they differ)
  daedalus-diff --merge LOCAL BASE REMOTE [-o MERGED]
                                                  three-way merge, saved to MERGED (default LOCAL)";

pub fn parse_args(args: &[String]) -> Result<Launch, String> {
    let mut pos: Vec<PathBuf> = Vec::new();
    let mut merge = false;
    let mut unified = false;
    let mut output = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => return Ok(Launch::Help),
            "--merge" | "-m" => merge = true,
            "--unified" | "-u" => unified = true,
            "-o" | "--output" => {
                output = Some(PathBuf::from(it.next().ok_or("-o needs a file")?));
            }
            "--" => pos.extend(it.by_ref().map(PathBuf::from)),
            s if s.starts_with('-') && s.len() > 1 => return Err(format!("unknown option {s}")),
            s => pos.push(PathBuf::from(s)),
        }
    }
    match (merge, unified, pos.len()) {
        (true, false, 3) => {
            let mut p = pos.into_iter();
            let (local, base, remote) = (
                p.next().unwrap_or_default(),
                p.next().unwrap_or_default(),
                p.next().unwrap_or_default(),
            );
            Ok(Launch::Merge {
                output: output.unwrap_or_else(|| local.clone()),
                local,
                base,
                remote,
            })
        }
        (true, _, _) => Err("--merge needs LOCAL BASE REMOTE".into()),
        (false, true, 2) => Ok(Launch::Unified(pos[0].clone(), pos[1].clone())),
        (false, true, _) => Err("--unified needs LEFT RIGHT".into()),
        (false, false, 0) => Ok(Launch::Start),
        (false, false, 2) => Ok(Launch::Compare(pos[0].clone(), pos[1].clone())),
        _ => Err("give two paths to compare".into()),
    }
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let launch = match parse_args(&args) {
        Ok(Launch::Help) => {
            println!("{USAGE}");
            return std::process::ExitCode::SUCCESS;
        }
        Ok(Launch::Unified(a, b)) => return print_unified(&a, &b),
        Ok(l) => l,
        Err(e) => {
            eprintln!("daedalus-diff: {e}\n{USAGE}");
            return std::process::ExitCode::from(2);
        }
    };
    let merging = matches!(launch, Launch::Merge { .. });
    // A merge window closed without saving fails the mergetool.
    let exit = Arc::new(AtomicI32::new(i32::from(merging)));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Daedalus Diff")
            .with_app_id("dev.daedalus.Diff")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../brand/icon-256.png"))
                    .unwrap_or_default(),
            )
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 400.0]),
        ..Default::default()
    };
    let code = exit.clone();
    let r = eframe::run_native(
        "Daedalus Diff",
        options,
        Box::new(move |cc| Ok(Box::new(app::DiffApp::new(&cc.egui_ctx, launch, code)))),
    );
    if let Err(e) = r {
        eprintln!("daedalus-diff: {e}");
        return std::process::ExitCode::from(2);
    }
    std::process::ExitCode::from(exit.load(Ordering::Relaxed) as u8)
}

fn print_unified(a: &std::path::Path, b: &std::path::Path) -> std::process::ExitCode {
    let read = |p: &std::path::Path| {
        std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
    };
    match (read(a), read(b)) {
        (Ok(x), Ok(y)) => {
            let u = model::unified(
                &x,
                &y,
                &a.display().to_string(),
                &b.display().to_string(),
                3,
            );
            print!("{u}");
            std::process::ExitCode::from(u8::from(!u.is_empty()))
        }
        (Err(e), _) | (_, Err(e)) => {
            eprintln!("daedalus-diff: {e}");
            std::process::ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn command_lines() {
        assert_eq!(parse_args(&[]), Ok(Launch::Start));
        assert_eq!(
            parse_args(&args(&["a", "b"])),
            Ok(Launch::Compare("a".into(), "b".into()))
        );
        assert_eq!(
            parse_args(&args(&["-u", "a", "b"])),
            Ok(Launch::Unified("a".into(), "b".into()))
        );
        assert_eq!(
            parse_args(&args(&["--merge", "l", "b", "r", "-o", "m"])),
            Ok(Launch::Merge {
                local: "l".into(),
                base: "b".into(),
                remote: "r".into(),
                output: "m".into()
            })
        );
        assert!(matches!(
            parse_args(&args(&["--merge", "l", "b", "r"])),
            Ok(Launch::Merge { output, .. }) if output.as_os_str() == "l"
        ));
        assert!(parse_args(&args(&["--merge", "l"])).is_err());
        assert!(parse_args(&args(&["a"])).is_err());
        assert!(parse_args(&args(&["--bogus", "a", "b"])).is_err());
        assert_eq!(
            parse_args(&args(&["--", "-a", "b"])),
            Ok(Launch::Compare("-a".into(), "b".into()))
        );
    }
}
