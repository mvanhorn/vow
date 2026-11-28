//! The conformance suite runner.
//!
//! The suite under `conformance/` defines what a correct Vow compiler does.
//! Each test is a `.vow` file, or a directory holding `main.vow` (or a package
//! with `vow.toml` and `src/main.vow`) and any other
//! files it needs, and cites the specification sections it checks with a
//! `// spec:` directive. `conformance/README.md` documents the format.
//!
//! The runner drives a compiler through the [`Compiler`] trait, so the real
//! `vow` binary and in-process fakes are interchangeable. It gates against
//! `conformance/expected-fail.toml`: a run passes when exactly the listed
//! tests fail. A listed test that passes and an unlisted test that fails are
//! both errors, so the list shrinks as the compiler grows and never hides a
//! regression.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;

/// The name of the expected-failure list inside the suite directory.
pub const EXPECTED_FAIL_FILE: &str = "expected-fail.toml";

/// Default wall-clock limit for one compiler invocation.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// Where a test runs. Program tests run on both code generators; diagnostic
/// tests run through `vow check`; formatting tests run through `vow fmt`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Target {
    Cranelift,
    Llvm,
    /// The reference interpreter over the IR (`--backend interp`).
    Interp,
    Check,
    Fmt,
}

impl Target {
    /// The targets a run checks when none is named. The interpreter is the
    /// reference for the backends and runs only when asked for.
    pub const DEFAULT: [Target; 4] = [Target::Cranelift, Target::Llvm, Target::Check, Target::Fmt];

    pub const ALL: [Target; 5] = [
        Target::Cranelift,
        Target::Llvm,
        Target::Interp,
        Target::Check,
        Target::Fmt,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Target::Cranelift => "cranelift",
            Target::Llvm => "llvm",
            Target::Interp => "interp",
            Target::Check => "check",
            Target::Fmt => "fmt",
        }
    }

    pub fn parse(s: &str) -> Option<Target> {
        Target::ALL.into_iter().find(|t| t.name() == s)
    }
}

/// What a test asks the compiler to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `vow run`: compare stdout, exit code and stderr fragments.
    Run,
    /// `vow test`: like `Run`, but through the test runner.
    Test,
    /// `vow check --json`: compare the reported error codes and lines.
    Check,
    /// `vow fmt --print -`: compare the formatted text and check idempotence.
    Fmt,
}

impl Kind {
    pub fn targets(self) -> &'static [Target] {
        match self {
            Kind::Run | Kind::Test => &[Target::Cranelift, Target::Llvm, Target::Interp],
            Kind::Check => &[Target::Check],
            Kind::Fmt => &[Target::Fmt],
        }
    }
}

/// A diagnostic the compiler must report: `code` with its primary span
/// from `line`:`column` to `end_line`:`end_column`, in `file`. `file` is
/// relative to the test directory, or the file name for a single-file test.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ExpectedError {
    pub file: String,
    pub line: u32,
    pub code: String,
    pub column: u32,
    pub end_line: u32,
    pub end_column: u32,
    /// `error` or `warning`.
    pub severity: &'static str,
}

impl ExpectedError {
    fn describe(&self) -> String {
        format!(
            "{} {} on {}",
            self.severity,
            self.code,
            span_text(
                &self.file,
                self.line,
                self.column,
                self.end_line,
                self.end_column
            )
        )
    }
}

fn span_text(file: &str, line: u32, column: u32, end_line: u32, end_column: u32) -> String {
    if end_line == line {
        format!("{file}:{line}:{column}-{end_column}")
    } else {
        format!("{file}:{line}:{column}-{end_line}:{end_column}")
    }
}

/// Parses the codes of an `// error:` or `// warning:` directive on `line`:
/// `CODE @COL-ENDCOL`, or `CODE @COL-ENDLINE:ENDCOL` for a span that ends on
/// a later line, separated by commas.
fn parse_expected(
    value: &str,
    line: u32,
    file: &str,
    severity: &'static str,
) -> Result<Vec<ExpectedError>, String> {
    let mut out = Vec::new();
    for item in value.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        let (code, span) = match item.split_once('@') {
            Some((c, s)) => (c.trim(), s.trim()),
            None => {
                return Err(format!(
                    "{file}:{line}: `{item}` needs its full span, as `{item} @COLUMN-END_COLUMN`"
                ))
            }
        };
        let bad = || format!("{file}:{line}: cannot read the span `@{span}` of `{code}`");
        let (col, end) = span.split_once('-').ok_or_else(bad)?;
        let column: u32 = col.parse().map_err(|_| bad())?;
        let (end_line, end_column) = match end.split_once(':') {
            Some((l, c)) => (l.parse().map_err(|_| bad())?, c.parse().map_err(|_| bad())?),
            None => (line, end.parse().map_err(|_| bad())?),
        };
        out.push(ExpectedError {
            file: file.to_string(),
            line,
            code: code.to_string(),
            column,
            end_line,
            end_column,
            severity,
        });
    }
    Ok(out)
}

