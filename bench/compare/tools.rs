//! The compilers and their command lines.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::compare::process::answer;
use crate::compare::{Gap, Language, Tool};

/// Every compiler, in the order of the tables, with the rok at `rok_path` if there is one.
pub(crate) fn all(rok_path: Option<&Path>) -> Result<Vec<Tool>, String> {
    // Not the `rustc` that rustup puts in the path: that one first works out which toolchain to start.
    let sysroot = answer(&["rustc", "--print", "sysroot"]).ok_or("no rustc")?;
    let version = answer(&[&format!("{sysroot}/bin/rustc"), "--version"]).ok_or("no rustc")?;
    let host = answer(&["rustc", "--print", "host-tuple"]).ok_or("no rustc")?;
    let target = format!("lib/rustlib/{host}");
    let rustc = |name: &str, flags: &[&str], incremental, missing| {
        let base = ["<sysroot>/bin/rustc", "{src}", "-o", "{out}"];
        Tool {
            name: format!("rustc {name}"),
            version: version.clone(),
            language: Language::Rust,
            compile: base.iter().chain(flags).map(|&a| a.to_owned()).collect(),
            env: vec![],
            incremental,
            missing,
            hidden: vec![("<sysroot>", sysroot.clone())],
        }
    };
    let lld_folder = format!("-Clink-arg=-B<sysroot>/{target}/bin/gcc-ld");
    let lld = [lld_folder.as_str(), "-Clink-arg=-fuse-ld=lld", "-Cincremental={cache}"];
    let has = |path: &str| Path::new(&sysroot).join(path).exists();
    let no_lld = (!has(&format!("{target}/bin/gcc-ld"))).then_some(Gap::NotInstalled);
    // rustup's component `rustc-codegen-cranelift`, which exists for nightly toolchains only.
    let no_cranelift = no_lld.clone().or((!has(&format!("{target}/codegen-backends"))).then_some(Gap::NotInstalled));

    let mut tools = vec![
        rustc("-O0", &["-Copt-level=0"], false, None),
        rustc("-O3", &["-Copt-level=3"], false, None),
        rustc("-O0 incremental, LLD", &[&["-Copt-level=0"], &lld[..]].concat(), true, no_lld),
        rustc("-O0 incremental, LLD, Cranelift", &[&["-Zcodegen-backend=cranelift"], &lld[..]].concat(), true, no_cranelift),
    ];
    tools.extend(rok(rok_path)?);
    Ok(tools)
}

/// rok, from `path` or as cargo built it. Where `rok build` works, a program it can't compile is a failure and not a gap.
fn rok(path: Option<&Path>) -> Result<[Tool; 2], String> {
    let rok = path.map_or_else(|| env!("CARGO_BIN_EXE_rok").to_owned(), |p| p.display().to_string());
    let mut version = answer(&[&rok, "--version"]).ok_or_else(|| format!("{rok} is no rok"))?;
    if path.is_some() {
        version.push_str(", given with --rok");
    }
    let no_back_end = (!builds(&rok)?).then_some(Gap::NotYet("no back end for this system"));
    let release = answer(&[&rok, "help", "build"]).is_some_and(|help| help.split_whitespace().any(|word| word == "--release"));
    let no_release = no_back_end.clone().or((!release).then_some(Gap::NotYet("no release build")));
    let tool = |name: &str, options: &[&str], missing| Tool {
        name: name.to_owned(),
        version: version.clone(),
        language: Language::Rok,
        compile: [&["<rok>", "build", "{src}", "-o", "{out}"], options].concat().into_iter().map(str::to_owned).collect(),
        // docs/cache.md. No command uses it yet, and without it the user's own would make a cold build warm, once one does.
        env: vec![("ROK_CACHE", "{cache}")],
        // Without a cache an edit costs a whole build, and that is what its user waits for.
        incremental: true,
        missing,
        hidden: vec![("<rok>", rok.clone())],
    };
    Ok([tool("rok", &[], no_back_end), tool("rok release", &["--release"], no_release)])
}

/// Whether `rok build` can make programs here at all. If not, it says so with a status of its own (docs/cli.md).
fn builds(rok: &str) -> Result<bool, String> {
    const NOT_YET: i32 = 5;
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("compare-hello-{}", std::process::id()));
    let mut build = Command::new(rok);
    build.arg("build").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/bench/compare/programs/hello.rok")).arg("-o").arg(&out);
    let done = build.stdin(Stdio::null()).output().map_err(|e| format!("{rok}: {e}"))?;
    if out.exists() {
        fs::remove_file(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    Ok(done.status.code() != Some(NOT_YET))
}
