// CHANGED: Start and settle a native process group.
use super::Invocation;
use std::collections::BTreeMap;
use std::ffi::{c_char, CString, OsStr};
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::ptr;

struct ExecArray {
    _strings: Vec<CString>,
    pointers: Vec<*const c_char>,
}

// The pointers refer only to immutable buffers owned by this value. Moving it keeps them valid.
unsafe impl Send for ExecArray {}
unsafe impl Sync for ExecArray {}

impl ExecArray {
    fn new(strings: Vec<CString>) -> Self {
        let pointers = strings
            .iter()
            .map(|text| text.as_ptr())
            .chain([ptr::null()])
            .collect();
        Self {
            _strings: strings,
            pointers,
        }
    }

    fn as_ptr(&self) -> *const *const c_char {
        self.pointers.as_ptr()
    }
}

fn environment(spec: &Invocation<'_>) -> io::Result<ExecArray> {
    let mut env: BTreeMap<_, _> = std::env::vars_os().collect();
    for (key, value) in spec.env {
        let name = key.as_bytes();
        if name.is_empty() || name.contains(&b'=') || name.contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid environment key",
            ));
        }
        if let Some(value) = value {
            env.insert(key.clone(), value.clone());
        } else {
            env.remove(key);
        }
    }
    let entries = env.into_iter().map(|(key, value)| {
        let mut entry = key.into_vec();
        entry.push(b'=');
        entry.extend_from_slice(value.as_bytes());
        CString::new(entry).map_err(io::Error::from)
    });
    Ok(ExecArray::new(entries.collect::<io::Result<_>>()?))
}

pub(super) fn spawn(
    spec: Invocation<'_>,
    stdout: PipeWriter,
    stderr: PipeWriter,
) -> io::Result<(Tree, io::Result<()>)> {
    let program = CString::new(spec.program.as_os_str().as_bytes())?;
    let args = std::iter::once(spec.program.as_os_str()).chain(spec.args.iter().map(OsStr::new));
    let argv = ExecArray::new(
        args.map(|arg| CString::new(arg.as_bytes()))
            .collect::<Result<_, _>>()?,
    );
    let env = environment(&spec)?;
    let (anchor, hold) = fork_anchor()?; // CHANGED: The workload leader can be reaped independently of the group ID.
    let mut command = Command::new(spec.program);
    command
        .current_dir(spec.cwd)
        .process_group(anchor)
        .stdin(Stdio::null())
        .stdout(stdout)
        .stderr(stderr);
    // Command sets cwd, stdio and the process group before pre_exec. execve never performs a
    // PATH search or interprets an unrecognized executable as a shell script.
    unsafe {
        command.pre_exec(move || {
            libc::execve(program.as_ptr(), argv.as_ptr(), env.as_ptr());
            Err(io::Error::last_os_error())
        });
    }
    let mut tree = Tree {
        child: None,
        anchor,
        group: Group::Empty,
        reaped: false,
        ownership_lost: false,
    };
    let launch = tree.start(&mut command);
    // Stop the anchor while retaining its wait status. EOF is a fallback if the supervisor exits.
    let stop = tree.stop_anchor();
    drop(hold);
    Ok((tree, launch.and(stop)))
}