/// One conformance test and everything its directives ask for.
#[derive(Clone, Debug)]
pub struct ConformanceTest {
    /// Path relative to the suite root, with `/` separators.
    pub id: String,
    /// The `.vow` file, or the test directory.
    pub path: PathBuf,
    /// The file that holds the test's directives and names its sidecars.
    pub main_file: PathBuf,
    pub kind: Kind,
    pub sections: Vec<String>,
    pub exit: i32,
    pub stderr: Vec<String>,
    pub errors: Vec<ExpectedError>,
    pub args: Vec<String>,
    pub timeout: Duration,
}

impl ConformanceTest {
    /// Expected standard output: `<stem>.out` next to the main file.
    pub fn out_path(&self) -> PathBuf {
        self.main_file.with_extension("out")
    }

    /// Standard input fed to the program: `<stem>.in`, when present.
    pub fn in_path(&self) -> PathBuf {
        self.main_file.with_extension("in")
    }

    pub fn targets(&self) -> &'static [Target] {
        self.kind.targets()
    }
}

/// A compiler under test.
pub trait Compiler: Sync {
    fn invoke(&self, inv: &Invocation) -> io::Result<ProcessOutput>;
}

/// One command-line invocation of the compiler.
#[derive(Clone, Debug)]
pub struct Invocation {
    pub args: Vec<String>,
    pub stdin: Option<Vec<u8>>,
    pub cwd: PathBuf,
    pub timeout: Duration,
}

/// What an invocation produced. `status` is `None` when the process was
/// killed by a signal or by the timeout.
#[derive(Clone, Debug, Default)]
pub struct ProcessOutput {
    pub status: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
}

/// The real compiler: a `vow` executable run as a child process.
pub struct VowBinary {
    pub path: PathBuf,
}

impl Compiler for VowBinary {
    fn invoke(&self, inv: &Invocation) -> io::Result<ProcessOutput> {
        let mut cmd = Command::new(&self.path);
        cmd.args(&inv.args)
            .current_dir(&inv.cwd)
            .env("NO_COLOR", "1")
            .stdin(if inv.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Its own process group, so a timeout can kill the programs the
        // compiler started as well as the compiler.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut child = cmd.spawn()?;
        if let (Some(data), Some(mut pipe)) = (inv.stdin.clone(), child.stdin.take()) {
            // Not joined: a program may exit, or leave a descendant holding
            // the pipe, without reading its input.
            thread::spawn(move || {
                let _ = pipe.write_all(&data);
            });
        }
        let (tx, rx) = mpsc::channel();
        drain(child.stdout.take(), 0, tx.clone());
        drain(child.stderr.take(), 1, tx);
        let start = Instant::now();
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {}
                Err(e) => {
                    kill_tree(&mut child);
                    let _ = child.wait();
                    return Err(e);
                }
            }
            if start.elapsed() >= inv.timeout {
                timed_out = true;
                kill_tree(&mut child);
                break child.wait().ok();
            }
            thread::sleep(Duration::from_millis(5));
        };
        // A descendant that outlives the compiler keeps the output pipes
        // open; stop waiting for them at the deadline.
        let deadline = start + inv.timeout + DRAIN_GRACE;
        let mut outputs: [Option<Vec<u8>>; 2] = [None, None];
        let mut killed = false;
        while outputs.iter().any(Option::is_none) {
            let wait = if killed {
                DRAIN_GRACE
            } else {
                deadline.saturating_duration_since(Instant::now())
            };
            match rx.recv_timeout(wait) {
                Ok((i, buf)) => outputs[i] = Some(buf),
                Err(_) if !killed => {
                    timed_out = true;
                    kill_tree(&mut child);
                    killed = true;
                }
                Err(_) => break,
            }
        }
        let [stdout, stderr] = outputs;
        Ok(ProcessOutput {
            status: if timed_out {
                None
            } else {
                status.and_then(|s| s.code())
            },
            stdout: stdout.unwrap_or_default(),
            stderr: stderr.unwrap_or_default(),
            timed_out,
        })
    }
}

/// How long past its timeout an invocation's output pipes may stay open.
const DRAIN_GRACE: Duration = Duration::from_secs(2);

/// Output kept per stream; the rest is read and discarded.
const OUTPUT_LIMIT: u64 = 16 << 20;

fn drain<R: Read + Send + 'static>(
    pipe: Option<R>,
    index: usize,
    tx: mpsc::Sender<(usize, Vec<u8>)>,
) {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.by_ref().take(OUTPUT_LIMIT).read_to_end(&mut buf);
            let _ = io::copy(&mut pipe, &mut io::sink());
        }
        let _ = tx.send((index, buf));
    });
}

/// Kills the child and, where the OS allows, every process it started.
fn kill_tree(child: &mut Child) {
    let pid = child.id().to_string();
    #[cfg(unix)]
    let tree_kill = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .output();
    #[cfg(windows)]
    let tree_kill = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid])
        .output();
    #[cfg(not(any(unix, windows)))]
    let tree_kill: io::Result<()> = {
        let _ = pid;
        Ok(())
    };
    let _ = tree_kill;
    let _ = child.kill();
}

