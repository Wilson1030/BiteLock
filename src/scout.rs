// CHANGED: Private committed-source snapshot and brief publication.
use crate::process::{self, Invocation, Outcome, Output};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

const BRIEF: &str = "BRIEF.md";
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

pub(crate) struct Request<'a> {
    pub repo: &'a Path,
    // Routing resolves the invoked directory into an exact repository-relative path.
    pub target: &'a Path,
    pub git: &'a Path,
    pub program: &'a Path,
    pub args: &'a [OsString],
    pub env: &'a [(OsString, Option<OsString>)],
    pub write_access: bool,
    pub timeout: Duration,
    pub cancelled: &'a AtomicBool,
}

#[derive(Debug)]
pub(crate) struct Published {
    pub commit: String,
    pub stderr: Vec<u8>,
}

pub(crate) fn run(request: Request<'_>) -> io::Result<Published> {
    if request.write_access || !request.program.is_absolute() || !request.git.is_absolute() {
        return Err(invalid(
            "scout requires a read-only runner and resolved absolute tools",
        ));
    }
    let repo = request.repo.canonicalize()?;
    let git = Git {
        repo: &repo,
        program: request.git,
    };
    let top = git.text(&["rev-parse", "--show-toplevel"])?;
    if Path::new(&top).canonicalize()? != repo {
        return Err(invalid("scout root is not the invoking Git worktree root"));
    }
    let brief = Brief::new(&repo)?;
    let commit = git.oid(&["rev-parse", "--verify", "HEAD^{commit}"])?;
    let tree = git.target_tree(&commit, request.target)?;
    let temp_parent = std::env::temp_dir().canonicalize()?;
    if temp_parent.starts_with(&repo) {
        return Err(invalid(
            "scout temporary directory must be outside the repository",
        ));
    }
    let (container, owner) = new_container(&temp_parent)?;
    let snapshot = container.join("source");
    let result = match prepare_and_run(&request, &git, &tree, &snapshot, &owner) {
        Ok(report) => Ok(report),
        Err(RunError::Settled(error)) => Err(error),
        Err(RunError::Pending(error)) => {
            return Err(io::Error::other(Pending {
                error,
                container,
                _owner: owner,
            }));
        }
    };
    remove_container(&container, &owner).map_err(|error| {
        io::Error::other(format!(
            "scout cleanup failed at {}: {error}",
            container.display()
        ))
    })?;
    let report = result?;
    brief.publish(&report.stdout)?;
    Ok(Published {
        commit,
        stderr: report.stderr,
    })
}

#[derive(Debug)]
struct Pending {
    error: process::Error,
    container: PathBuf,
    _owner: OwnedPath,
}

impl std::fmt::Display for Pending {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}; snapshot retained at {}",
            self.error,
            self.container.display()
        )
    }
}

impl std::error::Error for Pending {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

enum RunError {
    Settled(io::Error),
    Pending(process::Error),
}

impl From<io::Error> for RunError {
    fn from(error: io::Error) -> Self {
        Self::Settled(error)
    }
}

fn prepare_and_run(
    request: &Request<'_>,
    git: &Git<'_>,
    tree: &str,
    snapshot: &Path,
    owner: &OwnedPath,
) -> Result<process::Report, RunError> {
    if request.program.canonicalize()?.starts_with(snapshot) {
        return Err(invalid("scout executable must be outside the snapshot").into());
    }
    populate(git, tree, snapshot)?;
    let before = fingerprint(snapshot)?;
    let invocation = Invocation {
        program: request.program,
        cwd: snapshot,
        args: request.args,
        env: request.env,
    };
    let report = process::run(
        invocation,
        Output::Scout,
        request.timeout,
        request.cancelled,
    )
    .map_err(|error| match error {
        process::Error::Cleanup { .. } => RunError::Pending(error),
        process::Error::Setup(_) => RunError::Settled(io::Error::other(error)),
    })?;
    if !matches!(report.outcome, Outcome::Exited(status) if status.success()) {
        return Err(io::Error::other(format!(
            "scout failed: {}; stderr: {:?}",
            report.outcome,
            String::from_utf8_lossy(&report.stderr)
        ))
        .into());
    }
    owner.verify(
        snapshot.parent().expect("snapshot has an owned parent"),
        true,
    )?;
    if fingerprint(snapshot)? != before {
        return Err(invalid("scout changed the source snapshot").into());
    }
    Ok(report)
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

struct Git<'a> {
    repo: &'a Path,
    program: &'a Path,
}

impl Git<'_> {
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(self.program);
        command
            .args(["--no-replace-objects", "-c", "protocol.allow=never", "-C"])
            .arg(self.repo)
            .args(args)
            .stdin(Stdio::null());
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("GIT_")
            {
                command.env_remove(name);
            }
        }
        command
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "");
        command
    }

    fn output(&self, mut command: Command, action: &str) -> io::Result<Vec<u8>> {
        let output = command.output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "scout Git {action} failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        Ok(output.stdout)
    }

    fn text(&self, args: &[&str]) -> io::Result<String> {
        let bytes = self.output(self.command(args), args[0])?;
        let text = std::str::from_utf8(&bytes).map_err(invalid_utf8)?;
        let text = text.strip_suffix('\n').unwrap_or(text);
        #[cfg(windows)]
        let text = text.strip_suffix('\r').unwrap_or(text);
        Ok(text.to_owned())
    }

    fn oid(&self, args: &[&str]) -> io::Result<String> {
        let oid = self.text(args)?;
        check_oid(&oid)?;
        Ok(oid)
    }

    fn target_tree(&self, commit: &str, target: &Path) -> io::Result<String> {
        let mut directory = self.repo.to_owned();
        let mut tree = self.oid(&["rev-parse", "--verify", &format!("{commit}^{{tree}}")])?;
        let target = target
            .to_str()
            .ok_or_else(|| invalid("invalid scout target encoding"))?;
        if matches!(target, "" | ".") {
            return Ok(tree);
        }
        let separator = |ch| ch == '/' || cfg!(windows) && ch == '\\';
        for name in target.split(separator) {
            check_name(name)?;
            // CHANGED: Reject a Git path alias even on a case-sensitive filesystem.
            let args = ["ls-tree", "-z", &tree];
            let entries = self.output(self.command(&args), args[0])?;
            tree = select_tree(&entries, name)?;
            directory.push(name);
            checked_metadata(&directory, true)?;
            if directory.canonicalize()? != directory {
                return Err(invalid("scout target uses a filesystem alias"));
            }
        }
        Ok(tree)
    }
}

