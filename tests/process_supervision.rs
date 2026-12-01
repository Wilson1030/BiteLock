// CHANGED: Exercise the private supervisor directly until product wiring lands.
#[path = "../src/process.rs"]
mod process;

use process::{run, Error, Invocation, Outcome, Output, Report};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

const MOCK: &str = r#"
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

fn heartbeat(path: &Path) {
    let mut file = OpenOptions::new().create(true).append(true).open(path).unwrap();
    loop {
        file.write_all(b".").unwrap();
        thread::sleep(Duration::from_millis(15));
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args[0].as_str() {
        "argv" => {
            assert!(env::var_os("PATH").is_none());
            assert_eq!(env::var("BITELOCK_PROC_FIXTURE").unwrap(), "value; literal");
            assert_eq!(fs::canonicalize(env::current_dir().unwrap()).unwrap(), fs::canonicalize(&args[1]).unwrap());
            assert_eq!(io::stdin().read(&mut [0]).unwrap(), 0);
            print!("{:?}", &args[2..]);
            eprint!("separate");
        }
        "bytes" => io::stdout().write_all(&vec![b'x'; args[1].parse().unwrap()]).unwrap(),
        "blank" => print!(" \n\t"),
        "invalid" => io::stdout().write_all(&[0xff]).unwrap(),
        "large" => {
            io::stdout().write_all(b"stdout prefix").unwrap();
            io::stdout().write_all(&vec![b'o'; 256 * 1024]).unwrap();
            io::stderr().write_all(b"stderr prefix").unwrap();
            io::stderr().write_all(&vec![b'e'; 256 * 1024]).unwrap();
            std::process::exit(17);
        }
        "heartbeat" => heartbeat(Path::new(&args[1])),
        "join" => {
            let status = Command::new(env::current_exe().unwrap()).args(["mark", &args[1]]).status().unwrap();
            assert!(status.success());
            print!("joined");
        }
        "timeout" | "early" => {
            let _child = Command::new(env::current_exe().unwrap())
                .args(["heartbeat", &args[1]])
                .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
                .spawn().unwrap();
            while !Path::new(&args[1]).exists() {
                thread::sleep(Duration::from_millis(5));
            }
            if args[0] == "timeout" {
                heartbeat(&Path::new(&args[1]).with_extension("root"));
            }
        }
        "mark" => fs::write(&args[1], b"started").unwrap(),
        #[cfg(unix)]
        "ignore-term" => {
            unsafe extern "C" { fn signal(number: i32, handler: extern "C" fn(i32)) -> *const (); }
            extern "C" fn ignore(_: i32) {}
            // SIGTERM is 15 on Linux and macOS.
            unsafe { signal(15, ignore); }
            heartbeat(Path::new(&args[1]));
        }
        _ => panic!("unexpected fixture command"),
    }
}
"#;

struct Fixture {
    temp: TempDir,
    exe: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("fixture.rs");
        let exe = temp
            .path()
            .join(format!("mock process{}", std::env::consts::EXE_SUFFIX));
        fs::write(&source, MOCK).unwrap();
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        let build = Command::new(rustc)
            .args(["--crate-name", "process_fixture", "--edition=2021"])
            .arg(&source)
            .arg("-o")
            .arg(&exe)
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{}",
            String::from_utf8_lossy(&build.stderr)
        );
        Self { temp, exe }
    }

    fn run(
        &self,
        args: &[OsString],
        output: Output<'_>,
        timeout: u64,
        cancelled: &AtomicBool,
    ) -> Result<Report, Error> {
        run(
            Invocation {
                program: &self.exe,
                cwd: self.temp.path(),
                args,
                env: &[
                    ("PATH".into(), None),
                    (
                        "BITELOCK_PROC_FIXTURE".into(),
                        Some("value; literal".into()),
                    ),
                ],
            },
            output,
            Duration::from_secs(timeout),
            cancelled,
        )
    }

    fn path(&self, name: &str) -> PathBuf {
        self.temp.path().join(name)
    }
}

