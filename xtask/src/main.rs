//! Developer task runner (#23). Same workflows as the shell scripts, but
//! reachable from any shell: `cargo xtask <task>`.

use std::process::{exit, Command, ExitStatus};

const USAGE: &str = "\
usage: cargo xtask <task>

  dev          run the full variant on the default port
  build        build the full variant (debug)
  build-lite   build the lite variant and copy it to target/variants
  build-web    build the tiny static host
  desk         rebuild the Desk bundle (web/dist) with Vite
  test         cargo test (workspace)
  check        fmt --check + clippy (deny warnings)
  smoke        scripts/smoke.sh
  parity       scripts/parity.py (server on :8455)
  cli          scripts/cli.sh
  ratelimit    scripts/ratelimit.sh
  variants     scripts/variants.sh (lite/full/web Desk checks)
  bench        scripts/bench.sh (boot, schema, inserts, list latency)
  memory       scripts/memory.sh (RSS budgets)
  sizes        scripts/sizes.sh (bundle/binary budgets)
";

fn run(cmd: &str, args: &[&str], cwd: Option<&str>) -> ExitStatus {
    let mut c = Command::new(cmd);
    c.args(args);
    if let Some(dir) = cwd {
        c.current_dir(dir);
    }
    match c.status() {
        Ok(status) => status,
        Err(err) => {
            eprintln!("xtask: failed to run {cmd}: {err}");
            exit(1);
        }
    }
}

fn win_exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn main() {
    let task = std::env::args().nth(1).unwrap_or_default();
    let status = match task.as_str() {
        "dev" => run(
            &win_exe("cargo"),
            &["run", "--bin", "doktype-cli", "--", "start"],
            None,
        ),
        "build" => run("cargo", &["build"], None),
        "build-lite" => {
            let s = run(
                "cargo",
                &[
                    "build",
                    "--no-default-features",
                    "--features",
                    "lite",
                    "--bin",
                    "doktype-cli",
                ],
                None,
            );
            if s.success() {
                std::fs::create_dir_all("target/variants").ok();
                std::fs::copy(
                    format!("target/debug/{}", win_exe("doktype-cli")),
                    format!("target/variants/{}", win_exe("doktype-lite")),
                )
                .ok();
            }
            s
        }
        "build-web" => run(
            "cargo",
            &["build", "-p", "doktype-web", "--profile", "tiny"],
            None,
        ),
        "desk" => run("npm", &["run", "build"], Some("web")),
        "test" => run("cargo", &["test"], None),
        "check" => {
            let fmt = run("cargo", &["fmt", "--all", "--", "--check"], None);
            if !fmt.success() {
                fmt
            } else {
                run(
                    "cargo",
                    &["clippy", "--all-targets", "--", "-D", "warnings"],
                    None,
                )
            }
        }
        "smoke" => run("bash", &["scripts/smoke.sh"], None),
        "parity" => run(&win_exe("python"), &["scripts/parity.py"], None),
        "cli" => run("bash", &["scripts/cli.sh"], None),
        "ratelimit" => run("bash", &["scripts/ratelimit.sh"], None),
        "variants" => run("bash", &["scripts/variants.sh"], None),
        "bench" => run("bash", &["scripts/bench.sh"], None),
        "memory" => run("bash", &["scripts/memory.sh"], None),
        "sizes" => run("bash", &["scripts/sizes.sh"], None),
        _ => {
            eprint!("{USAGE}");
            exit(2);
        }
    };
    if !status.success() {
        exit(status.code().unwrap_or(1));
    }
}
