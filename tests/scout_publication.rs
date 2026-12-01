// CHANGED: Exercise Scout end to end without the downstream CLI registration.
#[allow(dead_code)]
#[path = "../src/process.rs"]
mod process;
#[path = "../src/scout.rs"]
mod scout;

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use tempfile::TempDir;

const MOCK: &str = r#"
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::Path;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    assert_eq!(args.len(), 2);
    assert_eq!(args[1], "literal with spaces; 雪");
    assert_eq!(fs::read("nested/input.txt").unwrap(), b"committed\n");
    assert_eq!(fs::read("binary").unwrap(), [0, 0xff, 0x0d, 0x0a]);
    assert!(fs::metadata("nested/input.txt").unwrap().permissions().readonly());
    #[cfg(unix)]
    assert!(fs::metadata(".").unwrap().permissions().readonly());
    for absent in [".git", ".project", "unstaged", "outside"] {
        assert!(!Path::new(absent).exists());
    }
    eprintln!("cwd={}", env::current_dir().unwrap().display());
    match args[0].as_str() {
        "one" => print!("x"),
        "max" => print!("{}!", "é".repeat(511)),
        "large" => print!("{}", "é".repeat(512)),
        "empty" => (),
        "blank" => print!(" \n\t"),
        "invalid" => io::stdout().write_all(&[0xff]).unwrap(),
        "failure" => {
            print!("unpublishable");
            std::process::exit(7);
        }
        "mutate" => {
            let file = fs::write("nested/input.txt", "changed");
            let directory = fs::create_dir("review-notes");
            if file.is_ok() || directory.is_ok() {
                print!("snapshot changed");
            } else {
                eprintln!("both writes denied");
                print!("snapshot unchanged");
            }
        }
        "permission" => {
            let file = "nested/input.txt";
            let mut permissions = fs::metadata(file).unwrap().permissions();
            #[cfg(windows)]
            permissions.set_readonly(false);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                permissions.set_mode(permissions.mode() | 0o200);
            }
            fs::set_permissions(file, permissions).unwrap();
            print!("permissions changed");
        }
        _ => panic!("unexpected fixture argument"),
    }
}
"#;

