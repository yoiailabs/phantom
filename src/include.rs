//! Copy selected local files once, when creating a workspace.
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rustix::fs::{mkdirat, openat, statat, AtFlags, FileType, Mode, OFlags, CWD};
use rustix::io::Errno;

use crate::{git, utf8, Error, Repository, Result};

const RULES: &str = ".worktreeinclude";
const MAX_RULE_BYTES: u64 = 64 * 1024;
const PRIMARY: &str = "phantom-primary.json";
const MAX_PRIMARY_BYTES: u64 = 16 * 1024;
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);

// Check the type before opening special files. NOFOLLOW and NONBLOCK also
// protect against a link or FIFO substituted between the two calls.
fn regular_file(dir: &File, name: &OsStr) -> io::Result<Option<File>> {
    let stat = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile {
        return Ok(None);
    }
    let file = File::from(openat(dir, name, READ, Mode::empty())?);
    Ok(file.metadata()?.is_file().then_some(file))
}

pub(crate) struct Primary {
    root: PathBuf,
    source: File,
}

impl Primary {
    fn ignored_untracked(&self) -> Result<Vec<u8>> {
        // Git uses a path, but copies are anchored to the original directory.
        let current = self.root.symlink_metadata()?;
        let original = self.source.metadata()?;
        if (current.dev(), current.ino()) != (original.dev(), original.ino()) {
            return Err(Error::Refused(
                "The primary checkout changed during creation".into(),
            ));
        }
        git::run_bytes(
            &self.root,
            &[
                "ls-files",
                "--others",
                "--ignored",
                "--exclude-standard",
                "-z",
            ],
        )
    }
}

pub(crate) fn remember(admin: &Path, primary: &Primary) -> Result<()> {
    let meta = primary.source.metadata()?;
    let mut tmp = tempfile::NamedTempFile::new_in(admin)?;
    serde_json::to_writer(&mut tmp, &(&primary.root, meta.dev(), meta.ino()))?;
    tmp.persist_noclobber(admin.join(PRIMARY))
        .map_err(|e| e.error)?;
    Ok(())
}