#[test]
fn literal_argv_working_directory_environment_and_eof() {
    let fixture = Fixture::new();
    let input = [
        "",
        "a b; & | $*!?^%",
        "quote\" in \"argument",
        "end\\\\",
        "\\\"",
        "雪",
    ];
    let args = ["argv".into(), fixture.temp.path().as_os_str().to_owned()]
        .into_iter()
        .chain(input.map(OsString::from))
        .collect::<Vec<_>>();
    let report = fixture
        .run(&args, Output::Scout, 5, &AtomicBool::new(false))
        .unwrap();
    assert!(matches!(report.outcome, Outcome::Exited(status) if status.success()));
    assert_eq!(report.stdout, format!("{input:?}").as_bytes());
    assert_eq!(report.stderr, b"separate");
}

#[test]
fn scout_stdout_byte_limit_and_text_validation() {
    let fixture = Fixture::new();
    for size in [1, 1023, 1024, 65536] {
        let args = ["bytes".into(), size.to_string().into()];
        let report = fixture
            .run(&args, Output::Scout, 5, &AtomicBool::new(false))
            .unwrap();
        match size {
            1 | 1023 => {
                assert!(matches!(report.outcome, Outcome::Exited(status) if status.success()))
            }
            _ => assert!(matches!(report.outcome, Outcome::StdoutLimit)),
        }
        assert_eq!(report.stdout, vec![b'x'; size.min(1023)]);
    }
    for args in [["bytes", "0"], ["blank", ""], ["invalid", ""]] {
        let report = fixture
            .run(
                &args.map(OsString::from),
                Output::Scout,
                5,
                &AtomicBool::new(false),
            )
            .unwrap();
        assert!(matches!(report.outcome, Outcome::InvalidScoutOutput));
    }
}

#[test]
fn streams_separate_full_logs_and_bounded_diagnostic_tails() {
    let fixture = Fixture::new();
    let (stdout, stderr) = (fixture.path("out.log"), fixture.path("err.log"));
    let output = Output::Logs {
        stdout: &stdout,
        stderr: &stderr,
    };
    let report = fixture
        .run(&["large".into()], output, 5, &AtomicBool::new(false))
        .unwrap();
    assert!(matches!(report.outcome, Outcome::Exited(status) if status.code() == Some(17)));
    assert_eq!(report.stdout, vec![b'o'; 4096]);
    assert_eq!(report.stderr, vec![b'e'; 4096]);
    assert_eq!(
        fs::read(stdout).unwrap(),
        [b"stdout prefix".as_slice(), &vec![b'o'; 256 * 1024]].concat()
    );
    assert_eq!(
        fs::read(stderr).unwrap(),
        [b"stderr prefix".as_slice(), &vec![b'e'; 256 * 1024]].concat()
    );
}

#[test]
fn failed_log_setup_and_precancellation_prevent_execution() {
    let fixture = Fixture::new();
    let marker = fixture.path("started");
    let args = ["mark".into(), marker.clone().into_os_string()];
    let stderr = fixture.path("existing.log");
    fs::write(&stderr, b"saved").unwrap();
    let error = fixture
        .run(
            &args,
            Output::Logs {
                stdout: &fixture.path("out.log"),
                stderr: &stderr,
            },
            5,
            &AtomicBool::new(false),
        )
        .unwrap_err();
    assert!(
        matches!(error, Error::Setup(reason) if reason.kind() == std::io::ErrorKind::AlreadyExists)
    );
    assert_eq!(fs::read(stderr).unwrap(), b"saved");
    assert!(!marker.exists());
    let report = fixture
        .run(&args, Output::Scout, 5, &AtomicBool::new(true))
        .unwrap();
    assert!(matches!(report.outcome, Outcome::Cancelled));
    assert!(!marker.exists());
}

