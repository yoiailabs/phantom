use std::process::Command;

const EN: &str = include_str!("../README.md");
const JA: &str = include_str!("../README.ja.md");
const SKILL: &str = include_str!("../skills/phantom/SKILL.md");

fn examples(doc: &str) -> Vec<&str> {
    doc.split("```").skip(1).step_by(2).collect()
}

#[test]
fn both_guides_use_the_same_phantom_examples_and_include_the_entire_cli() {
    assert!(EN.starts_with("# Phantom\n") && JA.starts_with("# Phantom\n"));
    assert!(!examples(EN).is_empty());
    assert_eq!(examples(EN), examples(JA));
    let out = Command::new(env!("CARGO_BIN_EXE_phantom"))
        .arg("--help")
        .output()
        .unwrap();
    assert!(out.status.success());
    let help = String::from_utf8(out.stdout).unwrap();
    let commands = help
        .split_once("Commands:\n")
        .unwrap()
        .1
        .split_once("\n\n")
        .unwrap()
        .0;
    for line in commands.lines() {
        let command = line.split_whitespace().next().unwrap();
        for doc in [EN, JA, SKILL] {
            assert!(
                doc.contains(&format!("phantom {command}")),
                "missing command: {command}"
            );
        }
    }
}

#[test]
fn create_help_and_manuals_explain_worktreeinclude_and_its_opt_out() {
    let help = Command::new(env!("CARGO_BIN_EXE_phantom"))
        .args(["help", "create"])
        .output()
        .unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    for (name, text) in [
        ("create help", help.as_str()),
        ("English README", EN),
        ("Japanese README", JA),
        ("CLI reference", include_str!("../docs/commands.md")),
        ("agent skill", SKILL),
    ] {
        for term in [".worktreeinclude", "--no-include"] {
            assert!(text.contains(term), "{name} is missing {term}");
        }
    }
}

#[test]
fn skill_matches_the_binary_without_network_or_git() {
    let temp = tempfile::tempdir().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_phantom"))
        .args(["skill", "show"])
        .env("HOME", temp.path())
        .env("PATH", "")
        .current_dir(temp.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, SKILL.as_bytes());
}