fn recorded_primary(repo: &Repository) -> Option<(PathBuf, u64, u64)> {
    let ws = repo.find(".").ok()?;
    let admin = directory(&repo.admin(&ws).ok()?).ok()?;
    let file = regular_file(&admin, OsStr::new(PRIMARY)).ok()??;
    let meta = file.metadata().ok()?;
    if meta.mode() & 0o077 != 0 || meta.uid() != admin.metadata().ok()?.uid() || meta.nlink() != 1 {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_PRIMARY_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_PRIMARY_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

// With --separate-git-dir, even a plausible first worktree entry may be
// unrelated. Only the primary itself or a validated workspace can name it.
pub(crate) fn primary(repo: &Repository, registered: &[u8]) -> Option<Primary> {
    if !registered.split(|&b| b == 0).nth(1)?.starts_with(b"HEAD ") {
        return None; // Bare repository or unknown listing.
    }
    let git_dir = git::run(&repo.root, &["rev-parse", "--absolute-git-dir"]).ok()?;
    if Path::new(&git_dir) == repo.common {
        return Some(Primary {
            root: repo.root.clone(),
            source: directory(&repo.root).ok()?,
        });
    }

    let (root, dev, ino) = recorded_primary(repo)?;
    if !root.is_absolute() || root.canonicalize().ok()?.as_os_str() != root.as_os_str() {
        return None;
    }
    // A replacement at the same path could even have a copy of the gitfile.
    let source = directory(&root).ok()?;
    let meta = source.metadata().ok()?;
    if (meta.dev(), meta.ino()) != (dev, ino) {
        return None;
    }
    // Resolve the marker from the trusted caller, not by running Git in a
    // potentially unrelated checkout. A linked worktree has its own git dir.
    let marker = root.join(".git");
    let kind = marker.symlink_metadata().ok()?;
    if !kind.is_file() && !kind.is_dir() {
        return None;
    }
    // The primary's Git directory must not itself redirect to another repo.
    let commondir = repo.common.join("commondir");
    if !matches!(commondir.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound) {
        return None;
    }
    let resolved = git::run(
        &repo.root,
        &["rev-parse", "--resolve-git-dir", utf8(&marker).ok()?],
    )
    .ok()?;
    if Path::new(&resolved) != repo.common {
        return None;
    }
    // Even with the original marker, core.worktree can redirect Git.
    let top = git::run(&root, &["rev-parse", "--show-toplevel"]).ok()?;
    (Path::new(&top) == root).then_some(Primary { root, source })
}

// Only Git's relative names, never pattern text, become filesystem paths.
// Copying a local .gitignore could unignore other files after our check.
fn safe_relative(name: &[u8]) -> bool {
    name.split(|&b| b == b'/').all(|part| {
        !matches!(part, b"" | b"." | b"..")
            && !part.eq_ignore_ascii_case(b".git")
            && !part.eq_ignore_ascii_case(b".gitignore")
    })
}

// The matcher extends gitignore with {a,b} alternatives. Keep braces literal
// so an include rule cannot silently select more files than Git would.
fn literal_braces(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if matches!(c, '{' | '}') {
            out.push('\\');
        }
        out.push(c);
        if c == '\\' {
            out.extend(chars.next());
        } else if c == '[' {
            // Preserve character classes, including a leading literal ']'.
            out.extend(chars.next_if(|c| matches!(c, '!' | '^')));
            out.extend(chars.next_if_eq(&']'));
            for member in chars.by_ref() {
                out.push(member);
                if member == ']' {
                    break;
                }
            }
        }
    }
    out
}

fn selected_by(rules: &Gitignore, path: &Path) -> bool {
    // A directory selection includes its files, but a negated subtree must
    // stay excluded even when a basename glob matches a file inside it.
    let mut selected = false;
    for entry in path.ancestors().take_while(|p| !p.as_os_str().is_empty()) {
        let m = rules.matched(entry, entry != path);
        if m.is_whitelist() {
            return false;
        }
        selected |= m.is_ignore();
    }
    selected
}

// Lookup can succeed through an alias. Only interpret the actual entry.
fn has_name(dir: &File, name: &OsStr) -> io::Result<bool> {
    for entry in rustix::fs::Dir::read_from(dir)? {
        if entry?.file_name().to_bytes() == name.as_bytes() {
            return Ok(true);
        }
    }
    Ok(false)
}

fn read_rules(root: &Path, source: &File) -> Result<Option<Gitignore>> {
    // Check identity without opening a possibly unrelated alias.
    let rules = match statat(source, RULES, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat) => stat,
        Err(Errno::NOENT) => return Ok(None),
        Err(e) => return Err(io::Error::from(e).into()),
    };
    // With core.symlinks=false Git materializes a tracked symlink as a
    // regular file. Its link target is not a list of patterns.
    let spec = format!(":(icase){RULES}");
    let entries = git::run_bytes(root, &["ls-files", "--stage", "-z", "--", &spec])?;
    for entry in entries
        .split(|&b| b == 0)
        .filter(|e| e.starts_with(b"120000 "))
    {
        let refuse = || Error::Refused(format!("Refusing a tracked {RULES} symlink"));
        let name = entry.splitn(2, |&b| b == b'\t').nth(1).ok_or_else(refuse)?;
        // The pathspec also matches descendants. Never resolve those paths.
        if !name.eq_ignore_ascii_case(RULES.as_bytes()) {
            continue;
        }
        if name != RULES.as_bytes() {
            match statat(source, OsStr::from_bytes(name), AtFlags::SYMLINK_NOFOLLOW) {
                Ok(s) if (s.st_dev, s.st_ino) != (rules.st_dev, rules.st_ino) => continue,
                Err(Errno::NOENT) => continue,
                _ => (),
            }
        }
        return Err(refuse());
    }
    if !has_name(source, OsStr::new(RULES))? {
        return Ok(None);
    }
    let Some(file) = regular_file(source, OsStr::new(RULES))? else {
        return Err(Error::Refused(format!(
            "Expected a regular {RULES} file, not a symlink or special file"
        )));
    };
    let mut contents = Vec::new();
    file.take(MAX_RULE_BYTES + 1).read_to_end(&mut contents)?;
    let contents = std::str::from_utf8(&contents)
        .ok()
        .filter(|s| s.len() as u64 <= MAX_RULE_BYTES && !s.contains('\0'))
        .ok_or_else(|| {
            Error::Invalid(format!("Expected UTF-8 {RULES} up to 64 KiB without NULs"))
        })?;
    let mut builder = GitignoreBuilder::new(".");
    builder.allow_unclosed_class(false);
    for (i, line) in contents.trim_start_matches('\u{feff}').lines().enumerate() {
        builder
            .add_line(None, &literal_braces(line))
            .map_err(|_| Error::Invalid(format!("Invalid {RULES} pattern on line {}", i + 1)))?;
    }
    let rules = builder
        .build()
        .map_err(|_| Error::Invalid(format!("Invalid {RULES} patterns")))?;
    Ok((rules.num_ignores() != 0).then_some(rules))
}

