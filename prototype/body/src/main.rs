//! Run body tracking over a video file and write numbers and overlays.
//!
//! ```text
//! cargo run --release -- [--video FILE] [--ort DLL] [--out DIR] [--smooth 0..1] [--threads N] [--frames 10,20] [--no-fingers]
//!     [--baseline (first version)] [--compare (before/after images and table)]
//! ```
//!
//! Defaults: the CC0 sample `../samples/bim-pahang/BIM_Pahang.webm`, the ONNX
//! Runtime library from `ORT_DYLIB_PATH` or `runtime/`, output to
//! `target/verify/`. Only video files are read; no camera is ever opened.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use connect_body::Improvements;
use connect_body::report::{RunOptions, compare, run};

fn main() -> ExitCode {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut options = RunOptions::defaults(root);
    let mut compare_mode = false;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or_else(|| format!("{name} needs a value"));
        let parsed: Result<(), String> = match arg.as_str() {
            "--video" => value("--video").map(|v| options.video = PathBuf::from(v)),
            "--ort" => value("--ort").map(|v| options.ort = Some(PathBuf::from(v))),
            "--out" => value("--out").map(|v| options.out = PathBuf::from(v)),
            "--smooth" => value("--smooth")
                .and_then(|v| v.parse().map_err(|_| "bad --smooth".into()))
                .map(|v| options.smooth = v),
            "--threads" => value("--threads")
                .and_then(|v| v.parse().map_err(|_| "bad --threads".into()))
                .map(|v| options.threads = v),
            "--frames" => value("--frames").and_then(|v| {
                v.split(',')
                    .map(|f| {
                        f.trim()
                            .parse::<usize>()
                            .map_err(|_| format!("bad frame {f}"))
                    })
                    .collect::<Result<Vec<_>, _>>()
                    .map(|frames| options.extra_overlays = frames)
            }),
            "--compare" => {
                compare_mode = true;
                Ok(())
            }
            "--baseline" => {
                options.improvements = Improvements::baseline();
                Ok(())
            }
            "--no-fingers" => {
                options.fingers = false;
                Ok(())
            }
            other => Err(format!("unknown argument {other}")),
        };
        if let Err(message) = parsed {
            eprintln!("{message}");
            return ExitCode::from(2);
        }
    }
    if compare_mode {
        return match compare(&options) {
            Ok(comparison) => {
                println!("{}", comparison.text());
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    match run(&options) {
        Ok(summary) => {
            println!("{}", summary.text());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
