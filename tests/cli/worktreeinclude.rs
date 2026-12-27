use std::fs;
use std::path::{Path, PathBuf};

use super::{assert_removal_refused, checked, commit_gitlink, Repo};

fn include_rules(r: &Repo, ignored: &str, included: &str) {
    fs::write(r.root.join(".gitignore"), ignored).unwrap();
    fs::write(r.root.join(".worktreeinclude"), included).unwrap();
    r.git(&["add", ".gitignore", ".worktreeinclude"]);
    r.commit("workspace rules");
}

#[test]
fn copies_only_selected_ignored_files_from_the_root() {
    use std::os::unix::fs::PermissionsExt;
    let r = Repo::new();
    fs::write(r.root.join(".gitignore"), ".env\n*.local\nconfig/\n*.log\n").unwrap();
    r.git(&["add", ".gitignore"]);
    r.commit("base");
    fs::write(
        r.root.join(".worktreeinclude"),
        "# local setup\n\n/.env\n**/*.local\nconfig/\n!config/skip\n!private/\nfile\nnotes\n",
    )
    .unwrap();
    for dir in ["app settings/deep", "config", "private"] {
        fs::create_dir_all(r.root.join(dir)).unwrap();
    }
    let selected = [".env", "app settings/deep/dev.local", "config/data"];
    let skipped = [
        "app settings/.env",
        "config/skip",
        "private/a.local",
        "debug.log",
        "notes",
    ];
    for path in selected.into_iter().chain(skipped) {
        fs::write(r.root.join(path), path.as_bytes()).unwrap();
    }
    fs::write(r.root.join("file"), "caller edit").unwrap();
    fs::write(r.root.join("config/data"), [0, 255, 10]).unwrap();
    fs::set_permissions(
        r.root.join("config/data"),
        fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let out = r
        .phantom()
        .current_dir(r.root.join("app settings"))
        .args(["create", "setup"])
        .output()
        .unwrap();
    assert!(out.stderr.is_empty(), "{out:?}");
    let ws = PathBuf::from(checked(out).trim_end());
    for path in selected {
        assert!(ws.join(path).is_file(), "missing {path}");
        assert_eq!(
            fs::read(ws.join(path)).unwrap(),
            fs::read(r.root.join(path)).unwrap()
        );
        let mode = ws.join(path).metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0);
        assert_eq!(mode & 0o100 != 0, path == "config/data");
    }
    for path in skipped {
        assert!(!ws.join(path).exists(), "unexpected {path}");
    }
    assert_eq!(fs::read(ws.join("file")).unwrap(), b"base");
    assert_eq!(
        r.ok(&["exec", "setup", "--", "git", "status", "--porcelain"]),
        ""
    );
    fs::write(ws.join(".env"), "workspace edit").unwrap();
    assert_eq!(fs::read(r.root.join(".env")).unwrap(), b".env");
}

#[test]
fn refuses_symlink_targets_checked_out_as_plain_text() {
    let r = Repo::new();
    let rules = r.root.join(".worktreeinclude");
    std::os::unix::fs::symlink("*", &rules).unwrap();
    r.git(&["add", ".worktreeinclude"]);
    r.commit("tracked link");
    r.git(&["config", "core.symlinks", "false"]);
    fs::remove_file(&rules).unwrap();
    r.git(&["checkout", "--", ".worktreeinclude"]);
    assert!(rules.is_file() && !rules.is_symlink());
    assert_eq!(fs::read(&rules).unwrap(), b"*");
    r.fails(&["create", "unsafe"], 4, ".worktreeinclude");
    assert_eq!(r.git(&["branch", "--list", "phantom/*"]), "");
}

#[test]
fn rules_distinguish_a_case_variant_tracked_symlink() {
    let r = Repo::new();
    let rules = r.root.join(".worktreeinclude");
    let alias = r.root.join(".WORKTREEINCLUDE");
    fs::write(r.root.join(".gitignore"), "*.local\n").unwrap();
    std::os::unix::fs::symlink(".worktreeinclude", &alias).unwrap();
    r.git(&["add", ".gitignore", ".WORKTREEINCLUDE"]);
    r.commit("case variant");
    if rules.is_symlink() {
        // On a case-insensitive volume Git can materialize this very link
        // as a regular file opened through the lowercase spelling.
        r.git(&["config", "core.symlinks", "false"]);
        fs::remove_file(alias).unwrap();
        r.git(&["checkout", "--", ".WORKTREEINCLUDE"]);
        assert!(rules.is_file() && !rules.is_symlink());
        r.fails(&["create", "unsafe"], 4, "tracked .worktreeinclude symlink");
    } else {
        // The tracked link points to the rules, but is not the rules file.
        fs::write(rules, "*.local\n").unwrap();
        fs::write(r.root.join("ok.local"), "selected").unwrap();
        let ws = PathBuf::from(r.ok(&["create", "distinct"]));
        assert_eq!(fs::read(ws.join("ok.local")).unwrap(), b"selected");
        assert!(ws.join(".WORKTREEINCLUDE").is_symlink());
    }
}