struct Fixture {
    dir: TempDir,
    repo: PathBuf,
    git: PathBuf,
    exe: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        fs::create_dir(&repo).unwrap();
        let name = format!("git{}", std::env::consts::EXE_SUFFIX);
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .filter(|path| path.is_absolute())
            .map(|path| path.join(&name))
            .find(|path| path.is_file())
            .expect("Git on an absolute PATH entry");
        let exe = dir
            .path()
            .join(format!("scout tool{}", std::env::consts::EXE_SUFFIX));
        let source = dir.path().join("mock.rs");
        fs::write(&source, MOCK).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let mut build = Command::new(rustc);
        build
            .args(["--crate-name", "scout_mock", "--edition=2021"])
            .arg(source)
            .arg("-o")
            .arg(&exe);
        checked(&mut build);
        let fixture = Self {
            dir,
            repo,
            git,
            exe,
        };
        fixture.git(&["init", "-q"]);
        fs::create_dir_all(fixture.repo.join("source/nested")).unwrap();
        fs::create_dir(fixture.repo.join(".project")).unwrap();
        fs::write(
            fixture.repo.join(".gitattributes"),
            b"*.txt text eol=crlf\n",
        )
        .unwrap();
        fs::write(fixture.repo.join("source/nested/input.txt"), b"committed\n").unwrap();
        fs::write(fixture.repo.join("source/binary"), [0, 0xff, 0x0d, 0x0a]).unwrap();
        fs::write(fixture.repo.join("outside"), b"outside subtree").unwrap();
        fixture.git(&["add", "."]);
        fixture.git(&["commit", "-qm", "fixture"]);
        fs::write(fixture.repo.join("source/nested/input.txt"), b"staged\n").unwrap();
        fixture.git(&["add", "source/nested/input.txt"]);
        fs::write(fixture.repo.join("source/nested/input.txt"), b"worktree\n").unwrap();
        fs::write(fixture.repo.join("source/unstaged"), b"untracked").unwrap();
        fixture
    }

    fn git(&self, args: &[&str]) -> Vec<u8> {
        let mut command = Command::new(&self.git);
        command
            .current_dir(&self.repo)
            .args([
                "-c",
                "user.name=Scout Test",
                "-c",
                "user.email=scout@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args);
        checked(&mut command)
    }

    fn brief(&self) -> PathBuf {
        self.repo.join(".project/BRIEF.md")
    }

    fn run(
        &self,
        mode: &str,
        target: &str,
        write_access: bool,
    ) -> std::io::Result<scout::Published> {
        let args = [OsString::from(mode), "literal with spaces; 雪".into()];
        scout::run(scout::Request {
            repo: &self.repo,
            target: Path::new(target),
            git: &self.git,
            program: &self.exe,
            args: &args,
            env: &[],
            write_access,
            timeout: Duration::from_secs(5),
            cancelled: &AtomicBool::new(false),
        })
    }

    fn assert_no_residue(&self) {
        let prefix = format!(".bitelock-scout-{}-", std::process::id());
        for parent in [std::env::temp_dir(), self.repo.join(".project")] {
            for entry in fs::read_dir(parent).unwrap() {
                assert!(!entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(&prefix));
            }
        }
    }
}

fn checked(command: &mut Command) -> Vec<u8> {
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn assert_published(fixture: &Fixture, mode: &str, expected: &[u8]) {
    let published = fixture.run(mode, "source", false).unwrap();
    assert_eq!(
        published.commit,
        std::str::from_utf8(&fixture.git(&["rev-parse", "HEAD"]))
            .unwrap()
            .trim()
    );
    assert_eq!(fs::read(fixture.brief()).unwrap(), expected);
    let stderr = std::str::from_utf8(&published.stderr).unwrap();
    let cwd = Path::new(stderr.lines().next().unwrap().strip_prefix("cwd=").unwrap());
    assert!(cwd.is_absolute());
    assert!(!cwd.exists());
    assert!(!cwd.parent().unwrap().exists());
    fixture.assert_no_residue();
    println!(
        "published {} exact bytes at {} and confirmed removal of {cwd:?}",
        expected.len(),
        published.commit
    );
}

#[test]
fn committed_bytes_brief_boundaries_and_cleanup() {
    let fixture = Fixture::new();
    assert_published(&fixture, "one", b"x");
    let exact = format!("{}!", "é".repeat(511));
    assert_published(&fixture, "max", exact.as_bytes());
    for mode in ["large", "empty", "blank", "invalid", "failure"] {
        let error = fixture.run(mode, "source", false).unwrap_err();
        assert_eq!(fs::read(fixture.brief()).unwrap(), exact.as_bytes());
        fixture.assert_no_residue();
        println!("{mode} preserved all 1023 old bytes and left no fixture residue: {error}");
    }
    match fixture.run("mutate", "source", false) {
        Ok(report) => {
            assert!(String::from_utf8_lossy(&report.stderr).contains("both writes denied"));
            assert_eq!(fs::read(fixture.brief()).unwrap(), b"snapshot unchanged");
            println!("the OS denied both snapshot writes");
        }
        Err(error) => {
            assert!(error.to_string().contains("snapshot"), "{error}");
            assert_eq!(fs::read(fixture.brief()).unwrap(), exact.as_bytes());
            println!("snapshot mutation rejected and prior brief preserved: {error}");
        }
    }
    assert_eq!(
        fs::read(fixture.repo.join("source/nested/input.txt")).unwrap(),
        b"worktree\n"
    );
    fixture.assert_no_residue();
    let old = fs::read(fixture.brief()).unwrap();
    let error = fixture.run("permission", "source", false).unwrap_err();
    assert!(error.to_string().contains("writable entry"), "{error}");
    assert_eq!(fs::read(fixture.brief()).unwrap(), old);
    fixture.assert_no_residue();
    println!("permission-only mutation preserved the prior brief and left no fixture residue");
    check_unsafe_inputs(&fixture);
    check_committed_special_entries(&fixture);
    let fixture_root = fixture.dir.path().to_owned();
    fixture.dir.close().unwrap();
    assert!(!fixture_root.exists());
    println!("removed disposable fixture repository and mock tool at {fixture_root:?}");
}

fn check_unsafe_inputs(fixture: &Fixture) {
    let old = fs::read(fixture.brief()).unwrap();
    let linked = fixture.dir.path().join("linked-brief");
    fs::hard_link(fixture.brief(), &linked).unwrap();
    assert!(fixture
        .run("one", "source", false)
        .unwrap_err()
        .to_string()
        .contains("linked"));
    fs::remove_file(&linked).unwrap();
    assert!(fixture.run("one", "source", true).is_err());
    assert!(fixture.run("one", "SOURCE", false).is_err());
    assert!(fixture.run("one", "source/../source", false).is_err());
    assert!(fixture
        .run("one", fixture.repo.join("source").to_str().unwrap(), false)
        .is_err());
    let original = fixture.repo.join("original-source");
    let target = fixture.repo.join("source");
    fs::rename(&target, &original).unwrap();
    redirect(&original, &target);
    assert!(fixture
        .run("one", "source", false)
        .unwrap_err()
        .to_string()
        .contains("unsafe scout path"));
    fs::remove_dir(&target).unwrap_or_else(|_| fs::remove_file(&target).unwrap());
    fs::rename(original, target).unwrap();
    let project = fixture.repo.join(".project");
    let parked = fixture.repo.join("previous-project");
    fs::rename(&project, &parked).unwrap();
    redirect(&parked, &project);
    assert!(fixture
        .run("one", "source", false)
        .unwrap_err()
        .to_string()
        .contains("unsafe scout path"));
    fs::remove_dir(&project).unwrap_or_else(|_| fs::remove_file(&project).unwrap());
    fs::rename(parked, project).unwrap();
    fixture.assert_no_residue();
    assert_eq!(fs::read(fixture.brief()).unwrap(), old);
    println!("writable runner, target alias and redirection, brief parent redirection and linked brief were refused");
}

fn check_committed_special_entries(fixture: &Fixture) {
    let old = fs::read(fixture.brief()).unwrap();
    for (mode, revision) in [
        ("120000", "HEAD:source/nested/input.txt"),
        ("160000", "HEAD"),
    ] {
        let oid = fixture.git(&["rev-parse", revision]);
        let oid = std::str::from_utf8(&oid).unwrap().trim();
        let entry = format!("{mode},{oid},source/review-entry");
        fixture.git(&["update-index", "--add", "--cacheinfo", &entry]);
        fixture.git(&["commit", "-qm", "fixture special entry"]);
        let error = fixture.run("one", "source", false).unwrap_err();
        assert!(
            error.to_string().contains("unsupported scout Git entry"),
            "{error}"
        );
        assert_eq!(fs::read(fixture.brief()).unwrap(), old);
        fixture.assert_no_residue();
        println!("committed Git mode {mode} was refused and the old brief was preserved");
        fixture.git(&["update-index", "--force-remove", "source/review-entry"]);
    }
}

#[cfg(unix)]
fn redirect(original: &Path, target: &Path) {
    std::os::unix::fs::symlink(original, target).unwrap();
}

#[cfg(windows)]
fn redirect(original: &Path, target: &Path) {
    let mut command = Command::new("cmd.exe");
    command
        .args(["/D", "/C", "mklink", "/J"])
        .arg(target)
        .arg(original);
    checked(&mut command);
}
