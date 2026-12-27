//! Use Git directly, never a shell or repository-supplied setup scripts.
use std::path::Path;
use std::process::Command;

use crate::{Error, Result};

pub(crate) fn command(dir: &Path, program: &std::ffi::OsStr) -> Command {
    let mut command = Command::new(program);
    command.current_dir(dir);
    for key in [
        "GIT_DIR",
        "GIT_COMMON_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_PREFIX",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_SHALLOW_FILE",
        "GIT_GRAFT_FILE",
        "GIT_CONFIG",
        "GIT_CONFIG_COUNT",
        "GIT_CONFIG_PARAMETERS",
    ] {
        command.env_remove(key);
    }
    command
}

pub(crate) fn run(dir: &Path, args: &[&str]) -> Result<String> {
    text(run_bytes(dir, args)?)
}

pub(crate) fn run_bytes(dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
    checked_bytes(git_command(dir), args)
}

pub(crate) fn probe(dir: &Path, args: &[&str]) -> Result<Option<String>> {
    probe_bytes(git_command(dir), args)?.map(text).transpose()
}

// Send one NUL-delimited batch without shell quoting, pathspec magic, argv
// limits or a pipe that could deadlock while Git writes its response.
pub(crate) fn retain_ignored(dir: &Path, paths: &mut Vec<std::path::PathBuf>) -> Result<()> {
    use std::io::{BufWriter, Seek, Write};
    use std::os::unix::ffi::OsStrExt;
    if paths.is_empty() {
        return Ok(());
    }
    let mut input = tempfile::tempfile_in(dir)?;
    {
        let mut writer = BufWriter::new(&input);
        for path in paths.iter() {
            writer.write_all(b"./")?;
            writer.write_all(path.as_os_str().as_bytes())?;
            writer.write_all(b"\0")?;
        }
        writer.flush()?;
    }
    input.rewind()?;
    let mut git = git_command(dir);
    git.stdin(input);
    // The caller already excludes tracked paths and gitlinks. --no-index
    // keeps a literal wildcard in a filename from matching a tracked path.
    let raw =
        probe_bytes(git, &["check-ignore", "--no-index", "-z", "--stdin"])?.unwrap_or_default();
    let ignored: std::collections::HashSet<_> = raw
        .split(|&b| b == 0)
        .filter_map(|path| path.strip_prefix(b"./"))
        .collect();
    paths.retain(|p| ignored.contains(p.as_os_str().as_bytes()));
    Ok(())
}

// A clean stat cache can hide same-size edits with restored mtimes. Start
// with HEAD and no stat data so Git compares content using its own filters.
pub(crate) fn tracked_files_changed(dir: &Path) -> Result<bool> {
    use std::os::unix::fs::PermissionsExt;
    // A private sibling stays outside the checkout even if TMPDIR points into it.
    let parent = dir
        .parent()
        .ok_or_else(|| Error::Refused("Invalid workspace path".into()))?;
    let tmp = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(parent)?;
    let index = tmp.path().join("index");
    let run = |args: &[&str]| {
        let mut git = git_command(dir);
        git.env("GIT_INDEX_FILE", &index).args([
            "--no-optional-locks",
            "-c",
            "core.splitIndex=false",
            "-c",
            "core.untrackedCache=false",
            "-c",
            "core.ignoreStat=false",
            "-c",
            "core.ignoreCase=false",
            "-c",
            "core.sparseCheckout=false",
            "-c",
            "index.sparse=false",
        ]);
        checked_bytes(git, args)
    };
    run(&["read-tree", "HEAD"])?;
    Ok(!run(&[
        "status",
        "--porcelain=v1",
        "--untracked-files=no",
        "--ignore-submodules=none",
    ])?
    .is_empty())
}

fn text(stdout: Vec<u8>) -> Result<String> {
    let mut text = String::from_utf8(stdout)
        .map_err(|_| Error::Invalid("Git returned non-UTF-8 data".into()))?;
    if text.ends_with('\n') {
        text.pop();
    }
    Ok(text)
}

fn git_command(dir: &Path) -> Command {
    let mut git = command(dir, "git".as_ref());
    git.args([
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "core.fsmonitor=false",
    ])
    .env("GIT_TERMINAL_PROMPT", "0");
    // Internal pathspecs are explicit; check-ignore even rejects a global
    // literal override. Leave the caller's environment intact for exec.
    git.env_remove("GIT_LITERAL_PATHSPECS")
        .env_remove("GIT_GLOB_PATHSPECS")
        .env_remove("GIT_NOGLOB_PATHSPECS")
        .env_remove("GIT_ICASE_PATHSPECS");
    git
}

fn checked_bytes(git: Command, args: &[&str]) -> Result<Vec<u8>> {
    probe_bytes(git, args)?.ok_or_else(|| Error::Git(format!("{} failed", args.join(" "))))
}

// Git uses exit 1 for absent refs/settings in quiet lookups.
fn probe_bytes(mut git: Command, args: &[&str]) -> Result<Option<Vec<u8>>> {
    let result = git.args(args).output()?;
    if result.status.code() == Some(1) && result.stderr.is_empty() {
        return Ok(None);
    }
    if !result.status.success() {
        return Err(Error::Git(
            String::from_utf8_lossy(&result.stderr)
                .trim_end()
                .to_owned(),
        ));
    }
    Ok(Some(result.stdout))
}
