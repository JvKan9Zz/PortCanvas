use serde_json::json;
use std::{io, path::PathBuf};
#[cfg(windows)]
mod kernel;

#[derive(serde::Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
enum Mode {
    ReadOnly,
    WorkspaceWrite,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Request {
    protocol: u32,
    mode: Mode,
    cwd: PathBuf,
    writable_roots: Vec<PathBuf>,
    program: String,
    args: Vec<String>,
    timeout_seconds: u32,
}

fn execute() -> Result<i32, Box<dyn std::error::Error>> {
    match std::env::args().nth(1).as_deref() {
        Some("--probe") => {
            let probe = if cfg!(windows) {
                json!({"protocol":1,"version":env!("CARGO_PKG_VERSION"),"platform":"windows","enforcement":"partial","capabilities":["read-only","workspace-write"]})
            } else {
                json!({"protocol":1,"supported":false})
            };
            println!("{probe}");
            Ok(0)
        }
        Some("--run") => {
            let r: Request = serde_json::from_reader(io::stdin().lock())?;
            if r.protocol != 1
                || !(1..=1800).contains(&r.timeout_seconds)
                || !r.cwd.is_absolute()
                || r.program.is_empty()
                || r.writable_roots.len() > 128
                || (r.mode == Mode::ReadOnly) != r.writable_roots.is_empty()
            {
                return Err("invalid sandbox request".into());
            }
            #[cfg(windows)]
            return kernel::run(r);
            #[cfg(not(windows))]
            return Err("unsupported platform".into());
        }
        _ => Err("expected --probe or --run".into()),
    }
}
fn main() {
    let code = execute().unwrap_or_else(|e| {
        eprintln!("{}", json!({"protocol":1,"sandboxError":e.to_string()}));
        125
    });
    std::process::exit(code)
}