pub(crate) struct Includes {
    primary: Primary,
    files: Vec<PathBuf>,
}

pub(crate) fn prepare(repo: &Repository, primary: &Primary) -> Result<Option<Includes>> {
    let Primary { root, source } = primary;
    let Some(rules) = read_rules(root, source)? else {
        return Ok(None);
    };
    let ignored = primary.ignored_untracked()?;
    // A separate Git directory may be ignored under an ordinary name.
    let admin = repo.common.strip_prefix(root).ok();
    let files = ignored
        .split(|&b| b == 0)
        .filter(|name| safe_relative(name))
        .map(|name| Path::new(OsStr::from_bytes(name)))
        .filter(|path| !admin.is_some_and(|dir| path.starts_with(dir)))
        .filter(|path| selected_by(&rules, path))
        .map(Path::to_owned)
        .collect();
    Ok(Some(Includes {
        primary: Primary {
            root: root.clone(),
            source: source.try_clone()?,
        },
        files,
    }))
}

fn directory(path: &Path) -> io::Result<File> {
    Ok(openat(CWD, path, READ | OFlags::DIRECTORY, Mode::empty())?.into())
}

// A bare or separate Git directory has no .git child. Check only marker
// names, without following links or reading a nested repository's config.
fn git_boundary(dir: &File) -> io::Result<bool> {
    let has = |name: &str| match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(e) => Err(io::Error::from(e)),
    };
    if has(".git")? {
        return Ok(true);
    }
    Ok(has("HEAD")? && (has("commondir")? || (has("objects")? && has("refs")?)))
}

// Read each parent's actual names once after checkout, on both sides of
// the copy. Remember our own creations in the destination as we go.
type DirectoryNames = HashMap<(u64, u64), HashSet<OsString>>;

#[derive(Clone, Copy)]
enum Side {
    Source,
    Destination,
}