/// Finds every test under `suite`. Problems with individual tests (a missing
/// `// spec:` tag, a malformed directive) are returned as lint messages
/// rather than aborting discovery.
pub fn discover(suite: &Path) -> io::Result<(Vec<ConformanceTest>, Vec<String>)> {
    let mut tests = Vec::new();
    let mut lint = Vec::new();
    for category in sorted_entries(suite)? {
        if !category.is_dir() || is_hidden(&category) {
            continue;
        }
        let name = file_name(&category);
        collect(suite, &category, &name, &mut tests, &mut lint)?;
    }
    tests.sort_by(|a, b| a.id.cmp(&b.id));
    Ok((tests, lint))
}

fn collect(
    suite: &Path,
    dir: &Path,
    category: &str,
    tests: &mut Vec<ConformanceTest>,
    lint: &mut Vec<String>,
) -> io::Result<()> {
    for entry in sorted_entries(dir)? {
        if is_hidden(&entry) {
            continue;
        }
        if entry.is_dir() && !is_test_dir(&entry) {
            collect(suite, &entry, category, tests, lint)?;
        } else if entry.is_dir() || entry.extension().is_some_and(|e| e == "vow") {
            match parse_test(suite, &entry, category) {
                Ok(t) => tests.push(t),
                Err(problems) => lint.extend(problems),
            }
        }
    }
    Ok(())
}

fn parse_test(suite: &Path, path: &Path, category: &str) -> Result<ConformanceTest, Vec<String>> {
    let id = relative_id(suite, path);
    let is_dir = path.is_dir();
    let main_file = if is_dir {
        dir_main_file(path)
    } else {
        path.to_path_buf()
    };
    let mut problems = Vec::new();

    let read = |p: &Path, problems: &mut Vec<String>| match fs::read_to_string(p) {
        Ok(s) => s,
        Err(e) => {
            problems.push(format!("{id}: cannot read {}: {e}", p.display()));
            String::new()
        }
    };

    let main_src = read(&main_file, &mut problems);
    let mut sections = Vec::new();
    let mut exit = 0;
    let mut stderr = Vec::new();
    let mut args = Vec::new();
    let mut mode_test = false;
    let mut mode_check = false;
    let mut timeout = DEFAULT_TIMEOUT;
    for line in main_src.lines() {
        if let Some(v) = directive(line, "spec") {
            for s in v
                .split(|c: char| c == ',' || c.is_whitespace())
                .filter(|s| !s.is_empty())
            {
                if is_section_number(s) {
                    sections.push(s.to_string());
                } else {
                    problems.push(format!(
                        "{id}: `// spec: {v}` has a malformed section `{s}`"
                    ));
                }
            }
        }
        if let Some(v) = directive(line, "exit") {
            match v.parse() {
                Ok(n) => exit = n,
                Err(_) => problems.push(format!("{id}: `// exit: {v}` is not an integer")),
            }
        }
        if let Some(v) = directive(line, "stderr") {
            stderr.push(v.to_string());
        }
        if let Some(v) = directive(line, "args") {
            args.extend(v.split_whitespace().map(str::to_string));
        }
        if let Some(v) = directive(line, "mode") {
            match v {
                "test" => mode_test = true,
                "run" => mode_test = false,
                "check" => mode_check = true,
                _ => problems.push(format!(
                    "{id}: `// mode: {v}` must be `run`, `test` or `check`"
                )),
            }
        }
        if let Some(v) = directive(line, "timeout") {
            match v.parse::<u64>() {
                Ok(secs) if secs > 0 => timeout = Duration::from_secs(secs),
                _ => problems.push(format!(
                    "{id}: `// timeout: {v}` must be a positive number of seconds"
                )),
            }
        }
    }
    if sections.is_empty() {
        problems.push(format!("{id}: missing a `// spec: <section>` directive"));
    }

    let mut errors = Vec::new();
    let sources: Vec<PathBuf> = if is_dir {
        let mut v = Vec::new();
        if let Err(e) = vow_files(path, &mut v) {
            problems.push(format!("{id}: cannot list {}: {e}", path.display()));
        }
        v
    } else {
        vec![path.to_path_buf()]
    };
    for file in &sources {
        let src = if *file == main_file {
            main_src.clone()
        } else {
            read(file, &mut problems)
        };
        let rel = if is_dir {
            relative_id(path, file)
        } else {
            file_name(file)
        };
        for (i, line) in src.lines().enumerate() {
            for severity in ["error", "warning"] {
                if let Some(v) = directive(line, severity) {
                    match parse_expected(v, i as u32 + 1, &rel, severity) {
                        Ok(v) => errors.extend(v),
                        Err(e) => problems.push(format!("{id}: {e}")),
                    }
                }
            }
        }
    }
    errors.sort();

    let has_error = errors.iter().any(|e| e.severity == "error");
    let kind = if category == "fmt" {
        if !errors.is_empty() {
            problems.push(format!(
                "{id}: formatting tests cannot expect `// error:` diagnostics"
            ));
        }
        Kind::Fmt
    } else if category == "errors" && !has_error {
        // A warning alone does not make a test an error test.
        problems.push(format!(
            "{id}: tests under errors/ need at least one `// error: CODE` directive"
        ));
        Kind::Check
    } else if !errors.is_empty() || mode_check {
        Kind::Check
    } else if mode_test {
        Kind::Test
    } else {
        Kind::Run
    };

    if !problems.is_empty() {
        return Err(problems);
    }
    Ok(ConformanceTest {
        id,
        path: path.to_path_buf(),
        main_file,
        kind,
        sections,
        exit,
        stderr,
        errors,
        args,
        timeout,
    })
}