fn check_rules_alias(setup: impl FnOnce(&Path)) {
    let r = Repo::new();
    fs::write(r.root.join(".gitignore"), "*.local\n").unwrap();
    r.git(&["add", ".gitignore"]);
    r.commit("ignored settings");
    fs::write(r.root.join("dev.local"), "private").unwrap();
    setup(&r.root.join(".WORKTREEINCLUDE"));
    let out = r.phantom().args(["create", "plain"]).output().unwrap();
    assert!(out.stderr.is_empty(), "{out:?}");
    let ws = PathBuf::from(checked(out).trim_end());
    assert!(!ws.join("dev.local").exists());
}

#[test]
fn rules_ignore_a_case_variant_file() {
    check_rules_alias(|path| fs::write(path, "*.local\n").unwrap());
}

#[test]
fn rules_ignore_a_case_variant_directory() {
    check_rules_alias(|path| fs::create_dir(path).unwrap());
}

#[test]
fn rules_ignore_a_case_variant_unreadable_file() {
    use std::os::unix::fs::PermissionsExt;
    check_rules_alias(|path| {
        fs::write(path, "*.local\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    });
}

#[test]
fn rules_ignore_symlinks_below_an_indexed_directory() {
    let r = Repo::new();
    fs::write(r.root.join(".gitignore"), "*.local\n").unwrap();
    let dir = r.root.join(".WORKTREEINCLUDE");
    fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink("*", dir.join("child")).unwrap();
    r.git(&["add", ".gitignore", ".WORKTREEINCLUDE"]);
    r.commit("indexed directory");
    fs::remove_dir_all(dir).unwrap();
    fs::write(r.root.join(".worktreeinclude"), "*.local\n").unwrap();
    fs::write(r.root.join("ok.local"), "selected").unwrap();
    let ws = PathBuf::from(r.ok(&["create", "local"]));
    assert_eq!(fs::read(ws.join("ok.local")).unwrap(), b"selected");
}

#[test]
fn gitignore_patterns_do_not_expand_braces_or_evaluate_shell_syntax() {
    let r = Repo::new();
    include_rules(
        &r,
        "*.local\n",
        "{alpha,beta}.local\nitem[{}].local\n\\{escaped\\}.local\n$HOME.local\n",
    );
    let selected = [
        "{alpha,beta}.local",
        "item{.local",
        "item}.local",
        "{escaped}.local",
        "$HOME.local",
    ];
    let skipped = ["alpha.local", "beta.local", "item\\.local"];
    for name in selected.into_iter().chain(skipped) {
        fs::write(r.root.join(name), name).unwrap();
    }
    let ws = PathBuf::from(r.ok(&["create", "literal"]));
    for name in skipped {
        assert!(!ws.join(name).exists(), "unexpected {name}");
    }
    for name in selected {
        assert_eq!(fs::read(ws.join(name)).unwrap(), name.as_bytes());
    }
}

#[test]
fn patterns_escape_leading_markers_and_reselect_negated_files() {
    let r = Repo::new();
    include_rules(
        &r,
        "*.local\n",
        "\\#hash.local\n\\!bang.local\nitem*.local\n!item-*.local\nitem-keep.local\n",
    );
    let selected = ["#hash.local", "!bang.local", "item-keep.local"];
    for name in selected.into_iter().chain(["item-skip.local"]) {
        fs::write(r.root.join(name), name).unwrap();
    }
    let ws = PathBuf::from(r.ok(&["create", "patterns"]));
    for name in selected {
        assert_eq!(fs::read(ws.join(name)).unwrap(), name.as_bytes());
    }
    assert!(!ws.join("item-skip.local").exists());
}

#[test]
fn long_relative_names_do_not_depend_on_the_workspace_root_length() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "*.local\n");
    // Fit in the primary checkout, but exceed macOS's absolute path limit
    // under the longer generated workspace root. Git uses relative paths.
    let leaf = format!("{}.local", "s".repeat(150));
    let mut dir = PathBuf::new();
    while r.root.join(&dir).join(&leaf).as_os_str().len() < 990 {
        dir.push("long-directory");
    }
    fs::create_dir_all(r.root.join(&dir)).unwrap();
    let tracked = dir.join("file");
    fs::write(r.root.join(&tracked), "keep").unwrap();
    r.git(&["add", tracked.to_str().unwrap()]);
    r.commit("tracked parent");
    let path = dir.join(leaf);
    fs::write(r.root.join(&path), "copy").unwrap();
    let name = path.to_str().unwrap();
    r.ok(&["create", "deep"]);
    assert_eq!(
        r.ok(&["exec", "deep", "--", "git", "hash-object", name]),
        r.git(&["hash-object", name])
    );
}

#[test]
fn uses_the_primary_checkout_even_from_another_workspace() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "base.local\n");
    let other = PathBuf::from(r.ok(&["create", "other"]));
    fs::create_dir(other.join("sub")).unwrap();
    fs::write(other.join(".worktreeinclude"), "*.local\n").unwrap();
    fs::write(other.join("setup.local"), "caller").unwrap();
    fs::write(r.root.join(".worktreeinclude"), "setup.local\n").unwrap();
    fs::write(r.root.join("setup.local"), "primary").unwrap();
    fs::write(r.root.join("base.local"), "not selected").unwrap();
    let result = checked(
        r.phantom()
            .current_dir(other.join("sub"))
            .args(["create", "next", "--note", "pins", "--json"])
            .output()
            .unwrap(),
    );
    let record: serde_json::Value = serde_json::from_str(&result).unwrap();
    assert_eq!(record["note"], "pins");
    assert!(!result.contains("setup.local"));
    let ws = Path::new(record["path"].as_str().unwrap());
    assert_eq!(fs::read(ws.join("setup.local")).unwrap(), b"primary");
    assert!(!ws.join("base.local").exists());
    assert_eq!(fs::read(other.join("setup.local")).unwrap(), b"caller");
}

