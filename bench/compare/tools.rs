//! The compilers and their command lines.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::compare::process::{answer, output};
use crate::compare::{Gap, Language, Tool, linker};

/// What both compilers do first, in every command.
const CHECKS: &str = "reads and parses the program, and checks its names, types and borrows";

/// How rustc links here, from the command it would start (`--print link-args`), for hello world.
fn linker_of(sysroot: &str) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("compare-link-{}", std::process::id()));
    let src = dir.join("hello.rs");
    let printed = fs::create_dir_all(&dir).and_then(|()| fs::write(&src, include_str!("programs/hello.rs"))).ok().and_then(|()| {
        let [src, out] = [&src, &dir.join("hello")].map(|p| p.display().to_string());
        output(&[&format!("{sysroot}/bin/rustc"), &src, "-o", &out, "--print", "link-args"])
    });
    let _ = fs::remove_dir_all(&dir);
    printed.map_or_else(|| "a linker that `rustc --print link-args` didn't name".to_owned(), |args| linker(&args))
}

/// Every compiler, in the order of the tables, with the rok at `rok_path` if there is one.
pub(crate) fn all(rok_path: Option<&Path>) -> Result<Vec<Tool>, String> {
    // Not the `rustc` that rustup puts in the path: that one first works out which toolchain to start.
    let sysroot = answer(&["rustc", "--print", "sysroot"]).ok_or("no rustc")?;
    let version = answer(&[&format!("{sysroot}/bin/rustc"), "--version"]).ok_or("no rustc")?;
    let host = answer(&["rustc", "--print", "host-tuple"]).ok_or("no rustc")?;
    let target = format!("lib/rustlib/{host}");
    let links = format!("links it with the standard library through {}", linker_of(&sysroot));
    let rustc = |name: &str, flags: &[&str], incremental, missing, does: String| {
        let base = ["<sysroot>/bin/rustc", "{src}", "-o", "{out}"];
        Tool {
            name: format!("rustc {name}"),
            version: version.clone(),
            language: Language::Rust,
            compile: base.iter().chain(flags).map(|&a| a.to_owned()).collect(),
            env: vec![],
            incremental,
            checks_only: false,
            does: format!("{CHECKS}, then {does}"),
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

    let llvm = |level: &str| format!("generates code with LLVM at `opt-level={level}`, in parallel units, and {links}");
    let lld_links = "links it with the standard library through `cc`, which starts rustc's own LLD";
    let mut tools = vec![
        Tool {
            checks_only: true,
            does: format!(
                "{CHECKS}, and writes the crate's metadata and its incremental cache, as `cargo check` does: no code and no link"
            ),
            ..rustc("check", &["--emit=metadata", "-Cincremental={cache}"], true, None, String::new())
        },
        rustc("-O0", &["-Copt-level=0"], false, None, llvm("0")),
        rustc("-O3", &["-Copt-level=3"], false, None, llvm("3")),
        rustc(
            "-O0 incremental, LLD",
            &[&["-Copt-level=0"], &lld[..]].concat(),
            true,
            no_lld,
            format!("generates code with LLVM at `opt-level=0`, keeps what it can reuse, and {lld_links}"),
        ),
        rustc(
            "-O0 incremental, LLD, Cranelift",
            &[&["-Zcodegen-backend=cranelift"], &lld[..]].concat(),
            true,
            no_cranelift,
            format!("generates code with Cranelift, keeps what it can reuse, and {lld_links}"),
        ),
    ];
    tools.extend(rok(rok_path)?);
    tools.extend(blood());
    Ok(tools)
}

/// rok, from `path` or as cargo built it. Where that kind of `rok build` works, a program it can't compile is a failure and not a gap.
fn rok(path: Option<&Path>) -> Result<[Tool; 3], String> {
    let rok = path.map_or_else(|| env!("CARGO_BIN_EXE_rok").to_owned(), |p| p.display().to_string());
    let mut version = answer(&[&rok, "--version"]).ok_or_else(|| format!("{rok} is no rok"))?;
    if path.is_some() {
        version.push_str(", given with --rok");
    }
    // Asked for each kind of build: a system may have a back end for one and not for the other.
    let no_back_end = Gap::NotYet("no back end here for this kind of build");
    let no_dev = (!builds(&rok, &[])?).then_some(no_back_end.clone());
    let release = answer(&[&rok, "help", "build"]).is_some_and(|help| help.contains("--release"));
    let no_release = if release { (!builds(&rok, &["--release"])?).then_some(no_back_end) } else { Some(Gap::NotYet("no release build")) };
    let tool = |name: &str, options: &[&str], missing, does: &str| Tool {
        name: name.to_owned(),
        version: version.clone(),
        language: Language::Rok,
        compile: [&["<rok>", "build", "{src}", "-o", "{out}"], options].concat().into_iter().map(str::to_owned).collect(),
        // docs/cache.md. No command uses it yet, and without it the user's own would make a cold build warm, once one does.
        env: vec![("ROK_CACHE", "{cache}")],
        // Without a cache an edit costs a whole build, and that is what its user waits for.
        incremental: true,
        checks_only: false,
        does: format!("{CHECKS}, then {does}"),
        missing,
        hidden: vec![("<rok>", rok.clone())],
    };
    let links = "and links it by itself in the same process, with its own few runtime functions: no system linker and no standard library";
    let check = Tool {
        compile: ["<rok>", "check", "{src}"].map(str::to_owned).to_vec(),
        checks_only: true,
        does: format!("{CHECKS}: no code and no link"),
        ..tool("rok check", &[], None, "")
    };
    Ok([
        check,
        tool("rok", &[], no_dev, &format!("generates code with its `quick` back end {links}")),
        tool("rok release", &["--release"], no_release, &format!("generates optimized code with Cranelift {links}")),
    ])
}

/// Blood, as the owner chose on 2026-12-21 (#8): its dev build against rok's for compile time, its release against rok's
/// release for run time. Its compiler isn't released (README.md, "Blood"), so both say so and are never started.
fn blood() -> [Tool; 2] {
    let tool = |name: &str, options: &[&str]| Tool {
        name: name.to_owned(),
        version: "not released".to_owned(),
        language: Language::Blood,
        compile: [&["blood", "build"], options, &["{src}"]].concat().into_iter().map(str::to_owned).collect(),
        env: vec![],
        incremental: true,
        checks_only: false,
        does: "is not released, so what it does is not known yet".to_owned(),
        missing: Some(Gap::NotYet("Blood's compiler is not released")),
        hidden: vec![],
    };
    [tool("blood --dev", &["--dev"]), tool("blood release", &[])]
}

/// Whether `rok build` with these options can make programs here at all. If not, it says so with a status of its own (docs/cli.md).
fn builds(rok: &str, options: &[&str]) -> Result<bool, String> {
    const NOT_YET: i32 = 5;
    let out = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("compare-hello-{}", std::process::id()));
    let mut build = Command::new(rok);
    build.arg("build").arg(concat!(env!("CARGO_MANIFEST_DIR"), "/bench/compare/programs/hello.rok")).arg("-o").arg(&out).args(options);
    let done = build.stdin(Stdio::null()).output().map_err(|e| format!("{rok}: {e}"))?;
    if out.exists() {
        fs::remove_file(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    Ok(done.status.code() != Some(NOT_YET))
}