fn invalid_utf8(error: std::str::Utf8Error) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, error)
}

fn check_oid(oid: &str) -> io::Result<()> {
    if !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(invalid("invalid Git object ID"));
    }
    Ok(())
}

fn records(bytes: &[u8]) -> impl Iterator<Item = io::Result<(&[u8], &[u8])>> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .map(|record| {
            let tab = record
                .iter()
                .position(|byte| *byte == b'\t')
                .ok_or_else(|| invalid("invalid Git tree record"))?;
            Ok((&record[..tab], &record[tab + 1..]))
        })
}

fn object(header: &[u8]) -> io::Result<(&str, &str)> {
    let (mode, oid) = std::str::from_utf8(header)
        .map_err(invalid_utf8)?
        .split_once(' ')
        .and_then(|(mode, rest)| rest.split_once(' ').map(|(_, oid)| (mode, oid)))
        .ok_or_else(|| invalid("invalid Git tree record header"))?;
    check_oid(oid)?;
    Ok((mode, oid))
}

fn select_tree(entries: &[u8], name: &str) -> io::Result<String> {
    let mut selected = None;
    let folded = name.to_lowercase();
    for record in records(entries) {
        let (header, raw) = record?;
        let Ok(actual) = std::str::from_utf8(raw) else {
            continue;
        };
        if actual.to_lowercase() != folded {
            continue;
        }
        let (mode, oid) = object(header)?;
        if actual != name || mode != "040000" || selected.is_some() {
            return Err(invalid(
                "scout target is a Git path alias or is not a regular tree",
            ));
        }
        selected = Some(oid.to_owned());
    }
    selected.ok_or_else(|| invalid("scout target directory is absent from the pinned commit"))
}

fn check_name(name: &str) -> io::Result<()> {
    let folded = name.to_lowercase();
    let stem = folded.split('.').next().unwrap_or_default().trim_end();
    let reserved = matches!(stem, "aux" | "con" | "nul" | "prn" | "conin$" | "conout$")
        || ["com", "lpt"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || reserved
        || matches!(folded.as_str(), ".git" | "git~1")
        || name.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{200c}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{206a}'..='\u{206f}' | '\u{feff}')
                || "<>:\"/\\|?*".contains(ch)
        })
    {
        return Err(invalid(format!("unsafe scout path component {name:?}")));
    }
    Ok(())
}