// CHANGED: A non-execing child can leave its original group without releasing its PID.
fn fork_anchor() -> io::Result<(libc::pid_t, PipeWriter)> {
    let mut disposition = std::mem::MaybeUninit::<libc::sigaction>::uninit();
    if unsafe { libc::sigaction(libc::SIGCHLD, ptr::null(), disposition.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let disposition = unsafe { disposition.assume_init() };
    if disposition.sa_sigaction == libc::SIG_IGN || disposition.sa_flags & libc::SA_NOCLDWAIT != 0 {
        return Err(io::Error::other(
            "Unix process supervision requires waitable children",
        ));
    }

    let (read, hold) = io::pipe()?;
    let read_fd = read.as_raw_fd();
    let hold_fd = hold.as_raw_fd();
    // Only async-signal-safe calls run in the child. It never enters Rust application code.
    let pid = unsafe { libc::fork() };
    if pid == 0 {
        unsafe {
            let mut signals = std::mem::MaybeUninit::<libc::sigset_t>::uninit();
            if libc::sigfillset(signals.as_mut_ptr()) == -1
                || libc::sigprocmask(libc::SIG_SETMASK, signals.as_ptr(), ptr::null_mut()) == -1
            {
                libc::_exit(1);
            }
            libc::close(hold_fd);
            let mut byte = 0_u8;
            libc::read(read_fd, (&raw mut byte).cast(), 1);
            libc::_exit(0);
        }
    }
    if pid < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((pid, hold))
}

pub(super) fn prepare_pipe(reader: &PipeReader) -> io::Result<()> {
    let fd = reader.as_raw_fd();
    // The reader owns the descriptor. Changing its flags leaves the writer blocking.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags == -1 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub(super) fn read_pipe(reader: &mut PipeReader, buffer: &mut [u8]) -> io::Result<Option<usize>> {
    match reader.read(buffer) {
        Ok(count) => Ok(Some(count)),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

#[derive(Debug)]
pub(super) struct Tree {
    child: Option<Child>,
    anchor: libc::pid_t,
    group: Group,
    reaped: bool,
    ownership_lost: bool,
}

// CHANGED: Empty is latched before reaping the anchor and disables all group operations.
#[derive(Debug, PartialEq, Eq)]
enum Group {
    Empty,
    Attached,
    Detached,
}

impl Tree {
    fn start(&mut self, command: &mut Command) -> io::Result<()> {
        self.require_live_anchor()?;
        if unsafe { libc::setpgid(self.anchor, self.anchor) } == -1 {
            return Err(io::Error::last_os_error());
        }
        self.child = Some(command.spawn()?);
        self.group = Group::Attached;
        self.require_live_anchor()?;
        if unsafe { libc::setpgid(self.anchor, libc::getpgrp()) } == -1 {
            return Err(io::Error::last_os_error());
        }
        self.group = Group::Detached;
        Ok(())
    }

    pub(super) fn id(&self) -> u32 {
        self.anchor as u32
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        match &mut self.child {
            Some(child) => child.try_wait(),
            None => Ok(None),
        }
    }

    pub(super) fn has_descendants(&mut self) -> io::Result<bool> {
        self.signal_group(0)
    }

    pub(super) fn confirm_inactive(&mut self) -> io::Result<bool> {
        if self.child.is_some() && self.try_wait()?.is_none() {
            return Ok(false);
        }
        if self.group == Group::Attached {
            return Err(io::Error::other(
                "could not detach Unix process group anchor",
            ));
        }
        if self.signal_group(0)? {
            return Ok(false);
        }
        if !self.reaped {
            self.anchor_exited()?;
            let waited = unsafe { libc::waitpid(self.anchor, ptr::null_mut(), libc::WNOHANG) };
            if waited < 0 {
                return Err(io::Error::last_os_error());
            }
            self.reaped = waited == self.anchor;
        }
        Ok(self.reaped)
    }

    pub(super) fn terminate(&mut self, force: bool) -> io::Result<()> {
        self.signal_group(if force { libc::SIGKILL } else { libc::SIGTERM })
            .map(|_| ())
    }

    fn signal_group(&mut self, signal: libc::c_int) -> io::Result<bool> {
        if self.group == Group::Empty {
            return Ok(false);
        }
        self.anchor_exited()?;
        if unsafe { libc::kill(-self.anchor, signal) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            self.group = Group::Empty;
            return Ok(false);
        }
        Err(error)
    }

    fn anchor_exited(&mut self) -> io::Result<bool> {
        if self.ownership_lost || self.reaped {
            return Err(io::Error::other(
                "Unix process group anchor is no longer owned",
            ));
        }
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let waited = unsafe {
            libc::waitid(
                libc::P_PID,
                self.anchor as libc::id_t,
                &raw mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if waited == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ECHILD) {
                self.ownership_lost = true;
                return Err(io::Error::other(
                    "Unix process group anchor was reaped before cleanup",
                ));
            }
            return Err(error);
        }
        Ok(unsafe { info.si_pid() } == self.anchor)
    }

    fn stop_anchor(&mut self) -> io::Result<()> {
        if !self.anchor_exited()? && unsafe { libc::kill(self.anchor, libc::SIGKILL) } == -1 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn require_live_anchor(&mut self) -> io::Result<()> {
        if self.anchor_exited()? {
            return Err(io::Error::other(
                "Unix process group anchor exited during setup",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::{Duration, Instant};

    fn wait_until(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !ready() {
            assert!(Instant::now() < deadline, "local fixture did not settle");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn exited_workload() -> Tree {
        let temp = tempfile::tempdir().unwrap();
        let (_out_reader, stdout) = io::pipe().unwrap();
        let (_err_reader, stderr) = io::pipe().unwrap();
        let spec = Invocation {
            program: &std::env::current_exe().unwrap(),
            cwd: temp.path(),
            args: &["--exact".into(), "no_such_test".into()],
            env: &[],
        };
        let (mut tree, launch) = spawn(spec, stdout, stderr).unwrap();
        launch.unwrap();
        assert_ne!(tree.id(), tree.child.as_ref().unwrap().id());
        wait_until(|| {
            tree.try_wait()
                .unwrap()
                .is_some_and(|status| status.success())
        });
        wait_until(|| tree.anchor_exited().unwrap());
        tree
    }

    #[test]
    fn group_anchor_outlives_workload_until_group_is_proven_empty() {
        let mut tree = exited_workload();
        assert_eq!(tree.group, Group::Detached);
        assert!(tree.anchor_exited().unwrap());
        assert!(!tree.has_descendants().unwrap());
        assert_eq!(tree.group, Group::Empty);
        assert!(tree.anchor_exited().unwrap());
        assert!(tree.confirm_inactive().unwrap());
        assert!(tree.reaped);
        assert!(tree.confirm_inactive().unwrap());
        assert!(tree.terminate(true).is_ok());
    }

    #[test]
    fn lost_anchor_makes_group_queries_signals_and_recovery_fail_closed() {
        let mut tree = exited_workload();
        // Simulate the unsupported loss of the exclusive waiter with an ordinary exited child.
        assert_eq!(
            unsafe { libc::waitpid(tree.anchor, ptr::null_mut(), libc::WNOHANG) },
            tree.anchor
        );
        assert!(tree.has_descendants().is_err());
        assert!(tree.ownership_lost);
        assert!(tree.terminate(false).is_err());
        assert!(tree.terminate(true).is_err());
        assert!(tree.confirm_inactive().is_err());
        assert_eq!(tree.group, Group::Detached);
    }
}
