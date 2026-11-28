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
    /// `// command:`: run another `vow` command (`add`, `api`, `release`)
    /// inside a scratch copy of the test, and compare exit code, output
    /// fragments and the files it must leave alone.
    Command,
}

impl Kind {
    pub fn targets(self) -> &'static [Target] {
        match self {
            Kind::Run | Kind::Test => &[Target::Cranelift, Target::Llvm, Target::Interp],
            Kind::Check | Kind::Command => &[Target::Check],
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
    /// `// message:` fragments: each must appear in the message, a note or
    /// a fix of some diagnostic a check test reports.
    pub messages: Vec<String>,
    /// `// command:`: the arguments of the `vow` command a command test runs.
    pub command: Vec<String>,
    /// `// stdout:` fragments a command test's standard output must contain.
    pub stdout: Vec<String>,
    /// `// unchanged:` files a command test must not modify.
    pub unchanged: Vec<String>,
    /// `// contains: FILE TEXT`: after a command test, `FILE` holds `TEXT`.
    pub contains: Vec<(String, String)>,
    /// `// previous-release: TAG DIR`: before the command runs, the scratch
    /// copy becomes a git repository whose commit tagged `TAG` holds the
    /// contents of `DIR`, followed by a commit of the rest of the test.
    pub previous_release: Option<(String, String)>,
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
    let mut messages = Vec::new();
    let mut command = Vec::new();
    let mut stdout_frags = Vec::new();
    let mut unchanged = Vec::new();
    let mut contains = Vec::new();
    let mut previous_release = None;
    let mut exit_given = false;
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
                Ok(n) => {
                    exit = n;
                    exit_given = true;
                }
                Err(_) => problems.push(format!("{id}: `// exit: {v}` is not an integer")),
            }
        }
        if let Some(v) = directive(line, "stderr") {
            stderr.push(v.to_string());
        }
        if let Some(v) = directive(line, "message") {
            messages.push(v.to_string());
        }
        if let Some(v) = directive(line, "command") {
            command = v.split_whitespace().map(str::to_string).collect();
        }
        if let Some(v) = directive(line, "stdout") {
            stdout_frags.push(v.to_string());
        }
        if let Some(v) = directive(line, "unchanged") {
            unchanged.push(v.to_string());
        }
        if let Some(v) = directive(line, "contains") {
            match v.split_once(char::is_whitespace) {
                Some((f, t)) if !t.trim().is_empty() => {
                    contains.push((f.to_string(), t.trim().to_string()))
                }
                _ => problems.push(format!(
                    "{id}: `// contains: {v}` must be a file and a text"
                )),
            }
        }
        if let Some(v) = directive(line, "previous-release") {
            match v.split_whitespace().collect::<Vec<_>>()[..] {
                [tag, dir] => previous_release = Some((tag.to_string(), dir.to_string())),
                _ => problems.push(format!(
                    "{id}: `// previous-release: {v}` must be a tag and a directory"
                )),
            }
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
        let toml = file.extension().is_some_and(|e| e == "toml");
        for (i, line) in src.lines().enumerate() {
            for severity in ["error", "warning"] {
                let found = if toml {
                    toml_directive(line, severity)
                } else {
                    directive(line, severity)
                };
                if let Some(v) = found {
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
    } else if !command.is_empty() {
        if !errors.is_empty() || mode_check || mode_test {
            problems.push(format!(
                "{id}: a `// command:` test cannot also expect diagnostics or use `// mode:`"
            ));
        }
        if !is_dir {
            problems.push(format!(
                "{id}: a `// command:` test must be a directory, which the command runs in"
            ));
        }
        Kind::Command
    } else if !errors.is_empty() || mode_check {
        Kind::Check
    } else if mode_test {
        Kind::Test
    } else {
        Kind::Run
    };

    match kind {
        Kind::Check => {
            // `vow check` has fixed exit codes (16.6) and no program output,
            // so these directives would be silently ignored.
            if exit_given || !stderr.is_empty() {
                problems.push(format!(
                    "{id}: diagnostics tests cannot use `// exit:` or `// stderr:`; use `// message:` for diagnostic text"
                ));
            }
        }
        Kind::Run | Kind::Test | Kind::Command => {
            if !messages.is_empty() {
                problems.push(format!(
                    "{id}: `// message:` applies only to diagnostics tests; use `// stderr:`"
                ));
            }
            // A panic's message is part of the program's behavior (10.5).
            if exit == 101 && stderr.is_empty() {
                problems.push(format!(
                    "{id}: a test that expects exit code 101 needs a `// stderr:` directive naming the panic"
                ));
            }
        }
        Kind::Fmt => {}
    }
    if kind != Kind::Command
        && (!stdout_frags.is_empty()
            || !unchanged.is_empty()
            || !contains.is_empty()
            || previous_release.is_some())
    {
        problems.push(format!(
            "{id}: `// stdout:`, `// unchanged:`, `// contains:` and `// previous-release:` apply only to `// command:` tests"
        ));
    }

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
        messages,
        command,
        stdout: stdout_frags,
        unchanged,
        contains,
        previous_release,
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

/// A directive in a TOML comment: `# error: E0806 @1-5`.
fn toml_directive<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let marker = format!("# {key}:");
    let at = line.find(&marker)?;
    Some(line[at + marker.len()..].trim())
}

/// The `.vow` sources and `vow.toml` manifests under `dir`, which may hold
/// expected diagnostics.
fn vow_files(dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in sorted_entries(dir)? {
        if entry.is_dir() {
            vow_files(&entry, out)?;
        } else if entry.extension().is_some_and(|e| e == "vow") || file_name(&entry) == "vow.toml" {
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
            let out = invoke(args.clone(), None)?;
            let parsed = check_diagnostics(test, &out)?;
            check_safe_fixes(test, &parsed, cwd, |path| {
                let mut a = args.clone();
                a.pop();
                a.push(path);
                invoke(a, None)
            })
        }
        Kind::Command => run_command(test, compiler, cwd),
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

/// Runs a `// command:` test in a scratch copy of its directory.
fn run_command(
    test: &ConformanceTest,
    compiler: &dyn Compiler,
    scratch: &Path,
) -> Result<(), String> {
    let work = scratch.join("work");
    copy_dir(&test.path, &work).map_err(|e| format!("cannot copy the test: {e}"))?;
    if let Some((tag, dir)) = &test.previous_release {
        previous_release(&work, tag, dir)?;
    }
    let inv = Invocation {
        args: test.command.clone(),
        stdin: fs::read(test.in_path()).ok(),
        cwd: work.clone(),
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
    if out.status != Some(test.exit) {
        return Err(format!(
            "`vow {}` exited with {}, want {}\n--- stdout\n{}\n{}",
            test.command.join(" "),
            out.status.map_or("a signal".to_string(), |c| c.to_string()),
            test.exit,
            truncate_lines(&normalize(&out.stdout), 40),
            stderr_note(&out)
        ));
    }
    let stdout = normalize(&out.stdout);
    if let Ok(want) = fs::read(test.out_path()) {
        let want = normalize(&want);
        if want != stdout {
            return Err(format!("stdout differs\n{}", diff(&want, &stdout)));
        }
    }
    for f in &test.stdout {
        if !stdout.contains(f.as_str()) {
            return Err(format!(
                "stdout does not contain `{f}`\n--- stdout\n{}",
                truncate_lines(&stdout, 40)
            ));
        }
    }
    let stderr = normalize(&out.stderr);
    for f in &test.stderr {
        if !stderr.contains(f.as_str()) {
            return Err(format!(
                "stderr does not contain `{f}`\n{}",
                stderr_note(&out)
            ));
        }
    }
    for f in &test.unchanged {
        let before = fs::read(test.path.join(f)).map_err(|e| format!("cannot read `{f}`: {e}"))?;
        let Ok(after) = fs::read(work.join(f)) else {
            return Err(format!(
                "`vow {}` deleted `{f}`, which it must leave alone",
                test.command.join(" ")
            ));
        };
        if before != after {
            return Err(format!(
                "`vow {}` changed `{f}`, which it must leave alone",
                test.command.join(" ")
            ));
        }
    }
    for (f, text) in &test.contains {
        let got = fs::read_to_string(work.join(f)).unwrap_or_default();
        if !got.contains(text.as_str()) {
            return Err(format!(
                "after `vow {}`, `{f}` does not contain `{text}`\n--- {f}\n{}",
                test.command.join(" "),
                truncate_lines(&got, 40)
            ));
        }
    }
    Ok(())
}

/// Turns `work` into a git repository whose commit tagged `tag` holds the
/// contents of `work/dir`, followed by a commit of the test's own files.
fn previous_release(work: &Path, tag: &str, dir: &str) -> Result<(), String> {
    let git = |args: &[&str]| -> Result<(), String> {
        let out = Command::new("git")
            .args([
                "-c",
                "user.name=conformance",
                "-c",
                "user.email=conformance@invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
            ])
            .args(args)
            .current_dir(work)
            .output()
            .map_err(|e| format!("cannot run git: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            Err(format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr)
            ))
        }
    };
    let held = work.with_extension("current");
    fs::rename(work, &held).map_err(|e| format!("cannot set up the release history: {e}"))?;
    copy_dir(&held.join(dir), work).map_err(|e| format!("cannot copy `{dir}`: {e}"))?;
    git(&["init", "-q"])?;
    git(&["add", "-A"])?;
    git(&["commit", "-q", "-m", "previous release"])?;
    git(&["tag", tag])?;
    for entry in fs::read_dir(work).map_err(|e| e.to_string())?.flatten() {
        if entry.file_name() == ".git" {
            continue;
        }
        let p = entry.path();
        let r = if p.is_dir() {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
        r.map_err(|e| format!("cannot set up the release history: {e}"))?;
    }
    fs::remove_dir_all(held.join(dir)).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(&held).map_err(|e| e.to_string())?.flatten() {
        let dest = work.join(entry.file_name());
        let r = if entry.path().is_dir() {
            copy_dir(&entry.path(), &dest)
        } else {
            fs::copy(entry.path(), &dest).map(|_| ())
        };
        r.map_err(|e| format!("cannot set up the release history: {e}"))?;
    }
    let _ = fs::remove_dir_all(&held);
    git(&["add", "-A"])?;
    git(&["commit", "-q", "-m", "current"])?;
    Ok(())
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
    #[serde(default)]
    errors: Option<usize>,
    #[serde(default)]
    warnings: Option<usize>,
    #[serde(default)]
    truncated: bool,
}

#[derive(Deserialize)]
struct Diagnostic {
    code: String,
    severity: String,
    #[serde(default)]
    message: String,
    primary: Location,
    #[serde(default)]
    notes: Vec<String>,
    #[serde(default)]
    fixes: Vec<FixPlan>,
}

#[derive(Deserialize)]
struct Location {
    file: String,
    line: u32,
    column: u32,
    end_line: u32,
    end_column: u32,
}

/// One fix of a diagnostic (16.7).
#[derive(Deserialize)]
struct FixPlan {
    #[serde(default)]
    message: String,
    safety: String,
    edits: Vec<FixEdit>,
}

#[derive(Deserialize, Clone)]
struct FixEdit {
    file: String,
    start_byte: usize,
    end_byte: usize,
    text: String,
}

/// Whether a test reports only what its directives list, warnings included.
/// A test that expects no error is a program the checker must accept, and
/// accepting it with a warning it does not list is a failure too.
fn compares_warnings(test: &ConformanceTest) -> bool {
    test.errors.iter().any(|e| e.severity == "warning")
        || !test.errors.iter().any(|e| e.severity == "error")
}

fn check_diagnostics(test: &ConformanceTest, out: &ProcessOutput) -> Result<CheckOutput, String> {
    if out.status == Some(3) {
        return Err(format!(
            "the compiler failed internally (exit code 3)\n{}",
            stderr_note(out)
        ));
    }
    let parsed: CheckOutput = serde_json::from_slice(&out.stdout).map_err(|e| {
        format!(
            "`vow check --json` did not print a diagnostics document: {e}\n{}",
            stderr_note(out)
        )
    })?;
    let mut problems = Vec::new();
    let n_errors = parsed
        .diagnostics
        .iter()
        .filter(|d| d.severity == "error")
        .count();
    let n_warnings = parsed
        .diagnostics
        .iter()
        .filter(|d| d.severity == "warning")
        .count();
    // 16.6: 1 when the program has errors, 0 otherwise.
    // A truncated list still counts every error (16.5).
    let want_status = if parsed.errors.unwrap_or(n_errors) > 0 {
        1
    } else {
        0
    };
    if out.status != Some(want_status) {
        problems.push(format!(
            "`vow check` exited with {}, want {want_status} for {n_errors} error(s)",
            out.status.map_or("a signal".to_string(), |c| c.to_string())
        ));
    }
    // 16.5: the counts cover every diagnostic found.
    if parsed.errors.is_none() || parsed.warnings.is_none() {
        problems.push("the document has no `errors` and `warnings` counts (16.5)".to_string());
    }
    let counts_differ = parsed.errors.is_some_and(|n| n != n_errors)
        || parsed.warnings.is_some_and(|n| n != n_warnings);
    if !parsed.truncated && counts_differ {
        problems.push(format!(
            "the document counts {:?} errors and {:?} warnings but lists {n_errors} and {n_warnings}",
            parsed.errors, parsed.warnings
        ));
    }
    for d in &parsed.diagnostics {
        let p = &d.primary;
        let at = span_text(&p.file, p.line, p.column, p.end_line, p.end_column);
        // 16.1: a message is one sentence starting lowercase.
        match d.message.chars().next() {
            None => problems.push(format!("{} on {at} has an empty message", d.code)),
            Some(c) if c.is_uppercase() => problems.push(format!(
                "{} on {at}: the message `{}` must start lowercase",
                d.code, d.message
            )),
            _ => {}
        }
        for f in &d.fixes {
            if f.safety != "safe" && f.safety != "suggestion" {
                problems.push(format!(
                    "{} on {at}: fix `{}` has safety `{}`, want `safe` or `suggestion`",
                    d.code, f.message, f.safety
                ));
            }
            if f.message.is_empty() {
                problems.push(format!("{} on {at}: a fix has no message", d.code));
            }
            let mut spans: Vec<(&str, usize, usize)> = Vec::new();
            for e in &f.edits {
                if e.end_byte < e.start_byte {
                    problems.push(format!(
                        "{} on {at}: fix `{}` has an edit that ends before it starts",
                        d.code, f.message
                    ));
                }
                if spans.iter().any(|(file, s, t)| {
                    // Two edits at one point, such as an insertion and a
                    // replacement, have no defined order either.
                    *file == e.file
                        && ((e.start_byte < *t && *s < e.end_byte) || e.start_byte == *s)
                }) {
                    problems.push(format!(
                        "{} on {at}: fix `{}` has overlapping edits (16.7)",
                        d.code, f.message
                    ));
                }
                spans.push((&e.file, e.start_byte, e.end_byte));
            }
        }
    }
    for m in &test.messages {
        let m = m.as_str();
        if !parsed.diagnostics.iter().any(|d| {
            d.message.contains(m)
                || d.notes.iter().any(|n| n.contains(m))
                || d.fixes.iter().any(|f| f.message.contains(m))
        }) {
            problems.push(format!("no diagnostic message, note or fix contains `{m}`"));
        }
    }

    let warnings = compares_warnings(test);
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
    if missing.is_empty() && got.is_empty() && problems.is_empty() {
        return Ok(parsed);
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
    for p in &problems {
        let _ = writeln!(msg, "{p}");
    }
    Err(msg.trim_end().to_string())
}

/// 16.7: applying every safe fix to the test and checking again must make
/// each fixed error go away and introduce no new error. The test is copied
/// into the scratch directory, the safe edits applied there, and the copy
/// checked with `recheck`.
fn check_safe_fixes(
    test: &ConformanceTest,
    parsed: &CheckOutput,
    scratch: &Path,
    recheck: impl Fn(String) -> Result<ProcessOutput, String>,
) -> Result<(), String> {
    // Edits per file, and how many errors of each code a safe fix removes.
    let mut edits: BTreeMap<String, Vec<FixEdit>> = BTreeMap::new();
    let mut fixed: BTreeMap<&str, usize> = BTreeMap::new();
    let mut any = false;
    for d in &parsed.diagnostics {
        let Some(f) = d.fixes.iter().find(|f| f.safety == "safe") else {
            continue;
        };
        let clash = f.edits.iter().any(|e| {
            edits.get(&e.file).is_some_and(|v| {
                v.iter().any(|o| {
                    e.start_byte < o.end_byte.max(o.start_byte + 1)
                        && o.start_byte < e.end_byte.max(e.start_byte + 1)
                })
            })
        });
        if clash {
            continue;
        }
        for e in &f.edits {
            edits.entry(e.file.clone()).or_default().push(e.clone());
        }
        if d.severity == "error" {
            *fixed.entry(d.code.as_str()).or_default() += 1;
        }
        any = true;
    }
    if !any {
        return Ok(());
    }
    let copy = scratch.join("fixed");
    let root = if test.path.is_dir() {
        copy_dir(&test.path, &copy)
            .map_err(|e| format!("cannot copy the test to apply its fixes: {e}"))?;
        copy.clone()
    } else {
        fs::create_dir_all(&copy).map_err(|e| format!("cannot create {}: {e}", copy.display()))?;
        let dest = copy.join(file_name(&test.path));
        fs::copy(&test.path, &dest)
            .map_err(|e| format!("cannot copy the test to apply its fixes: {e}"))?;
        dest
    };
    for (file, mut es) in edits {
        let target = resolve_in_copy(&copy, &file)
            .ok_or_else(|| format!("a safe fix edits `{file}`, which is not part of the test"))?;
        let mut text =
            fs::read(&target).map_err(|e| format!("cannot read {}: {e}", target.display()))?;
        es.sort_by_key(|e| std::cmp::Reverse(e.start_byte));
        for e in es {
            if e.end_byte > text.len() || e.start_byte > e.end_byte {
                return Err(format!(
                    "a safe fix edits bytes {}..{} of `{file}`, outside the file",
                    e.start_byte, e.end_byte
                ));
            }
            text.splice(e.start_byte..e.end_byte, e.text.bytes());
        }
        fs::write(&target, text).map_err(|e| format!("cannot write {}: {e}", target.display()))?;
    }
    let out = recheck(root.to_string_lossy().into_owned())?;
    let again: CheckOutput = serde_json::from_slice(&out.stdout).map_err(|e| {
        format!("after applying the safe fixes, `vow check --json` did not print a diagnostics document: {e}\n{}", stderr_note(&out))
    })?;
    let count = |doc: &CheckOutput| {
        let mut m: BTreeMap<String, usize> = BTreeMap::new();
        for d in doc.diagnostics.iter().filter(|d| d.severity == "error") {
            *m.entry(d.code.clone()).or_default() += 1;
        }
        m
    };
    let (before, after) = (count(parsed), count(&again));
    let mut msg = String::new();
    for (code, n) in &after {
        let allowed = before
            .get(code)
            .copied()
            .unwrap_or(0)
            .saturating_sub(fixed.get(code.as_str()).copied().unwrap_or(0));
        if *n > allowed {
            let _ = writeln!(
                msg,
                "after applying every safe fix, {n} {code} error(s) remain where at most {allowed} may (16.7)"
            );
        }
    }
    if msg.is_empty() {
        Ok(())
    } else {
        Err(msg.trim_end().to_string())
    }
}

fn copy_dir(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let dest = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else {
            fs::copy(entry.path(), dest)?;
        }
    }
    Ok(())
}

/// The file in the copied test that an edit's `file` names: the path as
/// given relative to the copy, or the copied file whose path ends with it.
fn resolve_in_copy(copy: &Path, file: &str) -> Option<PathBuf> {
    let direct = copy.join(file);
    if direct.is_file() {
        return Some(direct);
    }
    let mut all = Vec::new();
    files_under(copy, &mut all);
    let file = file.replace('\\', "/");
    // The longest matching suffix: `kit/vow.toml` rather than `vow.toml`.
    all.into_iter()
        .filter(|p| {
            let s = p.to_string_lossy().replace('\\', "/");
            file.ends_with(&format!("/{}", relative_id(copy, p)))
                || s.ends_with(&format!("/{file}"))
        })
        .max_by_key(|p| relative_id(copy, p).len())
}

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                files_under(&p, out);
            } else {
                out.push(p);
            }
        }
    }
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

    fn check_test(errors: Vec<ExpectedError>) -> ConformanceTest {
        ConformanceTest {
            id: "t.vow".into(),
            path: PathBuf::from("t.vow"),
            main_file: PathBuf::from("t.vow"),
            kind: Kind::Check,
            sections: vec!["1".into()],
            exit: 0,
            stderr: Vec::new(),
            messages: Vec::new(),
            command: Vec::new(),
            stdout: Vec::new(),
            unchanged: Vec::new(),
            contains: Vec::new(),
            previous_release: None,
            errors,
            args: Vec::new(),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    fn output(status: i32, json: &str) -> ProcessOutput {
        ProcessOutput {
            status: Some(status),
            stdout: json.as_bytes().to_vec(),
            stderr: Vec::new(),
            timed_out: false,
        }
    }

    const WARNING_DOC: &str = r#"{"diagnostics":[{"code":"W0001","severity":"warning","message":"`a` is never read","primary":{"file":"t.vow","line":1,"column":1,"end_line":1,"end_column":2},"fixes":[]}],"errors":0,"warnings":1,"truncated":false}"#;

    #[test]
    fn accepted_programs_fail_on_unlisted_warnings() {
        let t = check_test(Vec::new());
        assert!(check_diagnostics(&t, &output(0, WARNING_DOC)).is_err());
        let e = parse_expected("E0301 @1-2", 1, "t.vow", "error").unwrap();
        assert!(check_diagnostics(&check_test(e), &output(0, WARNING_DOC)).is_err());
    }

    #[test]
    fn check_exit_status_and_messages_are_checked() {
        let t = check_test(Vec::new());
        assert!(check_diagnostics(
            &t,
            &output(0, r#"{"diagnostics":[],"errors":0,"warnings":0}"#)
        )
        .is_ok());
        assert!(check_diagnostics(
            &t,
            &output(1, r#"{"diagnostics":[],"errors":0,"warnings":0}"#)
        )
        .is_err());
        assert!(check_diagnostics(&t, &output(3, r#"{"diagnostics":[]}"#)).is_err());
        let e = parse_expected("E0301 @1-2", 1, "t.vow", "error").unwrap();
        let doc = r#"{"diagnostics":[{"code":"E0301","severity":"error","message":"Expected","primary":{"file":"t.vow","line":1,"column":1,"end_line":1,"end_column":2}}],"errors":1,"warnings":0}"#;
        let err = check_diagnostics(&check_test(e.clone()), &output(1, doc))
            .err()
            .unwrap();
        assert!(err.contains("start lowercase"), "{err}");
        let mut t = check_test(e);
        t.messages.push("named fix".into());
        let doc = doc.replace("Expected", "expected");
        assert!(check_diagnostics(&t, &output(1, &doc))
            .err()
            .unwrap()
            .contains("named fix"));
        let noted = doc.replace(
            r#""primary""#,
            r#""notes":["a named fix applies"],"primary""#,
        );
        assert!(check_diagnostics(&t, &output(1, &noted)).is_ok());
        let fixed = doc.replace(
            r#""primary""#,
            r#""fixes":[{"message":"write the named fix","safety":"suggestion","edits":[]}],"primary""#,
        );
        assert!(check_diagnostics(&t, &output(1, &fixed)).is_ok());
        // 16.5: a document without its counts is malformed.
        let uncounted = fixed.replace(r#","errors":1,"warnings":0"#, "");
        assert!(check_diagnostics(&t, &output(1, &uncounted))
            .err()
            .unwrap()
            .contains("counts"));
        // Two edits at one point overlap.
        let twice = doc.replace(
            r#""primary""#,
            r#""fixes":[{"message":"m","safety":"suggestion","edits":[{"file":"t.vow","start_byte":3,"end_byte":3,"text":"a"},{"file":"t.vow","start_byte":3,"end_byte":5,"text":"b"}]}],"primary""#,
        );
        assert!(check_diagnostics(&t, &output(1, &twice))
            .err()
            .unwrap()
            .contains("overlapping"));
    }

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
    fn manifest_directives_are_toml_comments() {
        assert_eq!(
            toml_directive("name = \"X\" # error: E0806 @8-11", "error"),
            Some("E0806 @8-11")
        );
        assert_eq!(toml_directive("# warning: W0001 @1-2", "error"), None);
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