fn populate(git: &Git<'_>, tree: &str, root: &Path) -> io::Result<()> {
    fs::create_dir(root)?;
    let args = ["ls-tree", "-r", "-t", "-z", tree];
    let contents = git.output(git.command(&args), args[0])?;
    let mut names = HashSet::new();
    #[cfg(unix)]
    let mut directories = vec![root.to_owned()];
    for entry in records(&contents) {
        let (header, raw) = entry?;
        let relative = std::str::from_utf8(raw).map_err(invalid_utf8)?;
        for name in relative.split('/') {
            check_name(name)?;
        }
        if !names.insert(relative.to_lowercase()) {
            return Err(invalid("ambiguous scout snapshot paths"));
        }
        let destination = root.join(relative);
        let (mode, oid) = object(header)?;
        match mode {
            "040000" => {
                fs::create_dir(&destination)?;
                #[cfg(unix)]
                directories.push(destination);
            }
            "100644" | "100755" => {
                let file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&destination)?;
                let mut command = git.command(&["cat-file", "blob", oid]);
                command.stdout(file);
                git.output(command, "cat-file")?;
                make_read_only(&destination)?;
            }
            _ => return Err(invalid(format!("unsupported scout Git entry {relative:?}"))),
        }
    }
    #[cfg(unix)]
    for directory in directories.iter().rev() {
        make_read_only(directory)?;
    }
    Ok(())
}

fn redirected(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(unix)]
    metadata.file_type().is_symlink()
}

fn checked_metadata(path: &Path, directory: bool) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if redirected(&metadata)
        || !(if directory {
            metadata.is_dir()
        } else {
            metadata.is_file()
        })
    {
        return Err(invalid(format!("unsafe scout path {}", path.display())));
    }
    Ok(metadata)
}

