// CHANGED: Private supervision for trusted local executables.
use std::ffi::OsString;
use std::fmt;
use std::fs::File;
use std::io::{self, PipeReader, PipeWriter, Write};
use std::path::Path;
use std::process::ExitStatus;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(unix)]
#[path = "process/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "process/windows.rs"]
mod platform;

const SCOUT_LIMIT: usize = 1023;
const TAIL_LIMIT: usize = 4096;
const POLL: Duration = Duration::from_millis(5);
const TEARDOWN: Duration = Duration::from_secs(5);

pub(crate) struct Invocation<'a> {
    // The caller resolves the trusted program and decides which inherited variables to remove.
    pub program: &'a Path,
    pub cwd: &'a Path,
    pub args: &'a [OsString],
    pub env: &'a [(OsString, Option<OsString>)],
}

pub(crate) enum Output<'a> {
    Scout,
    // The caller owns and validates the parent directory of these new log files.
    Logs { stdout: &'a Path, stderr: &'a Path },
}

#[derive(Debug)]
pub(crate) enum Outcome {
    Exited(ExitStatus),
    Timeout,
    Cancelled,
    Descendants,
    StdoutLimit,
    InvalidScoutOutput,
    Io(io::Error),
    Launch(io::Error),
}

impl fmt::Display for Outcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exited(status) => write!(f, "{status}"),
            Self::Timeout => f.write_str("deadline exceeded"),
            Self::Cancelled => f.write_str("cancelled"),
            Self::Descendants => f.write_str("leader exited with live descendants"),
            Self::StdoutLimit => f.write_str("scout stdout exceeded 1023 bytes"),
            Self::InvalidScoutOutput => f.write_str("scout stdout must be nonblank UTF-8"),
            Self::Io(error) => write!(f, "process I/O failed: {error}"),
            Self::Launch(error) => write!(f, "process setup failed: {error}"),
        }
    }
}

#[derive(Debug)]
pub(crate) struct Report {
    pub outcome: Outcome,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug)]
pub(crate) enum Error {
    Setup(io::Error),
    Cleanup {
        report: Box<Report>,
        source: io::Error,
        pending: Box<PendingTree>,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(error) => write!(f, "process setup failed: {error}"),
            Self::Cleanup {
                report,
                source,
                pending,
            } => write!(
                f,
                "process tree {} cleanup unconfirmed after {}: {source}",
                pending.tree.id(),
                report.outcome
            ),
        }
    }
}

impl std::error::Error for Error {}

// Retain live ownership for confirmation in the running supervisor. Never reconstruct it from a PID.
#[derive(Debug)]
pub(crate) struct PendingTree {
    tree: platform::Tree,
}

impl PendingTree {
    pub(crate) fn confirm_inactive(&mut self) -> io::Result<bool> {
        self.tree.confirm_inactive() // CHANGED: Platform ownership determines when reaping is safe.
    }
}

struct Capture {
    reader: Option<PipeReader>,
    log: Option<File>,
    tail: Vec<u8>,
    scout: bool,
}

impl Capture {
    fn open(path: Option<&Path>, scout: bool) -> io::Result<(Self, PipeWriter)> {
        let log = path.map(File::create_new).transpose()?;
        let (reader, writer) = io::pipe()?;
        platform::prepare_pipe(&reader)?;
        let limit = if scout { SCOUT_LIMIT } else { TAIL_LIMIT };
        Ok((
            Self {
                reader: Some(reader),
                log,
                tail: Vec::with_capacity(limit),
                scout,
            },
            writer,
        ))
    }