#[test]
fn accepts_the_rules_size_limit_but_not_one_byte_more() {
    let r = Repo::new();
    include_rules(&r, ".env\n", "");
    let config = r.root.join(".worktreeinclude");
    let mut rules = b"/.env\n#".to_vec();
    rules.resize(64 * 1024, b'x');
    fs::write(r.root.join(".env"), "ok").unwrap();
    rules.push(b'x');
    fs::write(&config, &rules).unwrap();
    r.fails(&["create", "large"], 2, ".worktreeinclude");
    assert_eq!(r.git(&["branch", "--list", "phantom/*"]), "");
    assert_eq!(r.ok(&["list", "--json"]), "[]");

    rules.pop();
    fs::write(config, &rules).unwrap();
    let ws = PathBuf::from(r.ok(&["create", "limit"]));
    assert_eq!(fs::read(ws.join(".env")).unwrap(), b"ok");
}

#[test]
fn rejects_unsafe_rules_before_creating_a_branch() {
    let r = Repo::new();
    let config = r.root.join(".worktreeinclude");
    let outside = r.home.path().join("rules");
    fs::write(&outside, "*.local\n").unwrap();
    std::os::unix::fs::symlink(&outside, &config).unwrap();
    let before = r.git(&["worktree", "list", "--porcelain"]);
    r.fails(&["create", "unsafe"], 4, ".worktreeinclude");
    fs::remove_file(&config).unwrap();
    fs::create_dir(&config).unwrap();
    r.fails(&["create", "directory"], 4, ".worktreeinclude");
    fs::remove_dir(&config).unwrap();
    for bytes in [
        b"\xff".as_slice(),
        b"bad\0rule",
        b"private-value[unclosed{one,two}",
        b"*.local\nprivate-value\\\n",
    ] {
        fs::write(&config, bytes).unwrap();
        let out = r
            .phantom()
            .args(["create", "invalid", "--json"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let err: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert!(err["error"].as_str().unwrap().contains(".worktreeinclude"));
        assert!(!err.to_string().contains("private-value"));
        assert!(out.stdout.is_empty());
    }
    assert_eq!(r.git(&["worktree", "list", "--porcelain"]), before);
    assert_eq!(r.git(&["branch", "--list", "phantom/*"]), "");
    assert_eq!(r.ok(&["list", "--json"]), "[]");
    assert_eq!(fs::read(&outside).unwrap(), b"*.local\n");
}

#[test]
fn never_follows_links_or_copies_into_gitlinks() {
    use std::os::unix::fs::symlink;
    let r = Repo::new();
    include_rules(&r, "*.local\ncache/\n", "*\n");
    let outside = r.home.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("original"), "keep").unwrap();
    r.git(&["switch", "-qc", "release"]);
    symlink(&outside, r.root.join("redirect")).unwrap();
    symlink(outside.join("missing"), r.root.join("dangling.local")).unwrap();
    fs::write(r.root.join("tracked.local"), "base").unwrap();
    r.git(&["add", "-f", "redirect", "dangling.local", "tracked.local"]);
    commit_gitlink(&r, "dependency");
    r.git(&["switch", "-q", "main"]);
    fs::create_dir_all(r.root.join("cache/nested/.git")).unwrap();
    for dir in ["redirect", "dependency"] {
        fs::create_dir_all(r.root.join(dir)).unwrap();
    }
    for name in [
        "redirect/new.local",
        "dependency/new.local",
        "dangling.local",
        "tracked.local",
        "cache/nested/new.local",
        "ok.local",
    ] {
        fs::write(r.root.join(name), "local").unwrap();
    }
    symlink(outside.join("original"), r.root.join("source.local")).unwrap();
    symlink(&outside, r.root.join("cache/elsewhere")).unwrap();
    assert!(r
        .cmd("mkfifo")
        .arg("pipe.local")
        .status()
        .unwrap()
        .success());
    let ws = PathBuf::from(r.ok(&["create", "safe", "--base", "release"]));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
    assert_eq!(fs::read(outside.join("original")).unwrap(), b"keep");
    assert!(ws.join("redirect").is_symlink());
    assert!(ws.join("dangling.local").is_symlink());
    assert_eq!(fs::read(ws.join("tracked.local")).unwrap(), b"base");
    assert_eq!(fs::read(ws.join("ok.local")).unwrap(), b"local");
    for path in [
        "dependency/new.local",
        "cache/nested/new.local",
        "cache/elsewhere",
        "source.local",
        "pipe.local",
    ] {
        assert!(
            ws.join(path).symlink_metadata().is_err(),
            "unexpected {path}"
        );
    }
}

#[test]
fn skips_nested_git_admin_roots_inside_ignored_directories() {
    let r = Repo::new();
    include_rules(&r, "cache/\n", "cache/\n");
    let cache = r.root.join("cache");
    fs::create_dir(&cache).unwrap();
    for dir in ["cache/mirror.git", "cache/other"] {
        r.git(&["init", "-q", "--bare", dir]);
        let bare = r.root.join(dir);
        assert!(bare.join("config").is_file());
        fs::write(bare.join("objects/sentinel"), "private").unwrap();
        fs::write(bare.join("refs/sentinel"), "private").unwrap();
    }
    fs::create_dir(cache.join("linked")).unwrap();
    fs::write(cache.join("linked/HEAD"), "ref: refs/heads/main\n").unwrap();
    fs::write(cache.join("linked/commondir"), "../other\n").unwrap();
    fs::create_dir(cache.join("ordinary.git")).unwrap();
    fs::write(cache.join("ordinary.git/HEAD"), "ordinary").unwrap();

    let ws = PathBuf::from(r.ok(&["create", "nested"]));
    assert_eq!(
        fs::read(ws.join("cache/ordinary.git/HEAD")).unwrap(),
        b"ordinary"
    );
    let copied: Vec<_> = ["cache/mirror.git", "cache/other", "cache/linked"]
        .into_iter()
        .filter(|dir| ws.join(dir).exists())
        .collect();
    assert!(copied.is_empty(), "copied Git metadata from {copied:?}");
}

#[test]
fn never_makes_ignored_data_addable_on_another_base() {
    use std::os::unix::ffi::OsStrExt;
    let r = Repo::new();
    include_rules(&r, "*.local\n!private.local\n", "*.local\n");
    r.git(&["branch", "older"]);
    fs::write(r.root.join(".gitignore"), "*.local\n.env\n").unwrap();
    fs::write(r.root.join(".worktreeinclude"), ".env\n*.local\n").unwrap();
    fs::write(r.root.join(".env"), "untracked on older").unwrap();
    fs::write(r.root.join("private.local"), "also untracked").unwrap();
    #[cfg(target_os = "linux")]
    let unusual = std::ffi::OsStr::from_bytes(b":(top)\xff\n file.local");
    #[cfg(not(target_os = "linux"))]
    let unusual = std::ffi::OsStr::from_bytes(b":(top)\n file.local");
    fs::write(r.root.join(unusual), "ok").unwrap();
    let ws = PathBuf::from(r.ok(&["create", "older", "--base", "older"]));
    assert!(!ws.join(".env").exists());
    assert!(!ws.join("private.local").exists());
    assert_eq!(fs::read(ws.join(unusual)).unwrap(), b"ok");
    assert_eq!(
        r.ok(&[
            "exec",
            "older",
            "--",
            "git",
            "status",
            "--porcelain",
            "-uall"
        ]),
        ""
    );
}

fn check_sparse_destination(tracked: &str, contents: &str, local: &str) {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "*.local\n");
    r.git(&["switch", "-qc", "release"]);
    fs::create_dir(r.root.join("hidden")).unwrap();
    fs::write(r.root.join(tracked), contents).unwrap();
    r.git(&["add", "-f", tracked]);
    r.commit("sparse base");
    r.git(&["switch", "-q", "main"]);
    fs::create_dir_all(r.root.join("hidden")).unwrap();
    fs::write(r.root.join(local), "private").unwrap();
    fs::write(r.root.join("other.local"), "ordinary").unwrap();
    let full = PathBuf::from(r.ok(&["create", "full", "--base", "main"]));
    assert_eq!(fs::read(full.join(local)).unwrap(), b"private");
    assert_eq!(fs::read(full.join("other.local")).unwrap(), b"ordinary");

    r.git(&["config", "core.sparseCheckout", "true"]);
    r.git(&["config", "core.sparseCheckoutCone", "false"]);
    fs::create_dir_all(r.root.join(".git/info")).unwrap();
    fs::write(r.root.join(".git/info/sparse-checkout"), "/*\n!/hidden/\n").unwrap();
    let ws = r.ok(&["create", "sparse", "--base", "release"]);
    let status = r.git(&["-C", &ws, "status", "--porcelain", "-uall"]);
    let index = r.git(&["-C", &ws, "ls-files", "-t", "--", "hidden"]);
    assert_eq!(status, "", "index: {index:?}");
    assert_eq!(r.git(&["-C", &ws, "add", "--dry-run", "-A"]), "");
    assert_eq!(index, format!("S {tracked}"));
    assert!(!Path::new(&ws).join(local).exists());
    assert!(!Path::new(&ws).join("other.local").exists());
}

