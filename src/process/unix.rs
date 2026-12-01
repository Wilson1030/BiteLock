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
    let mut command = Command::new(spec.program);
    command
        .current_dir(spec.cwd)
        .process_group(0)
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
    let child = command.spawn()?;
    Ok((
        Tree {
            child,
            group_empty: false,
        },
        Ok(()),
    ))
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
    child: Child,
    group_empty: bool,
}

impl Tree {
    pub(super) fn id(&self) -> u32 {
        self.child.id()
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    pub(super) fn has_descendants(&mut self) -> io::Result<bool> {
        self.active()
    }

    pub(super) fn active(&mut self) -> io::Result<bool> {
        self.signal_group(0)
    }

    pub(super) fn terminate(&mut self, force: bool) -> io::Result<()> {
        self.signal_group(if force { libc::SIGKILL } else { libc::SIGTERM })
            .map(|_| ())
    }

    fn signal_group(&mut self, signal: libc::c_int) -> io::Result<bool> {
        if self.group_empty {
            return Ok(false);
        }
        // The fresh child's positive PID is the group ID. A negative ID targets that group.
        let group = libc::pid_t::try_from(self.id()).expect("Child ID is a native positive PID");
        if unsafe { libc::kill(-group, signal) } == 0 {
            return Ok(true);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            self.group_empty = true;
            return Ok(false);
        }
        Err(error)
    }
}
