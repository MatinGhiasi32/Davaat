//! The pen programs must stay off unless a person turns them on, both when building and when running.
//! These tests only read text and parse arguments. They never build or start a pen program.

use nightink::optin::*;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;

/// Program, the feature it needs, and the call that must open its `main`.
const PROGRAMS: [(&str, &str, &str); 2] = [
    ("pen_check", "pen-injection", "optin::or_exit(optin::input_injection(std::env::args_os().skip(1)));"),
    ("pen_prototype", "pen-prototype", "let allowed = optin::or_exit(optin::pen_graphics(std::env::args_os().skip(1)));"),
];

fn args(a: &[&str]) -> Vec<OsString> {
    a.iter().map(OsString::from).collect()
}

fn read(path: &str) -> String {
    std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap()
}

type Table = (String, BTreeMap<String, String>);

/// The tables of a Cargo.toml in order, with values as written. Knows only the TOML this project uses.
fn tables(text: &str) -> Vec<Table> {
    let mut tables: Vec<Table> = vec![];
    let mut open: Option<String> = None;
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(key) = &open {
            // Inside a value that runs over several lines.
            let v = tables.last_mut().unwrap().1.get_mut(key).unwrap();
            v.push_str(line);
            if balanced(v) {
                open = None;
            }
        } else if line.starts_with('[') {
            tables.push((line.to_string(), BTreeMap::new()));
        } else {
            let (k, v) = line.split_once('=').unwrap_or_else(|| panic!("cannot read {line:?}"));
            let (k, v) = (k.trim().to_string(), v.trim().to_string());
            if !balanced(&v) {
                open = Some(k.clone());
            }
            let old = tables.last_mut().unwrap().1.insert(k, v);
            assert!(old.is_none(), "{line:?} is there twice");
        }
    }
    assert!(open.is_none());
    tables
}

/// The first line inside `fn main`.
fn first_statement(code: &str) -> Option<&str> {
    let mut lines = code.lines();
    lines.find(|l| l.starts_with("fn main()") && l.trim_end().ends_with('{'))?;
    lines.map(str::trim).find(|l| !l.is_empty())
}

fn balanced(v: &str) -> bool {
    let n = |c| v.matches(c).count();
    n('[') == n(']') && n('{') == n('}')
}

fn table<'a>(m: &'a [Table], name: &str) -> &'a BTreeMap<String, String> {
    let mut found = m.iter().filter(|t| t.0 == name);
    let t = found.next().unwrap_or_else(|| panic!("no {name} in Cargo.toml"));
    assert!(found.next().is_none(), "{name} is there twice");
    &t.1
}

#[test]
fn nothing_is_allowed_without_the_exact_flag() {
    for a in [
        &[][..],
        &["--windowed"],
        &["--stay"],
        &[DELEGATED_INK, WARP],
        &["allow-pen-graphics"],
        &["--ALLOW-PEN-GRAPHICS"],
        &["--allow-pen-graphics=1"],
        &["--allow-pen-graphics "],
        &["--allow-input-injection=yes"],
        &["--allow"],
        &[""],
    ] {
        assert!(pen_graphics(args(a)).is_err(), "{a:?}");
        assert!(input_injection(args(a)).is_err(), "{a:?}");
    }
}

#[test]
fn one_permission_never_implies_another() {
    assert!(pen_graphics(args(&[INPUT_INJECTION])).is_err());
    assert!(input_injection(args(&[PEN_GRAPHICS])).is_err());
    assert!(input_injection(args(&[INPUT_INJECTION, PEN_GRAPHICS])).is_err());
}

#[test]
fn the_ink_trail_and_warp_stay_off_until_asked_for() {
    let got = |a: &[&str]| pen_graphics(args(a)).map(|g| (g.delegated_ink(), g.warp()));
    assert_eq!(got(&[PEN_GRAPHICS]), Ok((false, false)));
    assert_eq!(got(&["--windowed", PEN_GRAPHICS]), Ok((false, false)));
    assert_eq!(got(&[PEN_GRAPHICS, DELEGATED_INK]), Ok((true, false)));
    assert_eq!(got(&[WARP, PEN_GRAPHICS]), Ok((false, true)));
    assert_eq!(got(&[PEN_GRAPHICS, DELEGATED_INK, WARP]), Ok((true, true)));
}

#[test]
fn unknown_arguments_are_refused_even_with_permission() {
    assert_eq!(input_injection(args(&[INPUT_INJECTION])), Ok(()));
    assert!(input_injection(args(&[INPUT_INJECTION, "--stay"])).is_err());
    assert!(input_injection(args(&[INPUT_INJECTION, "--windowed"])).is_err());
    assert!(pen_graphics(args(&[PEN_GRAPHICS, "--allow-wrap"])).is_err());
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        let bad = OsString::from_vec(vec![0xff, 0xfe]);
        assert!(pen_graphics([PEN_GRAPHICS.into(), bad]).is_err(), "not text, and must not panic either");
    }
}