fn ensure_child(
    dir: &File,
    part: &OsStr,
    cache: &mut DirectoryNames,
    side: Side,
) -> io::Result<bool> {
    use std::collections::hash_map::Entry;

    let meta = dir.metadata()?;
    let names = match cache.entry((meta.dev(), meta.ino())) {
        Entry::Occupied(e) => e.into_mut(),
        Entry::Vacant(e) => {
            let mut names = HashSet::new();
            for entry in rustix::fs::Dir::read_from(dir)? {
                names.insert(OsStr::from_bytes(entry?.file_name().to_bytes()).to_owned());
            }
            e.insert(names)
        }
    };
    if names.contains(part) {
        return Ok(true);
    }
    if matches!(side, Side::Source) {
        // A lookup that succeeds under another spelling is a non-match.
        // A genuinely missing source must still report an incomplete copy.
        statat(dir, part, AtFlags::SYMLINK_NOFOLLOW)?;
        return Ok(false);
    }
    match mkdirat(dir, part, Mode::RWXU) {
        Ok(()) => {
            names.insert(part.to_owned());
            Ok(true)
        }
        // A different spelling already resolves here. Don't reuse it.
        Err(Errno::EXIST) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

// Anchor every step to an open directory. Checking a joined path and then
// copying it would still follow a link swapped in at an intermediate step.
fn parent(
    root: &File,
    path: &Path,
    dirs: &mut DirectoryNames,
    side: Side,
) -> io::Result<Option<File>> {
    let mut dir = root.try_clone()?;
    for part in path.parent().into_iter().flat_map(Path::iter) {
        if !ensure_child(&dir, part, dirs, side)? {
            return Ok(None);
        }
        let next = openat(&dir, part, READ | OFlags::DIRECTORY, Mode::empty());
        dir = match next {
            Ok(fd) => fd.into(),
            Err(Errno::NOTDIR | Errno::LOOP) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        if git_boundary(&dir)? {
            return Ok(None);
        }
    }
    Ok(Some(dir))
}

fn copy_one(
    source: &File,
    target: &File,
    path: &Path,
    ignored: &HashSet<&[u8]>,
    dirs: &mut DirectoryNames,
) -> io::Result<()> {
    let Some(name) = path.file_name() else {
        return Ok(());
    };
    let Some(dir) = parent(source, path, dirs, Side::Source)? else {
        return Ok(());
    };
    // Git also omits vanished files. Check the name first so those still
    // report an incomplete copy, but never open an ineligible source.
    if !ensure_child(&dir, name, dirs, Side::Source)?
        || !ignored.contains(path.as_os_str().as_bytes())
    {
        return Ok(());
    }
    let Some(mut from) = regular_file(&dir, name)? else {
        return Ok(());
    };
    let Some(dest) = parent(target, path, dirs, Side::Destination)? else {
        return Ok(());
    };
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    use std::os::unix::fs::PermissionsExt;
    let mode = if from.metadata()?.permissions().mode() & 0o100 != 0 {
        Mode::RWXU
    } else {
        Mode::RUSR | Mode::WUSR
    };
    let mut to = match openat(&dest, name, flags, mode) {
        Ok(fd) => File::from(fd),
        Err(Errno::EXIST) => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    io::copy(&mut from, &mut to)?;
    Ok(())
}

fn available_paths(target: &File, index: &[u8], paths: Vec<PathBuf>) -> io::Result<Vec<PathBuf>> {
    let mut tracked = HashSet::new();
    for entry in index.split_inclusive(|&b| b == 0) {
        // Require ordinary cached entries. A skip-worktree (S) entry can
        // hide an alias or a .gitignore missing from check-ignore --no-index.
        let [b'H', b' ', name @ .., 0] = entry else {
            return Ok(Vec::new());
        };
        tracked.insert(Path::new(OsStr::from_bytes(name)));
    }
    let dirs: HashSet<_> = tracked.iter().flat_map(|p| p.ancestors().skip(1)).collect();
    let mut available = Vec::new();
    for path in paths {
        // Never shadow tracked files or gitlinks. Even an empty submodule
        // looks like an ordinary directory on disk.
        if dirs.contains(path.as_path()) || path.ancestors().any(|p| tracked.contains(p)) {
            continue;
        }
        // The first component outside the indexed directories must be
        // absent. An existing one may alias a gitlink or symlink under a
        // different spelling (case, Unicode normalization, etc.).
        let first_new = path
            .ancestors()
            .take_while(|p| !p.as_os_str().is_empty() && !dirs.contains(p))
            .last();
        if let Some(first) = first_new {
            match statat(target, first, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(_) => continue,
                Err(Errno::NOENT) => available.push(path),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(available)
}

// A new name must keep the spelling Git checked. Test distinct components
// without file contents or writes to the final paths. ASCII names already
// passed safe_relative; ensure_child handles directory case collisions.
fn retain_exact_names(workspace: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    use rustix::fs::unlinkat;

    let names: HashSet<_> = paths
        .iter()
        .flat_map(|p| p.iter())
        .filter(|name| !name.as_bytes().is_ascii())
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    let scratch = tempfile::tempdir_in(workspace)?;
    let dir = directory(scratch.path())?;
    for reserved in [".git", ".gitignore"] {
        mkdirat(&dir, reserved, Mode::RWXU)?;
    }
    let mut skipped = HashSet::new();
    for name in names {
        match mkdirat(&dir, name, Mode::RWXU) {
            Ok(()) => {
                if !has_name(&dir, name)? {
                    skipped.insert(name.to_owned());
                }
                unlinkat(&dir, name, AtFlags::REMOVEDIR)?;
            }
            Err(Errno::EXIST) => {
                skipped.insert(name.to_owned());
            }
            Err(e) => return Err(e.into()),
        }
    }
    paths.retain(|p| !p.iter().any(|part| skipped.contains(part)));
    scratch.close()
}

impl Includes {
    pub(crate) fn copy_to(self, workspace: &Path) -> Result<()> {
        if self.files.is_empty() {
            return Ok(());
        }
        let target = directory(workspace)?;
        let index = git::run_bytes(workspace, &["ls-files", "--cached", "-t", "-z"])?;
        let mut files = available_paths(&target, &index, self.files)?;
        // The base may have different ignore rules. Don't turn a local secret
        // into a visible untracked file that an agent could accidentally stage.
        git::retain_ignored(workspace, &mut files)?;
        retain_exact_names(workspace, &mut files)?;
        if files.is_empty() {
            return Ok(());
        }
        // Checkout filters can change the primary's ignore rules or index.
        let current = self.primary.ignored_untracked()?;
        let ignored: HashSet<_> = current.split(|&b| b == 0).collect();
        let mut dirs = DirectoryNames::new();
        for path in files {
            copy_one(&self.primary.source, &target, &path, &ignored, &mut dirs)?;
        }
        Ok(())
    }
}

#[test]
fn copy_uses_the_directory_spelling_checked_by_git() {
    use std::fs;

    // Feed the two names a case-sensitive source would report, even when
    // the fixture and the destination share a case-insensitive volume.
    let source = tempfile::tempdir().unwrap();
    let names = [
        "A/one.local",
        "a/two.local",
        "A/three.local",
        "café.local",
        "café/test.local",
    ];
    for path in names {
        let file = source.path().join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, path).unwrap();
    }
    let dest = tempfile::tempdir().unwrap();
    let ws = dest.path();
    for root in [source.path(), ws] {
        git::run(root, &["init", "-q", "--template=", "-b", "main"]).unwrap();
        fs::create_dir_all(root.join(".git/info")).unwrap();
        git::run(root, &["config", "core.ignoreCase", "false"]).unwrap();
        git::run(root, &["config", "core.precomposeUnicode", "false"]).unwrap();
        git::run(root, &["config", "core.excludesFile", "/dev/null"]).unwrap();
        fs::write(root.join(".git/info/exclude"), names.join("\n")).unwrap();
    }
    Includes {
        primary: Primary {
            root: source.path().to_owned(),
            source: directory(source.path()).unwrap(),
        },
        files: names.map(PathBuf::from).into(),
    }
    .copy_to(ws)
    .unwrap();

    assert_eq!(
        git::run(ws, &["status", "--porcelain", "-uall"]).unwrap(),
        ""
    );
    assert_eq!(git::run(ws, &["add", "--dry-run", "-A"]).unwrap(), "");
    assert!(!ws.join("A/two.local").exists());
    for path in ["A/one.local", "A/three.local"] {
        assert_eq!(fs::read(ws.join(path)).unwrap(), path.as_bytes());
    }
    if !ws.join("a/one.local").exists() {
        assert_eq!(fs::read(ws.join(names[1])).unwrap(), names[1].as_bytes());
    }
    // A matching spelling must still copy; different spellings are non-matches.
    if fs::read_dir(source.path())
        .unwrap()
        .any(|e| e.unwrap().file_name() == "café.local")
    {
        for path in &names[3..] {
            assert_eq!(fs::read(ws.join(path)).unwrap(), path.as_bytes());
        }
    }
}