    fn poll(&mut self) -> Result<bool, Outcome> {
        let Some(reader) = self.reader.as_mut() else {
            return Ok(false);
        };
        let mut buffer = [0; 16 * 1024];
        let count = match platform::read_pipe(reader, &mut buffer) {
            Ok(None) => return Ok(false),
            Ok(Some(0)) => {
                self.reader = None;
                return Ok(true);
            }
            Ok(Some(count)) => count,
            Err(error) => {
                self.reader = None;
                return Err(Outcome::Io(error));
            }
        };
        let bytes = &buffer[..count];
        if self.scout {
            let remaining = SCOUT_LIMIT - self.tail.len();
            self.tail.extend_from_slice(&bytes[..count.min(remaining)]);
            if count > remaining {
                self.reader = None;
                return Err(Outcome::StdoutLimit);
            }
        } else {
            let bytes_for_tail = &bytes[count.saturating_sub(TAIL_LIMIT)..];
            let discard = (self.tail.len() + bytes_for_tail.len()).saturating_sub(TAIL_LIMIT);
            self.tail.drain(..discard);
            self.tail.extend_from_slice(bytes_for_tail);
        }
        if let Some(log) = &mut self.log {
            if let Err(error) = log.write_all(bytes) {
                self.log = None;
                return Err(Outcome::Io(error));
            }
        }
        Ok(true)
    }
}

pub(crate) fn run(
    invocation: Invocation<'_>,
    output: Output<'_>,
    timeout: Duration,
    cancelled: &AtomicBool,
) -> Result<Report, Error> {
    run_with(invocation, output, timeout, cancelled, platform::spawn)
}

fn run_with(
    invocation: Invocation<'_>,
    output: Output<'_>,
    timeout: Duration,
    cancelled: &AtomicBool,
    spawn: impl FnOnce(
        Invocation<'_>,
        PipeWriter,
        PipeWriter,
    ) -> io::Result<(platform::Tree, io::Result<()>)>,
) -> Result<Report, Error> {
    if !(Duration::from_secs(1)..=Duration::from_secs(86400)).contains(&timeout)
        || !invocation.program.is_absolute()
        || !invocation.cwd.is_absolute()
    {
        return Err(Error::Setup(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected an absolute program and cwd and a timeout of 1 through 86400 seconds",
        )));
    }
    let deadline = Instant::now() + timeout;
    let (stdout_log, stderr_log, scout) = match output {
        Output::Scout => (None, None, true),
        Output::Logs { stdout, stderr } => (Some(stdout), Some(stderr), false),
    };
    let (stdout, stdout_writer) = Capture::open(stdout_log, scout).map_err(Error::Setup)?;
    let (stderr, stderr_writer) = Capture::open(stderr_log, false).map_err(Error::Setup)?;
    let mut streams = [stdout, stderr];
    if let Some(outcome) = stop_requested(deadline, cancelled) {
        return report(streams, outcome);
    }
    let (tree, launch) = spawn(invocation, stdout_writer, stderr_writer).map_err(Error::Setup)?;
    let mut pending = PendingTree { tree };
    let outcome = match launch {
        Ok(()) => monitor(&mut pending.tree, &mut streams, deadline, cancelled),
        Err(error) => Outcome::Launch(error),
    };
    settle(pending, streams, outcome)
}

fn stop_requested(deadline: Instant, cancelled: &AtomicBool) -> Option<Outcome> {
    if cancelled.load(Ordering::Relaxed) {
        Some(Outcome::Cancelled)
    } else if Instant::now() >= deadline {
        Some(Outcome::Timeout)
    } else {
        None
    }
}

fn monitor(
    tree: &mut platform::Tree,
    streams: &mut [Capture; 2],
    deadline: Instant,
    cancelled: &AtomicBool,
) -> Outcome {
    loop {
        if let Some(outcome) = stop_requested(deadline, cancelled) {
            return outcome;
        }
        match tree.try_wait() {
            Ok(Some(status)) => {
                return match tree.has_descendants() {
                    Ok(true) => Outcome::Descendants,
                    Ok(false) => Outcome::Exited(status),
                    Err(error) => Outcome::Io(error),
                }
            }
            Ok(None) => (),
            Err(error) => return Outcome::Io(error),
        }
        let [stdout, stderr] = streams;
        match (stdout.poll(), stderr.poll()) {
            (Err(outcome), _) | (_, Err(outcome)) => return outcome,
            (Ok(false), Ok(false)) => thread::sleep(POLL),
            _ => (),
        }
    }
}