#[test]
fn sparse_destination_skips_aliases_of_absent_tracked_files() {
    check_sparse_destination("hidden/secret.local", "tracked", "hidden/Secret.local");
}

#[test]
fn sparse_destination_skips_files_unignored_by_absent_rules() {
    check_sparse_destination(
        "hidden/.gitignore",
        "!secret.local\n",
        "hidden/secret.local",
    );
}

#[test]
fn can_be_skipped_for_a_clean_workspace() {
    let r = Repo::new();
    include_rules(&r, ".env\n", ".env\n");
    fs::write(r.root.join(".env"), "local").unwrap();
    let ws = PathBuf::from(r.ok(&["create", "plain", "--no-include", "--note", "review"]));
    assert!(!ws.join(".env").exists());
    assert_eq!(r.ok(&["note", "plain"]), "review");
    r.ok(&["remove", "plain"]);
    assert!(!ws.exists());
    fs::write(r.root.join(".worktreeinclude"), [255]).unwrap();
    let clean = PathBuf::from(r.ok(&["create", "clean", "--no-include"]));
    assert!(!clean.join(".env").exists());
}

#[test]
fn cannot_change_the_ignore_rules_it_checked() {
    let r = Repo::new();
    include_rules(&r, "sub/.gitignore\n*.local\n", "sub/\n");
    r.git(&["branch", "older"]);
    fs::write(r.root.join(".gitignore"), "sub/\n").unwrap();
    fs::create_dir(r.root.join("sub")).unwrap();
    fs::write(r.root.join("sub/.gitignore"), "!dev.local\n").unwrap();
    fs::write(r.root.join("sub/dev.local"), "local").unwrap();
    let ws = PathBuf::from(r.ok(&["create", "target", "--base", "older"]));
    assert_eq!(fs::read(ws.join("sub/dev.local")).unwrap(), b"local");
    assert_eq!(
        r.ok(&["exec", "target", "--", "git", "add", "--dry-run", "-A"]),
        ""
    );
    assert!(!ws.join("sub/.gitignore").exists());
}