fn make_read_only(path: &Path) -> io::Result<()> {
    let mut permissions = fs::symlink_metadata(path)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity(u64, u64);

// The open handle keeps the original object alive while the path is rechecked.
#[derive(Debug)]
struct OwnedPath {
    id: Identity,
    _handle: File,
}

impl OwnedPath {
    fn open(path: &Path, directory: bool) -> io::Result<Self> {
        checked_metadata(path, directory)?;
        let handle = open_node(path)?;
        let (id, links) = identity(&handle)?;
        if !directory && links != 1 {
            return Err(invalid(format!(
                "unsafe linked scout file {}",
                path.display()
            )));
        }
        Ok(Self {
            id,
            _handle: handle,
        })
    }

    fn verify(&self, path: &Path, directory: bool) -> io::Result<()> {
        if Self::open(path, directory)?.id != self.id || path.canonicalize()? != path {
            return Err(invalid(format!(
                "scout path ownership changed at {}",
                path.display()
            )));
        }
        Ok(())
    }
}

#[cfg(unix)]
fn open_node(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

#[cfg(windows)]
fn open_node(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

#[cfg(unix)]
fn identity(file: &File) -> io::Result<(Identity, u64)> {
    use std::os::unix::fs::MetadataExt;
    let metadata = file.metadata()?;
    Ok((Identity(metadata.dev(), metadata.ino()), metadata.nlink()))
}

#[cfg(windows)]
fn identity(file: &File) -> io::Result<(Identity, u64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // The handle stays open and the API writes into this initialized structure.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((
        Identity(info.dwVolumeSerialNumber.into(), index),
        info.nNumberOfLinks.into(),
    ))
}

#[cfg(unix)]
fn permission_bits(metadata: &Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    metadata.mode()
}

#[cfg(windows)]
fn permission_bits(metadata: &Metadata) -> u32 {
    use std::os::windows::fs::MetadataExt;
    metadata.file_attributes()
}

fn fingerprint(root: &Path) -> io::Result<[u8; 32]> {
    let mut digest = Sha256::new();
    let mut paths = vec![root.to_owned()];
    while let Some(path) = paths.pop() {
        let metadata = fs::symlink_metadata(&path)?;
        let directory = metadata.is_dir();
        if redirected(&metadata) || !(directory || metadata.is_file()) {
            return Err(invalid("unsupported file type in scout snapshot"));
        }
        if (!directory || cfg!(unix)) && !metadata.permissions().readonly() {
            return Err(invalid("writable entry in scout snapshot"));
        }
        let mut file = open_node(&path)?;
        let (id, links) = identity(&file)?;
        let relative = path
            .strip_prefix(root)
            .expect("snapshot walk stays inside root");
        let name = relative.as_os_str().as_encoded_bytes();
        digest.update((name.len() as u64).to_le_bytes());
        digest.update(name);
        digest.update([u8::from(directory)]);
        digest.update(permission_bits(&metadata).to_le_bytes());
        digest.update(id.0.to_le_bytes());
        digest.update(id.1.to_le_bytes());
        if directory {
            let mut children = children(&path)?;
            children.sort_unstable();
            paths.extend(children.into_iter().rev());
        } else {
            if links != 1 {
                return Err(invalid("linked file in scout snapshot"));
            }
            let mut content = Sha256::new();
            io::copy(&mut file, &mut content)?;
            digest.update(content.finalize());
        }
    }
    Ok(digest.finalize().into())
}

fn children(path: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_dir(path)?.map(|entry| Ok(entry?.path())).collect()
}

fn temporary_name() -> String {
    let serial = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    format!(".bitelock-scout-{}-{serial}.tmp", std::process::id())
}

fn new_container(parent: &Path) -> io::Result<(PathBuf, OwnedPath)> {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    for _ in 0..32 {
        let path = parent.join(temporary_name());
        match builder.create(&path) {
            Ok(()) => {
                return match OwnedPath::open(&path, true) {
                    Ok(owner) => Ok((path, owner)),
                    Err(error) => {
                        fs::remove_dir(&path)?;
                        Err(error)
                    }
                };
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(invalid(
        "could not allocate an exclusive scout temporary directory",
    ))
}

fn remove_container(path: &Path, owner: &OwnedPath) -> io::Result<()> {
    owner.verify(path, true)?;
    let mut paths = vec![path.to_owned()];
    while let Some(item) = paths.pop() {
        let metadata = fs::symlink_metadata(&item)?;
        if redirected(&metadata) {
            continue;
        }
        let mut permissions = metadata.permissions();
        #[cfg(unix)]
        if metadata.is_dir() {
            use std::os::unix::fs::PermissionsExt;
            permissions.set_mode(permissions.mode() | 0o700);
            fs::set_permissions(&item, permissions)?;
        }
        #[cfg(windows)]
        #[allow(clippy::permissions_set_readonly_false)] // Windows clears a file attribute.
        if metadata.is_file() && permissions.readonly() && identity(&open_node(&item)?)?.1 == 1 {
            permissions.set_readonly(false);
            fs::set_permissions(&item, permissions)?;
        }
        if metadata.is_dir() {
            paths.extend(children(&item)?);
        }
    }
    fs::remove_dir_all(path)
}

struct Brief {
    repo: PathBuf,
    repo_owner: OwnedPath,
    parent: PathBuf,
    parent_owner: OwnedPath,
    previous: Option<OwnedPath>,
}

impl Brief {
    fn new(repo: &Path) -> io::Result<Self> {
        let parent = repo.join(".project");
        let repo_owner = OwnedPath::open(repo, true)?;
        let parent_owner = OwnedPath::open(&parent, true)?;
        let previous = match OwnedPath::open(&parent.join(BRIEF), false) {
            Ok(owner) => Some(owner),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let brief = Self {
            repo: repo.to_owned(),
            repo_owner,
            parent,
            parent_owner,
            previous,
        };
        brief.verify()?;
        Ok(brief)
    }

    fn verify(&self) -> io::Result<()> {
        self.repo_owner.verify(&self.repo, true)?;
        self.parent_owner.verify(&self.parent, true)?;
        let destination = self.parent.join(BRIEF);
        match &self.previous {
            Some(owner) => owner.verify(&destination, false),
            None => match fs::symlink_metadata(destination) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(error),
                Ok(_) => Err(invalid("scout brief destination appeared during review")),
            },
        }
    }

    fn publish(self, bytes: &[u8]) -> io::Result<()> {
        self.verify()?;
        let path = self.parent.join(temporary_name());
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let verify_staging = |file: &File| {
            if OwnedPath::open(&path, false)?.id != identity(file)?.0 {
                return Err(invalid("scout brief staging path changed"));
            }
            Ok(())
        };
        let result = (|| {
            file.write_all(bytes)?;
            file.sync_all()?;
            self.verify()?;
            verify_staging(&file)?;
            fs::rename(&path, self.parent.join(BRIEF))
        })();
        if result.is_err() {
            self.repo_owner.verify(&self.repo, true)?;
            self.parent_owner.verify(&self.parent, true)?;
            verify_staging(&file)?;
            fs::remove_file(&path)?;
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brief_refuses_replaced_path_owners() {
        let fixture = tempfile::tempdir().unwrap();
        let repo = fixture.path().canonicalize().unwrap();
        let parent = repo.join(".project");
        let destination = parent.join(BRIEF);
        fs::create_dir(&parent).unwrap();
        fs::write(&destination, b"original").unwrap();
        let planned = Brief::new(&repo).unwrap();
        fs::rename(&destination, parent.join("preserved.md")).unwrap();
        fs::write(&destination, b"intervening brief").unwrap();
        assert!(planned.publish(b"new brief").is_err());
        assert_eq!(fs::read(&destination).unwrap(), b"intervening brief");
        assert_eq!(fs::read(parent.join("preserved.md")).unwrap(), b"original");

        fs::rename(&destination, parent.join("intervening.md")).unwrap();
        let planned = Brief::new(&repo).unwrap();
        let previous_parent = repo.join("previous-project");
        fs::rename(&parent, &previous_parent).unwrap();
        fs::create_dir(&parent).unwrap();
        let error = planned.publish(b"new brief").unwrap_err();
        assert!(error.to_string().contains("ownership changed"), "{error}");
        assert!(!destination.exists());
        assert_eq!(
            fs::read(previous_parent.join("intervening.md")).unwrap(),
            b"intervening brief"
        );
        println!("replaced brief and parent identities were refused before staging");
    }
}
