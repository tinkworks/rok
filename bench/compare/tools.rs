//! The compilers and their command lines.

use std::path::Path;

use crate::compare::process::answer;
use crate::compare::{Gap, Language, Tool};

/// Every compiler, in the order of the tables.
pub(crate) fn all() -> Result<Vec<Tool>, String> {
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
    tools.extend(rok()?);
    Ok(tools)
}

/// rok's command line is a guess until `rok build` exists: this is the one place to correct. Until then its
/// rows say "not yet"; from then on, a program it can't compile is a failure and not a gap.
fn rok() -> Result<[Tool; 2], String> {
    let rok = env!("CARGO_BIN_EXE_rok");
    let version = answer(&[rok, "--version"]).ok_or("no rok")?;
    let missing = answer(&[rok, "help", "build"]).is_none().then_some(Gap::NotYet);
    Ok([("rok", None), ("rok release", Some("--release"))].map(|(name, flag)| Tool {
        name: name.to_owned(),
        version: version.clone(),
        language: Language::Rok,
        compile: ["<rok>", "build", "{src}", "-o", "{out}", "--cache", "{cache}"].into_iter().chain(flag).map(str::to_owned).collect(),
        incremental: true,
        missing: missing.clone(),
        hidden: vec![("<rok>", rok.to_owned())],
    }))
}