fn create_from(r: &Repo, cwd: &Path, name: &str) -> PathBuf {
    let out = r
        .phantom()
        .current_dir(cwd)
        .args(["create", name])
        .output()
        .unwrap();
    PathBuf::from(checked(out).trim_end())
}

#[test]
fn only_managed_callers_carry_the_primary_when_rules_appear_later() {
    let r = Repo::new();
    let managed = PathBuf::from(r.ok(&["create", "managed"]));
    let manual = r.home.path().join("manual");
    r.git(&["worktree", "add", "-qb", "manual", manual.to_str().unwrap()]);
    fs::write(r.root.join(".worktreeinclude"), [255]).unwrap();
    let clean = PathBuf::from(r.ok(&["create", "clean", "--no-include"]));
    include_rules(&r, "*.local\n", "dev.local\n");
    fs::write(r.root.join("dev.local"), "primary").unwrap();
    for (caller, name) in [(&managed, "late"), (&clean, "enabled")] {
        let next = create_from(&r, caller, name);
        assert_eq!(fs::read(next.join("dev.local")).unwrap(), b"primary");
    }
    let unknown = create_from(&r, &manual, "unknown");
    assert!(!unknown.join("dev.local").exists());
    let child = create_from(&r, &unknown, "child");
    assert!(!child.join("dev.local").exists());
}

