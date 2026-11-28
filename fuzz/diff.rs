//! Run with `vow-diff <vow executable> <first seed> [count]`.
mod gen;

use std::{env, fs, path::Path, process::ExitCode, time::Duration};
use vow_test::conformance::{Compiler, Invocation, VowBinary};

fn check(case: &gen::Case, vow: &impl Compiler, dir: &Path) -> Result<(), String> {
    fs::write(dir.join("main.vow"), &case.source).map_err(|e| e.to_string())?;
    let mut reference = None;
    for stage in ["check", "interp", "cranelift", "llvm"] {
        let args = match stage {
            "check" => vec!["check", "main.vow"],
            "llvm" => vec!["run", "--release", "--backend", stage, "main.vow"],
            _ => vec!["run", "--backend", stage, "main.vow"],
        };
        let output = vow
            .invoke(&Invocation {
                args: args.into_iter().map(str::to_owned).collect(),
                stdin: None,
                cwd: dir.to_owned(),
                timeout: Duration::from_secs(60),
            })
            .map_err(|e| format!("{stage}: {e}"))?;
        let expected = if stage == "check" { 0 } else { case.exit };
        if output.status != Some(expected) || output.timed_out {
            return Err(format!(
                "{stage}: expected exit {expected}, got {:?} (timeout: {})\n{}",
                output.status,
                output.timed_out,
                String::from_utf8_lossy(&output.stderr)
            ));
        }
        if stage == "interp" {
            if output.stdout.is_empty() {
                return Err("interp produced no output for a program with print statements".into());
            }
            reference = Some((output.stdout, output.stderr));
        } else if let Some((stdout, stderr)) = &reference {
            for (stream, expected, actual) in [
                ("stdout", stdout, &output.stdout),
                ("stderr", stderr, &output.stderr),
            ] {
                if expected != actual {
                    return Err(format!(
                        "{stage} {stream} differs from interp\ninterp:\n{}\n{stage}:\n{}",
                        String::from_utf8_lossy(expected),
                        String::from_utf8_lossy(actual)
                    ));
                }
            }
        }
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    if !(2..=3).contains(&args.len()) {
        return Err("usage: vow-diff <vow executable> <first seed> [count]".into());
    }
    let number = |i: usize| {
        args[i]
            .to_str()
            .and_then(|v| v.parse::<u64>().ok())
            .ok_or_else(|| format!("invalid number: {:?}", args[i]))
    };
    let start = number(1)?;
    let count = if args.len() == 3 { number(2)? } else { 1 };
    let last = count
        .checked_sub(1)
        .and_then(|n| start.checked_add(n))
        .ok_or("invalid seed range")?;
    let vow = VowBinary {
        path: fs::canonicalize(&args[0]).map_err(|e| e.to_string())?,
    };
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let dir = env::temp_dir().join(format!("vow-diff-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    for seed in start..=last {
        if let Err(e) = check(&gen::generate(seed), &vow, &dir) {
            return Err(format!(
                "seed {seed}: {e}\nsource: {}\nreplay: \"{}\" \"{}\" {seed}",
                dir.join("main.vow").display(),
                env::current_exe().map_err(|e| e.to_string())?.display(),
                vow.path.display()
            ));
        }
    }
    fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
    println!("Seeds {start} through {last} agreed on interp, cranelift and llvm.");
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
