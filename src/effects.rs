//! Effect names. The checking itself lives in the type checker, which
//! accumulates effects while checking bodies.

use crate::types::EFFECT_NAMES;

pub fn is_effect_name(n: &str) -> bool {
    EFFECT_NAMES.contains(&n)
}

pub fn describe(n: &str) -> &'static str {
    match n {
        "io" => "standard input and output",
        "fs" => "the file system",
        "net" => "the network",
        "env" => "environment variables and command-line arguments",
        "proc" => "running processes and exiting",
        "time" => "the clock and sleeping",
        "rand" => "random numbers",
        "ffi" => "calling foreign (C) code, which the compiler cannot verify",
        _ => "an unknown effect",
    }
}
