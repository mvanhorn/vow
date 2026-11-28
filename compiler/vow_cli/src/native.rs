//! Native builds: compiles a lowered program to an object file with the
//! Cranelift backend and links it with the runtime platform library into an
//! executable (plan U14, U15).
//!
//! The platform library is a package directory holding `libvow_platform.a`
//! and `native-static-libs.txt`, the system libraries it needs. It is found
//! through `VOW_PLATFORM_DIR`, then next to the `vow` executable
//! (`<prefix>/lib/vow/<target>`), then in a development checkout
//! (`runtime/platform/target/<target>/release`, built by
//! `scripts/build-platform.sh`). Next to the library sits `sysroot/`, the
//! CRT objects and libc stubs the target links against, and the linker is
//! the bundled LLD (`scripts/build-sysroot.sh` sets both up in a checkout).
//! `VOW_LINKER` switches to a system C compiler driver instead.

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

/// The bundled linker: `VOW_LLD`, then `<prefix>/lib/vow/bin/rust-lld`
/// next to the `vow` executable, then a development checkout's copy in
/// `runtime/platform/target/bin` (made by `scripts/build-sysroot.sh`).
fn lld() -> Result<PathBuf, String> {
    let name = format!("rust-lld{}", std::env::consts::EXE_SUFFIX);
    if let Some(p) = std::env::var_os("VOW_LLD") {
        return Ok(PathBuf::from(p));
    }
    let mut tried = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(prefix) = exe.parent().and_then(|b| b.parent()) {
            tried.push(prefix.join("lib").join("vow").join("bin").join(&name));
        }
    }
    tried.push(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../runtime/platform/target/bin")
            .join(&name),
    );
    tried.iter().find(|p| p.is_file()).cloned().ok_or_else(|| {
        format!(
            "the bundled linker was not found; looked in:\n  {}\n\
             set it up with `scripts/build-sysroot.sh` or set VOW_LLD",
            tried
                .iter()
                .map(|d| d.display().to_string())
                .collect::<Vec<_>>()
                .join("\n  ")
        )
    })
}

/// The target's link sysroot, which ships inside its platform package.
fn sysroot(pkg: &Path, target: &str) -> Result<PathBuf, String> {
    let s = pkg.join("sysroot");
    if s.is_dir() {
        Ok(s)
    } else {
        Err(format!(
            "the link sysroot for {target} was not found at {}; \
             build it with `scripts/build-sysroot.sh {target}`",
            s.display()
        ))
    }
}

/// The LLD command line for `target`: everything but the program's own
/// object, which goes where `{obj}` stands, and the platform libraries,
/// which go where `{lib}` stands (the inputs' order matters to ELF and
/// PE links).
fn lld_args(target: &str, sys: &Path, release: bool) -> Result<Vec<String>, String> {
    let s = |f: &str| sys.join(f).display().to_string();
    let root = sys.display().to_string();
    let arch = target.split('-').next().unwrap_or("x86_64");
    let mut a: Vec<String> = Vec::new();
    fn add(a: &mut Vec<String>, xs: &[&str]) {
        a.extend(xs.iter().map(|x| x.to_string()));
    }
    if target.contains("apple") {
        let arch = if arch == "aarch64" { "arm64" } else { arch };
        add(&mut a, &["-flavor", "darwin", "-arch", arch]);
        let version_file = sys.join("macos-sdk-version");
        let sdk = match std::fs::read_to_string(&version_file) {
            Ok(version) => version,
            // Existing platform archives predate the SDK stamp.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => "11.0".into(),
            Err(e) => return Err(format!("reading {}: {e}", version_file.display())),
        };
        add(&mut a, &["-platform_version", "macos", "11.0", sdk.trim()]);
        add(&mut a, &["-syslibroot", &root]);
        add(&mut a, &["{obj}", "{lib}", "-lSystem", "-dead_strip"]);
        if release {
            add(&mut a, &["-x", "-S"]);
        }
        return Ok(a);
    }
    add(&mut a, &["-flavor", "gnu"]);
    if target.contains("windows") {
        let m = if arch == "aarch64" {
            "arm64pe"
        } else {
            "i386pep"
        };
        add(&mut a, &["-m", m, "--subsystem", "console"]);
        // The main thread gets the 8 MiB stack it has elsewhere (spec 10.4).
        add(&mut a, &["--stack", "8388608"]);
        // The link line llvm-mingw's clang driver uses.
        add(&mut a, &[&s("crt2.o"), &s("crtbegin.o"), "{obj}", "{lib}"]);
        add(&mut a, &["-L", &root, "--start-group", "-lmingw32"]);
        add(&mut a, &["-lclang_rt.builtins", "-lunwind", "-lmoldname"]);
        add(
            &mut a,
            &["-lmingwex", "-lmsvcrt", "-ladvapi32", "-lshell32"],
        );
        add(
            &mut a,
            &["-luser32", "-lkernel32", "--end-group", &s("crtend.o")],
        );
    } else if target.contains("musl") {
        add(&mut a, &["-static", "--eh-frame-hdr", "-z", "noexecstack"]);
        add(&mut a, &[&s("crt1.o"), &s("crti.o"), &s("crtbegin.o")]);
        add(&mut a, &["{obj}", "{lib}", "-L", &root]);
        add(&mut a, &["--start-group", "-lunwind", "-lc", "--end-group"]);
        add(&mut a, &[&s("crtend.o"), &s("crtn.o")]);
    } else {
        let (multi, loader) = if arch == "aarch64" {
            ("aarch64-linux-gnu", "/lib/ld-linux-aarch64.so.1")
        } else {
            ("x86_64-linux-gnu", "/lib64/ld-linux-x86-64.so.2")
        };
        let usr = |f: &str| s(&format!("usr/lib/{multi}/{f}"));
        add(&mut a, &["-pie", "--eh-frame-hdr", "-z", "noexecstack"]);
        add(&mut a, &["-z", "relro", "--hash-style=gnu", "--build-id"]);
        add(&mut a, &["--dynamic-linker", loader]);
        add(&mut a, &[&format!("--sysroot={root}")]);
        add(&mut a, &[&usr("Scrt1.o"), &usr("crti.o"), "{obj}", "{lib}"]);
        add(&mut a, &["-L", &usr(""), "-L", &s(&format!("lib/{multi}"))]);
        add(&mut a, &["--as-needed", "-lgcc_s", "-lc", "--no-as-needed"]);
        add(&mut a, &[&usr("crtn.o")]);
    }
    a.push("--gc-sections".into());
    if release && target.contains("windows") {
        a.push("-s".into());
    }
    Ok(a)
}