fn settle(
    mut pending: PendingTree,
    mut streams: [Capture; 2],
    mut outcome: Outcome,
) -> Result<Report, Error> {
    let start = Instant::now();
    let terminate = !matches!(outcome, Outcome::Exited(_));
    let mut force = false;
    let mut signal_error = if terminate {
        pending.tree.terminate(false).err()
    } else {
        None
    };
    loop {
        let inactive = pending.confirm_inactive();
        if matches!(inactive, Ok(true))
            && (matches!(outcome, Outcome::Launch(_))
                || streams.iter().all(|stream| stream.reader.is_none()))
        {
            return report(streams, outcome);
        }
        let elapsed = start.elapsed();
        if elapsed >= TEARDOWN {
            return teardown_expired(pending, streams, outcome, inactive, signal_error);
        }
        if !matches!(inactive, Ok(true))
            && terminate
            && !force
            && elapsed >= Duration::from_millis(950)
        {
            force = true;
            signal_error = pending.tree.terminate(true).err();
        }
        let [stdout, stderr] = &mut streams;
        match (stdout.poll(), stderr.poll()) {
            (Err(error), _) | (_, Err(error)) if matches!(outcome, Outcome::Exited(_)) => {
                outcome = error
            }
            (Ok(false), Ok(false)) => thread::sleep(POLL),
            _ => (),
        }
    }
}

fn teardown_expired(
    pending: PendingTree,
    streams: [Capture; 2],
    outcome: Outcome,
    inactive: io::Result<bool>,
    signal_error: Option<io::Error>,
) -> Result<Report, Error> {
    if matches!(inactive, Ok(true)) {
        let error = io::Error::new(
            io::ErrorKind::TimedOut,
            format!("output pipes did not close after {outcome}"),
        );
        return report(streams, Outcome::Io(error));
    }
    let source = inactive.err().or(signal_error).unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::TimedOut, "process tree did not become empty")
    });
    Err(Error::Cleanup {
        report: Box::new(captured(streams, outcome)),
        source,
        pending: Box::new(pending),
    })
}

fn report(streams: [Capture; 2], mut outcome: Outcome) -> Result<Report, Error> {
    if let Outcome::Launch(error) = outcome {
        return Err(Error::Setup(error));
    }
    if streams[0].scout
        && matches!(outcome, Outcome::Exited(status) if status.success())
        && !std::str::from_utf8(&streams[0].tail).is_ok_and(|text| !text.trim().is_empty())
    {
        outcome = Outcome::InvalidScoutOutput;
    }
    Ok(captured(streams, outcome))
}

fn captured([stdout, stderr]: [Capture; 2], outcome: Outcome) -> Report {
    Report {
        outcome,
        stdout: stdout.tail,
        stderr: stderr.tail,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_open_output_writer_does_not_hold_up_a_settled_tree() {
        let temp = tempfile::tempdir().unwrap();
        let invocation = Invocation {
            program: &std::env::current_exe().unwrap(),
            cwd: temp.path(),
            args: &["--list".into()],
            env: &[],
        };
        let mut retained_writer = None;
        let start = Instant::now();
        let report = run_with(
            invocation,
            Output::Logs {
                stdout: &temp.path().join("out"),
                stderr: &temp.path().join("err"),
            },
            Duration::from_secs(5),
            &AtomicBool::new(false),
            |spec, stdout, stderr| {
                retained_writer = Some(stdout.try_clone()?);
                platform::spawn(spec, stdout, stderr)
            },
        )
        .unwrap();
        assert!(
            matches!(report.outcome, Outcome::Io(error) if error.kind() == io::ErrorKind::TimedOut)
        );
        assert!(!report.stdout.is_empty());
        assert!(start.elapsed() < Duration::from_secs(8));
        assert!(retained_writer.is_some());
    }
}
