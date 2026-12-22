//! What a tool does with `rok check --json` for a change inside a change: it applies the fix, and the program is right then
//! (docs/borrow.md, "What arguments may do").

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use rok::cli::json::{Json, parse};

const WRONG: &str = "\
fn push(xs: &mut [i64], n: i64) -> i64 {
    xs[0] = xs[0] + n;
    xs[0]
}

fn main() {
    let mut xs = [1, 2, 3];
    let _ = push(&mut xs, xs.len());
    let _ = push(&mut xs, push(&mut xs, 1) * 2);
    print_i64(xs[0]);
}
";

fn check(path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_rok")).args(["check", "--json"]).arg(path).output().expect("run rok")
}

fn offset(edit: &Json, end: &str) -> usize {
    let Some(Json::Number(at)) = edit.get("place").and_then(|p| p.get(end)?.get("offset")) else { panic!("no offset in {edit:?}") };
    at.parse().unwrap()
}

#[test]
fn the_fix_in_the_json_makes_the_program_right() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("call_reads");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.rok");
    fs::write(&path, WRONG).unwrap();
    let out = check(&path);
    assert!(!out.status.success());
    let said = parse(&String::from_utf8(out.stdout).unwrap()).unwrap();
    let [found] = said.get("diagnostics").and_then(Json::as_array).unwrap() else { panic!("{said:?}") };
    assert_eq!(found.get("code").and_then(Json::as_str), Some("R0306"));
    let fix = found.get("fix").unwrap();
    let message = "write two lines: `let value = push(&mut xs, 1) * 2;`, and then pass `value` to the call";
    assert_eq!(fix.get("message").and_then(Json::as_str), Some(message));

    let mut text = WRONG.to_string();
    for edit in fix.get("edits").and_then(Json::as_array).unwrap().iter().rev() {
        text.replace_range(offset(edit, "start")..offset(edit, "end"), edit.get("replacement").and_then(Json::as_str).unwrap());
    }
    let two = "    let value = push(&mut xs, 1) * 2;\n    let _ = push(&mut xs, value);\n";
    assert_eq!(text, WRONG.replace("    let _ = push(&mut xs, push(&mut xs, 1) * 2);\n", two));
    fs::write(&path, text).unwrap();
    let out = check(&path);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}