#[test]
fn skips_a_relinked_or_replaced_primary_even_with_the_same_common_dir() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "dev.local\n");
    r.git(&["init", "-q", "--separate-git-dir", "../metadata"]);
    let ws = PathBuf::from(r.ok(&["create", "first", "--note", "keep"]));
    let marker = r.root.join(".git");
    let original = fs::read(&marker).unwrap();
    fs::write(r.root.join("dev.local"), "unrelated").unwrap();
    fs::copy(ws.join(".git"), &marker).unwrap();
    let linked = create_from(&r, &ws, "linked");
    assert!(!linked.join("dev.local").exists());
    fs::write(&marker, original).unwrap();

    // The old path can still resolve to the very same Git directory.
    let moved = r.home.path().join("moved");
    fs::rename(&r.root, &moved).unwrap();
    fs::create_dir(&r.root).unwrap();
    for name in [".git", ".gitignore", ".worktreeinclude", "dev.local"] {
        fs::copy(moved.join(name), r.root.join(name)).unwrap();
    }
    let replacement = create_from(&r, &ws, "replacement");
    assert!(!replacement.join("dev.local").exists());
    assert_eq!(r.ok(&["note", "first"]), "keep");
}

#[test]
fn never_reads_rules_without_private_provenance_and_a_current_primary() {
    use std::os::unix::fs::{symlink, PermissionsExt};
    let r = Repo::new();
    let ws = r.ok(&["create", "first"]);
    let admin = PathBuf::from(r.git(&["-C", &ws, "rev-parse", "--absolute-git-dir"]));
    let ws = Path::new(&ws);
    let record = admin.join("phantom-primary.json");
    let saved = admin.join("saved");
    assert_eq!(record.metadata().unwrap().permissions().mode() & 0o077, 0);
    // Invalid rules would fail creation if Phantom looked at them.
    fs::write(r.root.join(".worktreeinclude"), [255]).unwrap();
    fs::rename(&record, &saved).unwrap();
    create_from(&r, ws, "old");
    symlink(&saved, &record).unwrap();
    create_from(&r, ws, "symlink");
    fs::rename(&saved, &record).unwrap();
    fs::set_permissions(&record, fs::Permissions::from_mode(0o666)).unwrap();
    create_from(&r, ws, "untrusted");
    fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
    let original = fs::read(&record).unwrap();
    let mut corrupt = original.clone();
    corrupt.resize(64 * 1024, b' ');
    corrupt.push(b'!');
    fs::write(&record, corrupt).unwrap();
    create_from(&r, ws, "corrupt");
    fs::write(&record, original).unwrap();
    // The primary's Git directory can itself be redirected to another repo.
    let other = Repo::new();
    let redirect = r.root.join(".git/commondir");
    fs::write(
        &redirect,
        other.root.join(".git").as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    create_from(&r, ws, "foreign");
    fs::remove_file(redirect).unwrap();
    let redirected = r.home.path().join("redirected");
    fs::create_dir(&redirected).unwrap();
    r.git(&["config", "core.worktree", redirected.to_str().unwrap()]);
    assert_eq!(
        Path::new(&r.git(&["rev-parse", "--show-toplevel"])),
        redirected
    );
    create_from(&r, ws, "redirected");
}

#[test]
fn excludes_a_separate_git_directory_inside_the_checkout() {
    let r = Repo::new();
    include_rules(&r, "meta/\n*.local\n", "meta/config\n*.local\n");
    r.git(&["init", "-q", "--separate-git-dir", "meta"]);
    fs::write(r.root.join("ok.local"), "local").unwrap();
    assert!(r.root.join("meta/config").is_file());
    let ws = PathBuf::from(r.ok(&["create", "separate"]));
    assert_eq!(fs::read(ws.join("ok.local")).unwrap(), b"local");
    assert!(!ws.join("meta/config").exists());
    fs::write(r.root.join("ok.local"), "updated").unwrap();
    let next = create_from(&r, &ws, "next");
    assert_eq!(fs::read(next.join("ok.local")).unwrap(), b"updated");
    assert!(!next.join("meta/config").exists());
}

#[test]
fn reads_from_the_checkout_not_an_external_admin_parent() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "*.local\n");
    let external = r.home.path().join("external");
    fs::create_dir(&external).unwrap();
    r.git(&["init", "-q", "--separate-git-dir", "../external/.git"]);
    fs::write(external.join(".worktreeinclude"), "*.local\n").unwrap();
    fs::write(external.join(".gitignore"), "*.local\n").unwrap();
    fs::write(external.join("dev.local"), "outside").unwrap();
    fs::write(r.root.join("dev.local"), "checkout").unwrap();
    let ws = PathBuf::from(r.ok(&["create", "separate"]));
    assert_eq!(fs::read(ws.join("dev.local")).unwrap(), b"checkout");
    fs::write(r.root.join("dev.local"), "updated").unwrap();
    let next = create_from(&r, &ws, "next");
    assert_eq!(
        fs::read_to_string(next.join("dev.local")).unwrap(),
        "updated"
    );
    r.ok(&["note", "next", "keep"]);
    fs::write(r.root.join("dev.local"), "latest").unwrap();
    let last = create_from(&r, &next, "last");
    assert_eq!(fs::read(last.join("dev.local")).unwrap(), b"latest");
    assert_eq!(r.ok(&["note", "next"]), "keep");
}

