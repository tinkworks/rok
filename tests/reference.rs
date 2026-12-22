//! docs/reference/ and llms.txt are what the compiler makes of itself today (src/explain/reference.rs).

use std::fs;
use std::path::Path;

use rok::explain::generate;

#[test]
fn the_generated_files_are_up_to_date() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let new = Path::new(env!("CARGO_TARGET_TMPDIR")).join("reference");
    let mut stale = Vec::new();
    for file in generate() {
        // Written always, so that the command below works for all of them.
        let path = new.join(file.path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, &file.text).unwrap();
        if fs::read_to_string(root.join(file.path)).ok().as_ref() != Some(&file.text) {
            stale.push(file.path);
        }
    }
    assert!(stale.is_empty(), "stale: {}. To update:\n\n    cp -R '{}/.' '{}'\n", stale.join(", "), new.display(), root.display());
    // And no file that is no longer made.
    let made = generate().iter().filter(|f| f.path.starts_with("docs/reference/")).count();
    assert_eq!(fs::read_dir(root.join("docs/reference")).unwrap().count(), made);
}

/// Every link to a file leads to one.
#[test]
fn links_lead_somewhere() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for file in generate() {
        let dir = root.join(file.path).parent().unwrap().to_path_buf();
        let links: Vec<_> = file.text.split("](").skip(1).filter_map(|l| l.split_once(')')).map(|(to, _)| to).collect();
        assert_ne!(links, [] as [&str; 0], "{}", file.path);
        for link in links {
            assert!(dir.join(link).is_file(), "{}: {link}", file.path);
        }
    }
}

/// llms.txt is there to be pasted into a prompt. At 6,899 bytes it was 2,171 tokens of `cl100k_base`
/// and 2,156 of `o200k_base` (js-tiktoken 1.0.21, 2026-12-21), so this is about 2,800.
#[test]
fn llms_txt_stays_small() {
    let text = generate().into_iter().find(|f| f.path == "llms.txt").unwrap().text;
    assert!(text.len() <= 9000, "{} bytes", text.len());
}