/// System libraries the platform package asks for that the sysroot must
/// supply, minus those the link line above always passes. On macOS all of
/// them (`-lc`, `-lm`, `-liconv`) resolve through libSystem, and the
/// runtime calls no iconv function, so none are passed.
fn extra_libs(target: &str, flags: &str) -> Vec<String> {
    if target.contains("apple") {
        return Vec::new();
    }
    let always = [
        "-lc",
        "-lunwind",
        "-lgcc_s",
        "-lmingw32",
        "-lmingwex",
        "-lmsvcrt",
    ];
    flags
        .split_whitespace()
        .filter(|f| !always.contains(f))
        .map(String::from)
        .collect()
}

/// A system C compiler driver, used only when `VOW_LINKER` is set: the
/// escape hatch for a platform the bundled sysroots do not cover yet.
fn driver_cmd(
    l: &str,
    target: &str,
    release: bool,
    obj: &[PathBuf],
    pkg: &Path,
    flags: &str,
) -> Command {
    let mut words = l.split_whitespace();
    let mut cmd = Command::new(words.next().unwrap_or("cc"));
    cmd.args(words).args(obj).arg(pkg.join("libvow_platform.a"));
    cmd.arg(format!("-L{}", pkg.display()));
    cmd.args(flags.split_whitespace());
    if target.contains("apple") {
        cmd.arg("-Wl,-dead_strip");
        if release {
            cmd.args(["-Wl,-x", "-Wl,-S"]);
        }
    } else {
        cmd.arg("-Wl,--gc-sections");
        if release && target.contains("windows") {
            cmd.arg("-s");
        }
        if target.contains("windows") {
            cmd.arg("-Wl,--stack,8388608");
        }
    }
    cmd
}