#[test]
fn treats_paths_as_data_even_with_git_pathspec_settings() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "*.local\n");
    fs::write(r.root.join(":*.local"), "local").unwrap();
    let result = checked(
        r.phantom()
            .env("GIT_LITERAL_PATHSPECS", "1")
            .args(["create", "literal"])
            .output()
            .unwrap(),
    );
    let ws = Path::new(result.trim_end());
    assert_eq!(fs::read(ws.join(":*.local")).unwrap(), b"local");
}

#[test]
fn indexed_directories_must_also_match_the_checked_spelling() {
    let r = Repo::new();
    r.git(&["config", "core.ignoreCase", "false"]);
    include_rules(&r, "/a/two.local\n/good.local\n", "*.local\n");
    // Build the two spellings in the index, independent of the source volume.
    r.git(&["switch", "-qc", "mixed"]);
    let blob = r.git(&["rev-parse", "HEAD:file"]);
    for path in ["A/i", "a/j"] {
        r.git(&[
            "update-index",
            "--add",
            "--cacheinfo",
            "100644",
            &blob,
            path,
        ]);
    }
    r.git(&["commit", "-qm", "case-distinct directories"]);
    r.git(&["switch", "-q", "main"]);
    fs::create_dir_all(r.root.join("a")).unwrap();
    fs::write(r.root.join("a/two.local"), "local").unwrap();
    fs::write(r.root.join("good.local"), "ok").unwrap();

    // The base itself can be dirty when both directories share one name.
    let clean = r.ok(&["create", "control", "--base", "mixed", "--no-include"]);
    let ws = r.ok(&["create", "copy", "--base", "mixed"]);
    for args in [
        ["status", "--porcelain", "-uall"],
        ["add", "--dry-run", "-A"],
    ] {
        let inspect = |root: &str| r.git(&["-C", root, args[0], args[1], args[2]]);
        assert_eq!(inspect(&ws), inspect(&clean));
    }
    let exact = fs::read_dir(&ws)
        .unwrap()
        .any(|e| e.unwrap().file_name() == "a");
    assert_eq!(Path::new(&ws).join("a/two.local").exists(), exact);
    assert_eq!(fs::read(Path::new(&ws).join("good.local")).unwrap(), b"ok");
}

#[test]
fn respects_gitlink_aliases_on_the_destination_filesystem() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "*.local\n");
    r.git(&["switch", "-qc", "release"]);
    commit_gitlink(&r, "dependency");
    r.git(&["switch", "-q", "main"]);
    if r.root.join("dependency").exists() {
        fs::remove_dir(r.root.join("dependency")).unwrap();
    }
    fs::create_dir(r.root.join("Dependency")).unwrap();
    fs::write(r.root.join("Dependency/dev.local"), "setup").unwrap();
    fs::write(r.root.join("ok.local"), "ok").unwrap();
    let ws = PathBuf::from(r.ok(&["create", "aliases", "--base", "release"]));
    assert!(!ws.join("dependency/dev.local").exists());
    if !ws.join("FILE").exists() {
        assert_eq!(fs::read(ws.join("Dependency/dev.local")).unwrap(), b"setup");
    }
    assert_eq!(fs::read(ws.join("ok.local")).unwrap(), b"ok");
}

// Move sources after discovery, before copying.
fn checkout_filter(r: &Repo, smudge: &str) {
    fs::write(r.root.join(".gitattributes"), "file filter=fixture\n").unwrap();
    r.git(&["add", ".gitattributes"]);
    r.commit("filter");
    r.git(&["config", "filter.fixture.smudge", smudge]);
}

#[test]
fn rechecks_source_spelling_after_checkout() {
    let r = Repo::new();
    r.git(&["config", "core.ignoreCase", "false"]);
    let rules = "/config/dev.local\n/config/sub/key.local\n/ok.local\n";
    include_rules(&r, rules, rules);
    fs::write(r.root.join("ok.local"), "unchanged").unwrap();
    let selected = |dir: &str| {
        let dir = r.root.join(dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("dev.local"), "selected").unwrap();
        fs::write(dir.join("sub/key.local"), "selected").unwrap();
    };
    selected("config");
    fs::create_dir_all(r.root.join("next/Sub")).unwrap();
    fs::write(r.root.join("next/Dev.local"), "unrelated leaf").unwrap();
    fs::write(r.root.join("next/Sub/key.local"), "unrelated parent").unwrap();
    // On case-sensitive volumes both spellings can coexist.
    let distinct = !r.root.join("next/dev.local").exists();
    if distinct {
        selected("next");
    }
    checkout_filter(
        &r,
        r#"cd "$FIXTURE" && mv config saved && mv next config && cat"#,
    );
    let out = r
        .phantom()
        .env("FIXTURE", &r.root)
        .args(["create", "exact"])
        .output()
        .unwrap();
    assert!(out.stderr.is_empty(), "{out:?}");
    let ws = PathBuf::from(checked(out).trim_end());
    assert!(r.root.join("saved").is_dir() && !r.root.join("next").exists());
    assert_eq!(fs::read(ws.join("ok.local")).unwrap(), b"unchanged");
    let copied: Vec<_> = ["config/Dev.local", "config/Sub/key.local"]
        .into_iter()
        .filter(|path| ws.join(path).exists())
        .collect();
    assert!(copied.is_empty(), "copied aliases: {copied:?}");
    if distinct {
        for path in ["config/dev.local", "config/sub/key.local"] {
            assert_eq!(fs::read(ws.join(path)).unwrap(), b"selected");
        }
    }
}