/// A directory is one test when it holds `main.vow`, or is a package
/// (`vow.toml`); it is a grouping directory otherwise.
fn is_test_dir(dir: &Path) -> bool {
    dir.join("main.vow").is_file() || dir.join("vow.toml").is_file()
}

/// The file holding a directory test's directives: `main.vow`, or a
/// package's `src/main.vow`.
fn dir_main_file(dir: &Path) -> PathBuf {
    let direct = dir.join("main.vow");
    if direct.is_file() {
        direct
    } else {
        dir.join("src").join("main.vow")
    }
}

fn directive<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let marker = format!("// {key}:");
    let at = line.find(&marker)?;
    Some(line[at + marker.len()..].trim())
}

fn vow_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in sorted_entries(dir)? {
        if entry.is_dir() {
            vow_files(&entry, out)?;
        } else if entry.extension().is_some_and(|e| e == "vow") {
            out.push(entry);
        }
    }
    Ok(())
}

fn sorted_entries(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let mut v: Vec<PathBuf> = fs::read_dir(dir)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    v.sort();
    Ok(v)
}

fn is_hidden(p: &Path) -> bool {
    file_name(p).starts_with('.')
}

fn file_name(p: &Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn relative_id(base: &Path, p: &Path) -> String {
    let rel = p.strip_prefix(base).unwrap_or(p);
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn is_section_number(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// `listed` covers `section` when they are equal or `listed` is a dotted
/// prefix of it: `4` covers `4.2.1`, `4.2` does not cover `4.20`.
pub fn section_covers(listed: &str, section: &str) -> bool {
    section == listed
        || section
            .strip_prefix(listed)
            .is_some_and(|rest| rest.starts_with('.'))
}

/// Reads every numbered heading in the specification's Markdown files:
/// `# 4. Expressions` yields `4`, `## 4.2 Operators` yields `4.2`.
pub fn spec_sections(spec_dir: &Path) -> io::Result<BTreeSet<String>> {
    let mut sections = BTreeSet::new();
    for file in sorted_entries(spec_dir)? {
        if file.extension().is_none_or(|e| e != "md") {
            continue;
        }
        let text = fs::read_to_string(&file)?;
        for line in text.lines() {
            let Some(rest) = line.strip_prefix('#') else {
                continue;
            };
            let rest = rest.trim_start_matches('#').trim_start();
            let number = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('.');
            if is_section_number(number) {
                sections.insert(number.to_string());
            }
        }
    }
    Ok(sections)
}

/// A chapter is a section number with no dot.
fn chapters(sections: &BTreeSet<String>) -> Vec<&str> {
    let mut v: Vec<&str> = sections
        .iter()
        .map(String::as_str)
        .filter(|s| !s.contains('.'))
        .collect();
    v.sort_by_key(|s| s.parse::<u32>().unwrap_or(u32::MAX));
    v
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetEntries {
    #[serde(default)]
    pub sections: Vec<String>,
    #[serde(default)]
    pub tests: Vec<String>,
}

/// `conformance/expected-fail.toml`: per target, the spec sections and test
/// ids that are not implemented yet.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectedFail {
    #[serde(default)]
    pub cranelift: TargetEntries,
    #[serde(default)]
    pub llvm: TargetEntries,
    #[serde(default)]
    pub interp: TargetEntries,
    #[serde(default)]
    pub check: TargetEntries,
    #[serde(default)]
    pub fmt: TargetEntries,
}

impl ExpectedFail {
    pub fn parse(text: &str) -> Result<ExpectedFail, String> {
        toml::from_str(text).map_err(|e| e.to_string())
    }

    pub fn load(path: &Path) -> Result<ExpectedFail, String> {
        match fs::read_to_string(path) {
            Ok(text) => ExpectedFail::parse(&text).map_err(|e| format!("{}: {e}", path.display())),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ExpectedFail::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn entries(&self, target: Target) -> &TargetEntries {
        match target {
            Target::Cranelift => &self.cranelift,
            Target::Llvm => &self.llvm,
            Target::Interp => &self.interp,
            Target::Check => &self.check,
            Target::Fmt => &self.fmt,
        }
    }

    /// Whether `test` is listed as failing on `target`, by id or by one of
    /// its sections.
    pub fn expects_failure(&self, test: &ConformanceTest, target: Target) -> bool {
        let e = self.entries(target);
        e.tests.contains(&test.id)
            || e.sections
                .iter()
                .any(|l| test.sections.iter().any(|s| section_covers(l, s)))
    }

    /// Entries that match nothing. A stale entry would silently excuse a
    /// future test, so it is an error.
    pub fn stale_entries(
        &self,
        tests: &[ConformanceTest],
        spec: Option<&BTreeSet<String>>,
    ) -> Vec<String> {
        let mut problems = Vec::new();
        for target in Target::ALL {
            let on_target: Vec<&ConformanceTest> = tests
                .iter()
                .filter(|t| t.targets().contains(&target))
                .collect();
            let e = self.entries(target);
            for id in &e.tests {
                if !on_target.iter().any(|t| t.id == *id) {
                    problems.push(format!(
                        "{EXPECTED_FAIL_FILE}: [{}] lists test `{id}`, which does not exist or does not run on this target",
                        target.name()
                    ));
                }
            }
            for listed in &e.sections {
                if !is_section_number(listed) {
                    problems.push(format!(
                        "{EXPECTED_FAIL_FILE}: [{}] section `{listed}` is malformed",
                        target.name()
                    ));
                    continue;
                }
                if let Some(spec) = spec {
                    if !spec.contains(listed) {
                        problems.push(format!(
                            "{EXPECTED_FAIL_FILE}: [{}] section `{listed}` is not in the specification",
                            target.name()
                        ));
                        continue;
                    }
                }
                if !on_target
                    .iter()
                    .any(|t| t.sections.iter().any(|s| section_covers(listed, s)))
                {
                    problems.push(format!(
                        "{EXPECTED_FAIL_FILE}: [{}] section `{listed}` matches no test on this target",
                        target.name()
                    ));
                }
            }
        }
        problems
    }
}

/// Checks the suite against the specification: every cited section exists,
/// and every chapter is cited by at least one test.
pub fn lint_against_spec(tests: &[ConformanceTest], spec: &BTreeSet<String>) -> Vec<String> {
    let mut problems = Vec::new();
    for t in tests {
        for s in &t.sections {
            if !spec.contains(s) {
                problems.push(format!(
                    "{}: `// spec: {s}` names a section that is not in the specification",
                    t.id
                ));
            }
        }
    }
    for chapter in chapters(spec) {
        if !tests
            .iter()
            .any(|t| t.sections.iter().any(|s| section_covers(chapter, s)))
        {
            problems.push(format!("spec chapter {chapter} has no conformance test"));
        }
    }
    problems
}

#[derive(Clone, Debug)]
pub struct Config {
    /// The suite directory, normally `conformance/`.
    pub suite: PathBuf,
    /// The specification directory, normally `spec/`. When set, cited
    /// sections and chapter coverage are linted.
    pub spec: Option<PathBuf>,
    /// Targets to run; empty means all.
    pub targets: Vec<Target>,
    /// Only run tests whose id contains this text.
    pub filter: Option<String>,
    /// Rewrite expected outputs from actual outputs.
    pub bless: bool,
    /// Parallel compiler invocations.
    pub jobs: usize,
    /// Report lint problems without running any test.
    pub lint_only: bool,
}

impl Config {
    pub fn new(suite: impl Into<PathBuf>) -> Config {
        Config {
            suite: suite.into(),
            spec: None,
            targets: Vec::new(),
            filter: None,
            bless: false,
            jobs: thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(1),
            lint_only: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    ExpectedFail,
    UnexpectedPass,
    UnexpectedFail,
}

impl Verdict {
    pub fn is_ok(self) -> bool {
        matches!(self, Verdict::Pass | Verdict::ExpectedFail)
    }
}

#[derive(Clone, Debug)]
pub struct TestResult {
    pub test: String,
    pub target: Target,
    pub sections: Vec<String>,
    pub outcome: Outcome,
    pub expected_fail: bool,
}

impl TestResult {
    pub fn verdict(&self) -> Verdict {
        match (&self.outcome, self.expected_fail) {
            (Outcome::Pass, false) => Verdict::Pass,
            (Outcome::Pass, true) => Verdict::UnexpectedPass,
            (Outcome::Fail(_), true) => Verdict::ExpectedFail,
            (Outcome::Fail(_), false) => Verdict::UnexpectedFail,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub lint: Vec<String>,
    pub results: Vec<TestResult>,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.lint.is_empty() && self.results.iter().all(|r| r.verdict().is_ok())
    }

    pub fn unexpected(&self) -> impl Iterator<Item = &TestResult> {
        self.results.iter().filter(|r| !r.verdict().is_ok())
    }

    /// Human-readable report: unexpected results first, then counts per spec
    /// chapter and target, then the verdict.
    pub fn render(&self) -> String {
        let mut s = String::new();
        for problem in &self.lint {
            let _ = writeln!(s, "lint: {problem}");
        }
        for r in self.unexpected() {
            let spec = r.sections.join(", ");
            match (&r.outcome, r.verdict()) {
                (Outcome::Fail(why), _) => {
                    let _ = writeln!(
                        s,
                        "FAIL {} [{}] (spec {spec})\n{}\n",
                        r.test,
                        r.target.name(),
                        indent(why)
                    );
                }
                (Outcome::Pass, _) => {
                    let _ = writeln!(
                        s,
                        "UNEXPECTED PASS {} [{}] (spec {spec}): it is listed in {EXPECTED_FAIL_FILE}; remove its entry\n",
                        r.test,
                        r.target.name()
                    );
                }
            }
        }
        let _ = writeln!(
            s,
            "{:<8} {:<10} {:>5} {:>6} {:>10}",
            "chapter", "target", "pass", "xfail", "unexpected"
        );
        for ((chapter, target), c) in self.counts() {
            let _ = writeln!(
                s,
                "{chapter:<8} {:<10} {:>5} {:>6} {:>10}",
                target.name(),
                c[0],
                c[1],
                c[2]
            );
        }
        let bad = self.unexpected().count();
        if self.ok() {
            let _ = writeln!(s, "conformance: ok ({} results)", self.results.len());
        } else {
            let _ = writeln!(
                s,
                "conformance: FAILED ({bad} unexpected result(s), {} lint problem(s))",
                self.lint.len()
            );
        }
        s
    }

    /// `[pass, expected-fail, unexpected]` per (chapter, target). A test that
    /// cites several chapters counts once in each.
    pub fn counts(&self) -> BTreeMap<(u32, Target), [usize; 3]> {
        let mut m: BTreeMap<(u32, Target), [usize; 3]> = BTreeMap::new();
        for r in &self.results {
            let chapters: BTreeSet<u32> = r
                .sections
                .iter()
                .filter_map(|s| s.split('.').next().and_then(|c| c.parse().ok()))
                .collect();
            for ch in chapters {
                let slot = m.entry((ch, r.target)).or_default();
                match r.verdict() {
                    Verdict::Pass => slot[0] += 1,
                    Verdict::ExpectedFail => slot[1] += 1,
                    Verdict::UnexpectedPass | Verdict::UnexpectedFail => slot[2] += 1,
                }
            }
        }
        m
    }

    pub fn to_json(&self) -> serde_json::Value {
        let results: Vec<serde_json::Value> = self
            .results
            .iter()
            .map(|r| {
                let (status, reason) = match &r.outcome {
                    Outcome::Pass => ("pass", None),
                    Outcome::Fail(why) => ("fail", Some(why.clone())),
                };
                let verdict = match r.verdict() {
                    Verdict::Pass => "pass",
                    Verdict::ExpectedFail => "expected-fail",
                    Verdict::UnexpectedPass => "unexpected-pass",
                    Verdict::UnexpectedFail => "unexpected-fail",
                };
                serde_json::json!({
                    "test": r.test,
                    "target": r.target.name(),
                    "sections": r.sections,
                    "status": status,
                    "verdict": verdict,
                    "reason": reason,
                })
            })
            .collect();
        serde_json::json!({ "schema": 1, "ok": self.ok(), "lint": self.lint, "results": results })
    }
}

fn indent(text: &str) -> String {
    text.lines()
        .map(|l| format!("    {l}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Discovers, lints and runs the suite.
pub fn run(cfg: &Config, compiler: &dyn Compiler) -> io::Result<Report> {
    let (mut tests, mut lint) = discover(&cfg.suite)?;
    let spec = match &cfg.spec {
        Some(dir) => Some(spec_sections(dir)?),
        None => None,
    };
    if let Some(spec) = &spec {
        lint.extend(lint_against_spec(&tests, spec));
    }
    let expected = match ExpectedFail::load(&cfg.suite.join(EXPECTED_FAIL_FILE)) {
        Ok(e) => e,
        Err(e) => {
            lint.push(e);
            ExpectedFail::default()
        }
    };
    lint.extend(expected.stale_entries(&tests, spec.as_ref()));
    if cfg.lint_only {
        return Ok(Report {
            lint,
            results: Vec::new(),
        });
    }

    if let Some(f) = &cfg.filter {
        tests.retain(|t| t.id.contains(f.as_str()));
    }
    let targets: Vec<Target> = if cfg.targets.is_empty() {
        Target::DEFAULT.to_vec()
    } else {
        cfg.targets.clone()
    };

    struct Job<'a> {
        test: &'a ConformanceTest,
        target: Target,
        expected_fail: bool,
        bless: bool,
    }
    let mut jobs = Vec::new();
    for test in &tests {
        // Bless from one target per test, the first selected one that is
        // expected to pass, so parallel jobs never race on the same file.
        let bless_target = cfg
            .bless
            .then(|| {
                test.targets()
                    .iter()
                    .copied()
                    .find(|t| targets.contains(t) && !expected.expects_failure(test, *t))
            })
            .flatten();
        for &target in test.targets() {
            if targets.contains(&target) {
                jobs.push(Job {
                    test,
                    target,
                    expected_fail: expected.expects_failure(test, target),
                    bless: bless_target == Some(target),
                });
            }
        }
    }

    // Blessing jobs run first, in their own wave, so the other target of
    // the same test compares against the rewritten expected output.
    let slots: Mutex<Vec<Option<TestResult>>> = Mutex::new(vec![None; jobs.len()]);
    for wave in [true, false] {
        let indices: Vec<usize> = (0..jobs.len()).filter(|&i| jobs[i].bless == wave).collect();
        let next = AtomicUsize::new(0);
        let workers = cfg.jobs.clamp(1, indices.len().max(1));
        thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    while let Some(&i) = indices.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let job = &jobs[i];
                        let outcome = run_one(job.test, job.target, job.bless, compiler);
                        let result = TestResult {
                            test: job.test.id.clone(),
                            target: job.target,
                            sections: job.test.sections.clone(),
                            outcome,
                            expected_fail: job.expected_fail,
                        };
                        slots.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(result);
                    }
                });
            }
        });
    }
    let results = slots
        .into_inner()
        .unwrap_or_else(|e| e.into_inner())
        .into_iter()
        .flatten()
        .collect();
    Ok(Report { lint, results })
}

fn run_one(
    test: &ConformanceTest,
    target: Target,
    bless: bool,
    compiler: &dyn Compiler,
) -> Outcome {
    // Unique per process and per invocation, so concurrent runs never share one.
    static NEXT_SCRATCH: AtomicUsize = AtomicUsize::new(0);
    let n = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
    let scratch = std::env::temp_dir().join(format!("vow-conformance-{}-{n}", std::process::id()));
    if let Err(e) = fs::create_dir_all(&scratch) {
        return Outcome::Fail(format!(
            "cannot create scratch directory {}: {e}",
            scratch.display()
        ));
    }
    let outcome = match evaluate(test, target, bless, compiler, &scratch) {
        Ok(()) => Outcome::Pass,
        Err(why) => Outcome::Fail(why),
    };
    let _ = fs::remove_dir_all(&scratch);
    outcome
}

fn evaluate(
    test: &ConformanceTest,
    target: Target,
    bless: bool,
    compiler: &dyn Compiler,
    cwd: &Path,
) -> Result<(), String> {
    let path = absolute(&test.path);
    let path_arg = path.to_string_lossy().into_owned();
    let invoke = |args: Vec<String>, stdin: Option<Vec<u8>>| -> Result<ProcessOutput, String> {
        let inv = Invocation {
            args,
            stdin,
            cwd: cwd.to_path_buf(),
            timeout: test.timeout,
        };
        let out = compiler
            .invoke(&inv)
            .map_err(|e| format!("could not start the compiler: {e}"))?;
        if out.timed_out {
            return Err(format!(
                "timed out after {}s\n{}",
                test.timeout.as_secs(),
                stderr_note(&out)
            ));
        }
        Ok(out)
    };

    match test.kind {
        Kind::Run | Kind::Test => {
            let backend = target.name().to_string();
            let cmd = if test.kind == Kind::Run {
                "run"
            } else {
                "test"
            };
            let mut args = vec![cmd.to_string(), "--backend".to_string(), backend];
            args.extend(test.args.iter().cloned());
            args.push(path_arg);
            let out = invoke(args, fs::read(test.in_path()).ok())?;
            check_output(test, &out, bless)
        }
        Kind::Check => {
            let mut args = vec!["check".to_string(), "--json".to_string()];
            args.extend(test.args.iter().cloned());
            args.push(path_arg);
            let out = invoke(args, None)?;
            check_diagnostics(test, &out)
        }
        Kind::Fmt => {
            let input = fs::read(&test.main_file).map_err(|e| format!("cannot read input: {e}"))?;
            let mut args = vec!["fmt".to_string(), "--print".to_string()];
            args.extend(test.args.iter().cloned());
            args.push("-".to_string());
            let out = invoke(args.clone(), Some(input))?;
            check_output(test, &out, bless)?;
            if out.status == Some(0) {
                let again = invoke(args, Some(out.stdout.clone()))?;
                let (first, second) = (normalize(&out.stdout), normalize(&again.stdout));
                if first != second {
                    return Err(format!(
                        "formatting is not idempotent: formatting the output again changed it\n{}",
                        diff(&first, &second)
                    ));
                }
            }
            Ok(())
        }
    }
}

fn check_output(test: &ConformanceTest, out: &ProcessOutput, bless: bool) -> Result<(), String> {
    let got = normalize(&out.stdout);
    let out_path = test.out_path();
    let mut want = fs::read(&out_path)
        .map(|b| normalize(&b))
        .unwrap_or_default();
    if bless && got != want && out.status == Some(test.exit) {
        fs::write(&out_path, got.as_bytes())
            .map_err(|e| format!("cannot bless {}: {e}", out_path.display()))?;
        want = got.clone();
    }
    if got != want {
        return Err(format!(
            "stdout differs\n{}\n{}",
            diff(&want, &got),
            stderr_note(out)
        ));
    }
    match out.status {
        Some(code) if code == test.exit => {}
        Some(code) => {
            return Err(format!(
                "exit code {code}, want {}\n{}",
                test.exit,
                stderr_note(out)
            ))
        }
        None => {
            return Err(format!(
                "terminated by a signal, want exit code {}\n{}",
                test.exit,
                stderr_note(out)
            ))
        }
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    for fragment in &test.stderr {
        if !stderr.contains(fragment.as_str()) {
            return Err(format!(
                "stderr does not contain `{fragment}`\n{}",
                stderr_note(out)
            ));
        }
    }
    Ok(())
}

/// The part of `vow check --json` output the runner reads (spec chapter 16).
#[derive(Deserialize)]
struct CheckOutput {
    diagnostics: Vec<Diagnostic>,
}

#[derive(Deserialize)]
struct Diagnostic {
    code: String,
    severity: String,
    primary: Location,
}

#[derive(Deserialize)]
struct Location {
    file: String,
    line: u32,
    column: u32,
    end_line: u32,
    end_column: u32,
}

fn check_diagnostics(test: &ConformanceTest, out: &ProcessOutput) -> Result<(), String> {
    let parsed: CheckOutput = serde_json::from_slice(&out.stdout).map_err(|e| {
        format!(
            "`vow check --json` did not print a diagnostics document: {e}\n{}",
            stderr_note(out)
        )
    })?;
    // Warnings are compared only in tests that expect one.
    let warnings = test.errors.iter().any(|e| e.severity == "warning");
    let mut got: Vec<&Diagnostic> = parsed
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error" || (warnings && d.severity == "warning"))
        .collect();
    let mut missing = Vec::new();
    for want in &test.errors {
        let found = got.iter().position(|d| {
            d.code == want.code
                && d.severity == want.severity
                && d.primary.line == want.line
                && d.primary.column == want.column
                && d.primary.end_line == want.end_line
                && d.primary.end_column == want.end_column
                && path_matches(&d.primary.file, &want.file)
        });
        match found {
            Some(i) => {
                got.remove(i);
            }
            None => missing.push(want.describe()),
        }
    }
    if missing.is_empty() && got.is_empty() {
        return Ok(());
    }
    let mut msg = String::new();
    for m in &missing {
        let _ = writeln!(msg, "expected {m}, not reported");
    }
    for d in &got {
        let p = &d.primary;
        let _ = writeln!(
            msg,
            "unexpected {} {} on {}",
            d.severity,
            d.code,
            span_text(&p.file, p.line, p.column, p.end_line, p.end_column)
        );
    }
    Err(msg.trim_end().to_string())
}

/// Whether a diagnostic's file path names the expected test file. The
/// compiler may print the path absolute or relative; compare the tail.
fn path_matches(reported: &str, expected: &str) -> bool {
    let reported = reported.replace('\\', "/");
    reported == expected || reported.ends_with(&format!("/{expected}"))
}

fn absolute(p: &Path) -> PathBuf {
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|d| d.join(p))
            .unwrap_or_else(|_| p.to_path_buf())
    }
}

fn normalize(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn stderr_note(out: &ProcessOutput) -> String {
    let stderr = normalize(&out.stderr);
    let stderr = stderr.trim_end();
    if stderr.is_empty() {
        "(stderr empty)".to_string()
    } else {
        format!("--- stderr\n{}", truncate_lines(stderr, 40))
    }
}

/// A short diff: where the texts first differ, then both in full (capped).
fn diff(want: &str, got: &str) -> String {
    let first = want
        .lines()
        .zip(got.lines())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| want.lines().count().min(got.lines().count()));
    format!(
        "first difference at line {}\n--- want\n{}\n--- got\n{}",
        first + 1,
        truncate_lines(want, 40),
        truncate_lines(got, 40)
    )
}

fn truncate_lines(text: &str, max: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= max {
        text.to_string()
    } else {
        format!(
            "{}\n... ({} more lines)",
            lines[..max].join("\n"),
            lines.len() - max
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn section_prefixes_respect_dots() {
        assert!(section_covers("4", "4"));
        assert!(section_covers("4", "4.2.1"));
        assert!(section_covers("4.2", "4.2.1"));
        assert!(!section_covers("4.2", "4.20"));
        assert!(!section_covers("4", "14.1"));
    }

    #[test]
    fn directives_are_found_after_code() {
        assert_eq!(
            directive("    x = 2 // error: E0601", "error"),
            Some("E0601")
        );
        assert_eq!(directive("// spec: 4.2, 5.1", "spec"), Some("4.2, 5.1"));
        assert_eq!(directive("let s = \"no directive\"", "spec"), None);
    }

    #[test]
    fn expected_diagnostics_need_full_spans() {
        let e = parse_expected("E0601 @5-6, E0603 @2-4:1", 3, "a.vow", "error").unwrap();
        assert_eq!((e[0].column, e[0].end_line, e[0].end_column), (5, 3, 6));
        assert_eq!((e[1].column, e[1].end_line, e[1].end_column), (2, 4, 1));
        assert!(parse_expected("E0601", 3, "a.vow", "error").is_err());
        assert!(parse_expected("E0601 @x-2", 3, "a.vow", "error").is_err());
    }

    #[test]
    fn section_numbers_are_dotted_digits() {
        assert!(is_section_number("13"));
        assert!(is_section_number("13.2.4"));
        assert!(!is_section_number("13."));
        assert!(!is_section_number("1a"));
        assert!(!is_section_number(""));
    }

    #[test]
    fn diagnostic_paths_match_by_tail() {
        assert!(path_matches("/tmp/suite/errors/a.vow", "a.vow"));
        assert!(path_matches(
            "C:\\suite\\modules\\cycle\\util\\b.vow",
            "util/b.vow"
        ));
        assert!(!path_matches("/tmp/suite/errors/ba.vow", "a.vow"));
    }
}
