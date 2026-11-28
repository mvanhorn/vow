//! Native builds: compiles a lowered program to an object file with the
//! Cranelift backend and links it with the runtime platform library into an
//! executable (plan U14, U15).
//!
//! The platform library is a package directory holding `libvow_platform.a`
//! and `native-static-libs.txt`, the system libraries it needs. It is found
//! through `VOW_PLATFORM_DIR`, then next to the `vow` executable
//! (`<prefix>/lib/vow/<target>`), then in a development checkout
//! (`runtime/platform/target[/<target>]/release`, built by
//! `scripts/build-platform.sh`). The linker is `VOW_LINKER` when set, else
//! the system C compiler driver for the target.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The target triple a build is for.
pub fn target(t: &Option<String>) -> Result<String, String> {
    let t = t
        .clone()
        .unwrap_or_else(|| vow_cranelift::host_triple().to_string());
    if !vow_cranelift::TARGETS.contains(&t.as_str()) {
        return Err(format!(
            "unknown target `{t}`; the targets are:\n  {}",
            vow_cranelift::TARGETS.join("\n  ")
        ));
    }
    Ok(t)
}

fn exe_suffix(target: &str) -> &'static str {
    if target.contains("windows") {
        ".exe"
    } else {
        ""
    }
}

/// The platform package directory for a target.
fn platform_dir(target: &str) -> Result<PathBuf, String> {
    let lib = "libvow_platform.a";
    if let Some(d) = std::env::var_os("VOW_PLATFORM_DIR") {
        let d = PathBuf::from(d);
        if d.join(lib).is_file() {
            return Ok(d);
        }
        return Err(format!(
            "VOW_PLATFORM_DIR is set to {}, which holds no {lib}",
            d.display()
        ));
    }
    let mut tried = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(prefix) = exe.parent().and_then(|b| b.parent()) {
            tried.push(prefix.join("lib").join("vow").join(target));
        }
    }
    let dev = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime/platform/target");
    tried.push(dev.join(target).join("release"));
    if target == vow_cranelift::host_triple() {
        tried.push(dev.join("release"));
    }
    for d in &tried {
        if d.join(lib).is_file() {
            return Ok(d.clone());
        }
    }
    Err(format!(
        "the runtime platform library for {target} was not found; looked in:\n  {}\n\
         build it with `scripts/build-platform.sh {target}` or set VOW_PLATFORM_DIR",
        tried
            .iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join("\n  ")
    ))
}

/// The linker driver and its target flags.
fn linker(target: &str) -> (String, Vec<String>) {
    if let Ok(l) = std::env::var("VOW_LINKER") {
        let mut words = l.split_whitespace().map(String::from);
        let first = words.next().unwrap_or_else(|| "cc".into());
        return (first, words.collect());
    }
    let arch = target.split('-').next().unwrap_or("x86_64");
    if target.contains("windows") {
        // The main thread gets the 8 MiB stack it has elsewhere (spec 10.4).
        return (
            format!("{arch}-w64-mingw32-clang"),
            vec!["-Wl,--stack,8388608".into()],
        );
    }
    if target.contains("apple") {
        let a = if arch == "aarch64" { "arm64" } else { arch };
        return ("cc".into(), vec!["-arch".into(), a.into()]);
    }
    ("cc".into(), Vec::new())
}

/// Linker flags that keep executables small: drop the runtime code a
/// program never reaches (TLS, networking and the rest), and in release
/// builds strip symbols. Panic traces come from the compiler's own tables,
/// so stripping loses nothing they need.
fn size_flags(target: &str, release: bool) -> Vec<&'static str> {
    let mut f = Vec::new();
    if target.contains("apple") {
        f.push("-Wl,-dead_strip");
        if release {
            f.extend(["-Wl,-x", "-Wl,-S"]);
        }
    } else {
        f.push("-Wl,--gc-sections");
        if release {
            f.push("-s");
        }
    }
    f
}

/// Compiles and links `p` into the executable `out`.
pub fn build(
    p: &vow_ir::ir::Program,
    target: &str,
    release: bool,
    out: &Path,
) -> Result<(), String> {
    let o = vow_cranelift::Options {
        target: Some(target.to_string()),
        optimize: release,
    };
    let obj = vow_cranelift::compile(p, &o)?;
    // For debugging the backend: keep a copy of the object file.
    if let Some(keep) = std::env::var_os("VOW_SAVE_OBJ") {
        let _ = std::fs::write(keep, &obj);
    }
    let pkg = platform_dir(target)?;
    let tmp = scratch_dir()?;
    let obj_path = tmp.path().join("main.o");
    std::fs::write(&obj_path, obj).map_err(|e| format!("writing {}: {e}", obj_path.display()))?;
    let flags = std::fs::read_to_string(pkg.join("native-static-libs.txt")).unwrap_or_default();
    let (cc, pre) = linker(target);
    let mut cmd = Command::new(&cc);
    cmd.args(&pre)
        .arg(&obj_path)
        .arg(pkg.join("libvow_platform.a"))
        .arg(format!("-L{}", pkg.display()))
        .args(flags.split_whitespace())
        .args(size_flags(target, release))
        .arg("-o")
        .arg(out);
    let r = cmd
        .output()
        .map_err(|e| format!("running the linker `{cc}`: {e}"))?;
    if !r.status.success() {
        return Err(format!(
            "linking failed ({cc}):\n{}{}",
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        ));
    }
    Ok(())
}

/// A directory for intermediate files, removed when dropped.
pub struct ScratchDir(PathBuf);

impl ScratchDir {
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A new empty directory for intermediate files.
pub fn scratch_dir() -> Result<ScratchDir, String> {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let d = std::env::temp_dir().join(format!(
        "vow-build-{}-{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    std::fs::create_dir_all(&d).map_err(|e| format!("creating {}: {e}", d.display()))?;
    Ok(ScratchDir(d))
}

/// The path of the executable for a program built to a scratch directory.
pub fn exe_in(dir: &Path, target: &str) -> PathBuf {
    dir.join(format!("program{}", exe_suffix(target)))
}

/// The default output name of `vow build`.
pub fn default_output(path: &Path, target: &str) -> PathBuf {
    let stem = if path.is_dir() {
        std::fs::canonicalize(path)
            .ok()
            .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "main".into())
    } else {
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "main".into())
    };
    PathBuf::from(format!("{stem}{}", exe_suffix(target)))
}