#[test]
fn default_features_are_empty_and_every_program_needs_its_own() {
    let m = tables(&read("Cargo.toml"));
    assert_eq!(table(&m, "[package]")["autobins"], "false");
    assert!(!table(&m, "[package]").contains_key("default-run"));

    let features = table(&m, "[features]");
    assert_eq!(features["default"], "[]");
    // Neither feature may switch on the other, and no third one may switch on either.
    assert_eq!(features.keys().collect::<Vec<_>>(), ["default", "pen-injection", "pen-prototype"]);

    let mut listed = vec![];
    for (_, bin) in m.iter().filter(|t| t.0 == "[[bin]]") {
        let name = bin["name"].trim_matches('"').to_string();
        let p = PROGRAMS.iter().find(|p| p.0 == name).unwrap_or_else(|| panic!("{name} has no gate here"));
        assert_eq!(bin["path"], format!("\"src/bin/{name}.rs\""));
        assert_eq!(bin["required-features"], format!("[\"{}\"]", p.1), "{name}");
        assert_eq!((&*bin["test"], &*bin["bench"]), ("false", "false"), "{name}");
        assert_eq!(features[p.1], "[\"dep:windows\"]");
        listed.push(format!("{name}.rs"));
    }
    listed.sort();
    let mut on_disk: Vec<String> = std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/bin"))
        .unwrap()
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect();
    on_disk.sort();
    assert_eq!(listed, on_disk, "every program in src/bin is listed with a gate");
    assert_eq!(listed.len(), PROGRAMS.len());
}

#[test]
fn the_windows_crate_is_optional_and_only_for_windows() {
    let m = tables(&read("Cargo.toml"));
    let with_deps: Vec<&str> = m.iter().map(|t| &*t.0).filter(|n| n.contains("dependencies")).collect();
    assert_eq!(with_deps, ["[target.'cfg(windows)'.dependencies]"]);
    let deps = table(&m, with_deps[0]);
    assert_eq!(deps.keys().collect::<Vec<_>>(), ["windows"]);
    assert!(deps["windows"].contains("optional = true"));
}

#[test]
fn each_program_asks_before_doing_anything_else() {
    for (name, _, gate) in PROGRAMS {
        let code = read(&format!("src/bin/{name}.rs"));
        assert_eq!(first_statement(&code), Some(gate), "{name}");
        // Without this, Windows may open a console window before main can refuse.
        assert!(code.lines().any(|l| l == "#![windows_subsystem = \"windows\"]"), "{name}");
    }
}

#[test]
fn no_program_starts_another_or_closes_a_window_it_did_not_open() {
    for (name, ..) in PROGRAMS {
        let code = read(&format!("src/bin/{name}.rs"));
        // Starting the other program would get around its own permission.
        for word in ["Command", "spawn", "CreateProcess", "ShellExecute", "WinExec"] {
            assert!(!code.contains(word), "{name} contains {word}");
        }
    }
    let check = read("src/bin/pen_check.rs");
    for word in ["WM_CLOSE", "WM_QUIT", "DestroyWindow", "EndTask", "TerminateProcess"] {
        assert!(!check.contains(word), "the window holds a person's strokes, but pen_check contains {word}");
    }
}

/// Git on Windows may check these files out with CRLF line endings.
#[test]
fn line_endings_do_not_matter() {
    let ends = |s: &str, end: &str| s.replace("\r\n", "\n").replace('\n', end);
    for (name, _, gate) in PROGRAMS {
        let code = read(&format!("src/bin/{name}.rs"));
        for end in ["\n", "\r\n"] {
            assert_eq!(first_statement(&ends(&code, end)), Some(gate), "{name} with {end:?}");
        }
    }
    let toml = read("Cargo.toml");
    assert_eq!(tables(&ends(&toml, "\n")), tables(&ends(&toml, "\r\n")));
}

/// Runs this test program again as its own child, which is refused.
#[test]
fn a_refusal_ends_the_program_with_code_2_and_a_reason() {
    if std::env::var_os("NIGHTINK_REFUSE").is_some() {
        or_exit(pen_graphics([]));
        return;
    }
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "a_refusal_ends_the_program_with_code_2_and_a_reason", "--nocapture"])
        .env("NIGHTINK_REFUSE", "1")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let said = String::from_utf8(out.stderr).unwrap();
    assert!(said.contains("REFUSED") && said.contains(PEN_GRAPHICS), "{said}");
}

/// These would mean the pen programs were built along with the tests.
#[test]
fn tests_run_with_the_gated_features_off() {
    assert!(!cfg!(feature = "pen-prototype"));
    assert!(!cfg!(feature = "pen-injection"));
}