/// Compiles and links `p` into the executable `out` with the bundled LLD
/// and the target's sysroot, so no system compiler or linker is needed and
/// any target builds from any host (KTD6). Unused runtime code (TLS,
/// networking and the rest) is dropped. ELF release binaries retain DWARF
/// for native debuggers. Panic traces use the separate Vow trace table.
pub fn build(
    p: &vow_ir::ir::Program,
    target: &str,
    options: &crate::build::BuildOpts,
    out: &Path,
) -> Result<(), String> {
    let release = options.release;
    let backend = options.backend.as_str();
    let o = vow_cranelift::Options {
        target: Some(target.to_string()),
        optimize: release,
    };
    let (obj, trace): (Vec<u8>, Option<Vec<u8>>) = match backend {
        "cranelift" => (vow_cranelift::compile(p, &o)?, None),
        #[cfg(feature = "llvm")]
        "llvm" => {
            let (code, trace) = vow_llvm::compile(p, target, release || !options.debugger)?;
            (code, Some(trace))
        }
        _ => return Err(format!("unavailable native backend {backend}")),
    };
    // For debugging the backend: keep a copy of the object file.
    if let Some(keep) = std::env::var_os("VOW_SAVE_OBJ") {
        let _ = std::fs::write(keep, &obj);
    }
    let pkg = platform_dir(target)?;
    let tmp = scratch_dir()?;
    let obj_path = tmp.path().join("main.o");
    std::fs::write(&obj_path, obj).map_err(|e| format!("writing {}: {e}", obj_path.display()))?;
    let mut objects = vec![obj_path];
    if let Some(trace) = trace {
        let path = tmp.path().join("trace.o");
        std::fs::write(&path, trace).map_err(|e| format!("writing {}: {e}", path.display()))?;
        objects.push(path);
    }
    let flags = std::fs::read_to_string(pkg.join("native-static-libs.txt")).unwrap_or_default();
    // Mach-O stores a debug map pointing into the input objects. Keep its
    // local symbols until dsymutil has linked their DWARF into the sidecar.
    let mac_symbols = backend == "llvm" && target.contains("apple");
    let strip = release && !mac_symbols;
    let mut cmd = if let Ok(l) = std::env::var("VOW_LINKER") {
        driver_cmd(&l, target, strip, &objects, &pkg, &flags)
    } else {
        let sys = sysroot(&pkg, target)?;
        let lld = lld()?;
        let mut cmd = Command::new(&lld);
        // Linux rust-lld loads the shared LLVM library shipped beside it.
        // rust-lld may load the toolchain's shared LLVM library, which
        // ships beside it.
        let var = if cfg!(target_os = "macos") {
            Some("DYLD_LIBRARY_PATH")
        } else if cfg!(target_os = "linux") {
            Some("LD_LIBRARY_PATH")
        } else {
            None
        };
        if let (Some(var), Some(dir)) = (var, lld.parent()) {
            let mut path = std::ffi::OsString::from(dir);
            if let Some(old) = std::env::var_os(var) {
                path.push(":");
                path.push(old);
            }
            cmd.env(var, path);
        }
        for a in lld_args(target, &sys, strip)? {
            match a.as_str() {
                "{obj}" => {
                    cmd.args(&objects);
                }
                "{lib}" => {
                    cmd.arg(pkg.join("libvow_platform.a"))
                        .arg("-L")
                        .arg(&pkg)
                        .args(extra_libs(target, &flags));
                }
                _ => {
                    cmd.arg(a);
                }
            }
        }
        cmd
    };
    if target.contains("windows") && backend == "llvm" {
        let mut pdb = std::ffi::OsString::from("--pdb=");
        pdb.push(out);
        pdb.push(".pdb");
        if std::env::var_os("VOW_LINKER").is_some() {
            cmd.arg("-Xlinker");
        }
        cmd.arg(pdb);
    }
    cmd.arg("-o").arg(out);
    let r = cmd
        .output()
        .map_err(|e| format!("running the linker {:?}: {e}", cmd.get_program()))?;
    if !r.status.success() {
        return Err(format!(
            "linking failed ({}):\n{}{}",
            cmd.get_program().to_string_lossy(),
            String::from_utf8_lossy(&r.stdout),
            String::from_utf8_lossy(&r.stderr)
        ));
    }
    if mac_symbols {
        let name = format!("dsymutil{}", std::env::consts::EXE_SUFFIX);
        let bundled = std::env::current_exe()
            .ok()
            .and_then(|exe| Some(exe.parent()?.parent()?.join("lib/vow/bin").join(&name)));
        let tool = bundled
            .filter(|p| p.is_file())
            .or_else(|| {
                option_env!("LLVM_SYS_231_PREFIX")
                    .map(|p| Path::new(p).join("bin").join(&name))
                    .filter(|p| p.is_file())
            })
            .unwrap_or_else(|| PathBuf::from(name));
        let result = Command::new(&tool)
            .arg(out)
            .output()
            .map_err(|e| format!("running {} on {}: {e}", tool.display(), out.display()))?;
        if !result.status.success() {
            return Err(format!(
                "linking macOS debug symbols for {}: {}",
                out.display(),
                String::from_utf8_lossy(&result.stderr)
            ));
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn darwin_link_reads_packaged_sdk_and_preserves_deployment_target() {
        let dir = scratch_dir().unwrap();
        for (stamp, expected) in [(None, "11.0"), (Some("26.4\n"), "26.4")] {
            if let Some(version) = stamp {
                std::fs::write(dir.path().join("macos-sdk-version"), version).unwrap();
            }
            for target in ["aarch64-apple-darwin", "x86_64-apple-darwin"] {
                let args = lld_args(target, dir.path(), true).unwrap();
                assert!(args
                    .windows(4)
                    .any(|args| args == ["-platform_version", "macos", "11.0", expected]));
            }
        }
    }
}