fn assert_stopped(heartbeat: &Path) {
    let initial = fs::metadata(heartbeat).unwrap().len();
    thread::sleep(Duration::from_millis(150));
    assert_eq!(
        fs::metadata(heartbeat).unwrap().len(),
        initial,
        "heartbeat continued after return"
    );
}

#[test]
fn timeout_terminates_leader_and_descendant() {
    let fixture = Fixture::new();
    let heartbeat = fixture.path("heartbeat");
    let args = ["timeout".into(), heartbeat.clone().into_os_string()];
    let start = Instant::now();
    let report = fixture
        .run(&args, Output::Scout, 2, &AtomicBool::new(false))
        .unwrap();
    assert!(matches!(report.outcome, Outcome::Timeout));
    assert!(start.elapsed() < Duration::from_secs(7));
    assert_stopped(&heartbeat);
    assert_stopped(&heartbeat.with_extension("root"));
}

#[test]
fn cancellation_stops_an_active_tree() {
    let fixture = Fixture::new();
    let heartbeat = fixture.path("heartbeat");
    let args = ["timeout".into(), heartbeat.clone().into_os_string()];
    let cancelled = AtomicBool::new(false);
    thread::scope(|scope| {
        let waiter = scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(4);
            while !heartbeat.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            assert!(
                heartbeat.exists(),
                "descendant did not start before cancellation"
            );
            cancelled.store(true, Ordering::Relaxed);
        });
        let report = fixture.run(&args, Output::Scout, 5, &cancelled).unwrap();
        assert!(matches!(report.outcome, Outcome::Cancelled));
        waiter.join().unwrap();
    });
    assert_stopped(&heartbeat);
}

#[test]
fn exited_leader_with_live_descendant_fails_even_with_closed_pipes() {
    let fixture = Fixture::new();
    let heartbeat = fixture.path("heartbeat");
    let args = ["early".into(), heartbeat.clone().into_os_string()];
    let report = fixture
        .run(&args, Output::Scout, 5, &AtomicBool::new(false))
        .unwrap();
    assert!(matches!(report.outcome, Outcome::Descendants));
    assert_stopped(&heartbeat);
}

#[test]
fn leader_that_waits_for_its_child_can_succeed() {
    let fixture = Fixture::new();
    let marker = fixture.path("joined");
    let args = ["join".into(), marker.clone().into_os_string()];
    let report = fixture
        .run(&args, Output::Scout, 5, &AtomicBool::new(false))
        .unwrap();
    assert!(matches!(report.outcome, Outcome::Exited(status) if status.success()));
    assert_eq!(report.stdout, b"joined");
    assert_eq!(fs::read(marker).unwrap(), b"started");
}

#[cfg(unix)]
#[test]
fn timeout_force_kills_a_leader_that_ignores_term() {
    let fixture = Fixture::new();
    let heartbeat = fixture.path("heartbeat");
    let args = ["ignore-term".into(), heartbeat.clone().into_os_string()];
    let start = Instant::now();
    let report = fixture
        .run(&args, Output::Scout, 2, &AtomicBool::new(false))
        .unwrap();
    assert!(matches!(report.outcome, Outcome::Timeout));
    assert!(start.elapsed() >= Duration::from_millis(2800));
    assert!(start.elapsed() < Duration::from_secs(7));
    assert_stopped(&heartbeat);
}

#[cfg(unix)]
#[test]
fn executable_without_shebang_is_never_run_by_a_shell() {
    use std::os::unix::fs::PermissionsExt as _;

    let temp = tempfile::tempdir().unwrap();
    let program = temp.path().join("not-an-executable-format");
    fs::write(&program, b"echo started > marker\n").unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
    let error = run(
        Invocation {
            program: &program,
            cwd: temp.path(),
            args: &[],
            env: &[],
        },
        Output::Scout,
        Duration::from_secs(5),
        &AtomicBool::new(false),
    )
    .unwrap_err();
    assert!(matches!(error, Error::Setup(reason) if reason.raw_os_error() == Some(libc::ENOEXEC)));
    assert!(!temp.path().join("marker").exists());
}