#[test]
fn rechecks_source_eligibility_after_checkout() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "/config/*.local\n/ok.local\n");
    let path = "config/dev.local";
    fs::create_dir(r.root.join("config")).unwrap();
    fs::write(r.root.join(path), "selected").unwrap();
    fs::write(r.root.join("ok.local"), "unchanged").unwrap();
    fs::create_dir(r.root.join("next")).unwrap();
    fs::write(r.root.join("next/.gitignore"), "!dev.local\n").unwrap();
    fs::write(r.root.join("next/dev.local"), "not ignored").unwrap();
    fs::write(r.root.join("next/new.local"), "not selected").unwrap();
    checkout_filter(
        &r,
        r#"cd "$FIXTURE" && mv config saved && mv next config && cat"#,
    );
    let status = || r.git(&["status", "--porcelain", "--ignored", "-uall", "--", path]);
    assert_eq!(status(), "!! config/dev.local");
    let out = r
        .phantom()
        .env("FIXTURE", &r.root)
        .args(["create", "refresh"])
        .output()
        .unwrap();
    assert!(out.stderr.is_empty(), "{out:?}");
    let ws = PathBuf::from(checked(out).trim_end());
    assert_eq!(status(), "?? config/dev.local");
    assert!(r.root.join(path).symlink_metadata().unwrap().is_file());
    assert_eq!(fs::read(r.root.join(path)).unwrap(), b"not ignored");
    assert_eq!(fs::read(ws.join("ok.local")).unwrap(), b"unchanged");
    assert!(!ws.join(path).exists());
    assert!(!ws.join("config/new.local").exists());
}

#[test]
fn reports_a_partial_copy_and_keeps_the_workspace_inspectable() {
    let r = Repo::new();
    include_rules(&r, "*.local\n", "*.local\n");
    fs::write(r.root.join("early.local"), "first").unwrap();
    fs::write(r.root.join("late.local"), "second").unwrap();
    checkout_filter(&r, r#"mv "$FIXTURE/late.local" "$FIXTURE/saved" && cat"#);
    let out = r
        .phantom()
        .env("FIXTURE", &r.root)
        .args(["create", "guarded", "--note", "inspect", "--json"])
        .output()
        .unwrap();
    assert_eq!(fs::read(r.root.join("saved")).unwrap(), b"second");
    assert_eq!(out.status.code(), Some(4), "{out:?}");
    assert!(out.stdout.is_empty());
    let error: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
    let message = error["error"].as_str().unwrap();
    assert!(message.contains(".worktreeinclude") && message.contains("phantom show guarded"));
    assert!(!message.contains("second"));
    let ws = PathBuf::from(r.ok(&["path", "guarded"]));
    assert_eq!(fs::read(ws.join("early.local")).unwrap(), b"first");
    assert_eq!(r.ok(&["note", "guarded"]), "inspect");
    assert_removal_refused(&r);
}

#[test]
fn copies_block_removal_even_before_they_are_edited() {
    let r = Repo::new();
    include_rules(&r, ".env\n", ".env\n");
    fs::write(r.root.join(".env"), "initial").unwrap();
    let ws = PathBuf::from(r.ok(&["create", "guarded", "--note", "local setup"]));
    let name = r.ok(&["exec", "guarded", "--", "git", "branch", "--show-current"]);
    let head = r.git(&["rev-parse", &name]);
    let copy = ws.join(".env");
    assert_eq!(fs::read(&copy).unwrap(), b"initial");
    assert_removal_refused(&r);
    assert_eq!(fs::read(&copy).unwrap(), b"initial");
    fs::write(&copy, "edited").unwrap();
    assert_removal_refused(&r);
    assert_eq!(r.ok(&["note", "guarded"]), "local setup");
    assert_eq!(fs::read(&copy).unwrap(), b"edited");
    assert_eq!(fs::read(r.root.join(".env")).unwrap(), b"initial");
    fs::rename(copy, r.home.path().join("saved")).unwrap();
    r.ok(&["remove", "guarded", "--dry-run"]);
    r.ok(&["remove", "guarded"]);
    assert!(!ws.exists());
    assert_eq!(r.git(&["rev-parse", &name]), head);
}
