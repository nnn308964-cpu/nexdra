//! Minimal kernel entry point: boot, start, optionally register manifests, shut down.
//! Prints every event as one JSON line on stdout; diagnostics go to stderr.

use nexdra_kernel::json;
use nexdra_kernel::supervisor::Supervisor;
use std::path::PathBuf;
use std::process::ExitCode;

fn usage() -> &'static str {
    "usage: nexdra-kernel [--config DIR] [--manifest FILE]... | --version"
}

fn main() -> ExitCode {
    let mut config_dir = PathBuf::from("config");
    let mut manifests: Vec<PathBuf> = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--version" => {
                println!("nexdra-kernel {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--config" => match args.next() {
                Some(d) => config_dir = PathBuf::from(d),
                None => {
                    eprintln!("{}", usage());
                    return ExitCode::from(2);
                }
            },
            "--manifest" => match args.next() {
                Some(f) => manifests.push(PathBuf::from(f)),
                None => {
                    eprintln!("{}", usage());
                    return ExitCode::from(2);
                }
            },
            _ => {
                eprintln!("{}", usage());
                return ExitCode::from(2);
            }
        }
    }

    let sup = match Supervisor::boot(&config_dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("boot failed: {}", e);
            return ExitCode::from(1);
        }
    };
    let id = sup.identity.current();
    eprintln!("{} kernel {} on {}/{}", id.display_name, id.version, sup.platform.os, sup.platform.arch);

    if let Err(e) = sup.start() {
        eprintln!("start failed: {}", e);
        return ExitCode::from(1);
    }

    let mut exit = ExitCode::SUCCESS;
    for path in &manifests {
        let result = std::fs::read_to_string(path)
            .map_err(|e| format!("cannot read {}: {}", path.display(), e))
            .and_then(|t| json::parse(&t).map_err(|e| format!("{}: {}", path.display(), e)))
            .and_then(|v| sup.registry.register_json(&v));
        match result {
            Ok(id) => eprintln!("registered module '{}'", id),
            Err(e) => {
                eprintln!("module rejected: {}", e);
                exit = ExitCode::from(1);
            }
        }
    }

    let _ = sup.shutdown();
    for ev in sup.bus.history() {
        println!("{}", json::to_string(&ev.to_json()));
    }
    exit
}
