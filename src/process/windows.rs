// CHANGED: Assign a suspended root to a kill-on-close job before resuming it.
use super::Invocation;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, PipeReader, PipeWriter, Read};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::ExitStatusExt;
use std::process::ExitStatus;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{
    DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_BROKEN_PIPE, ERROR_MORE_DATA, HANDLE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Globalization::{CompareStringOrdinal, CSTR_EQUAL};
use windows_sys::Win32::System::JobObjects::*;
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::*;

fn win32(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn wide(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut value: Vec<_> = value.encode_wide().collect();
    if value.contains(&0) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "embedded NUL"));
    }
    value.push(0);
    Ok(value)
}

fn command_line(program: &[u16], args: &[std::ffi::OsString]) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut line = vec![QUOTE];
    line.extend_from_slice(&program[..program.len() - 1]);
    line.push(QUOTE);
    for arg in args {
        line.extend([b' ' as u16, QUOTE]);
        let units = wide(arg)?;
        let mut slashes = 0;
        for &unit in &units[..units.len() - 1] {
            if unit == SLASH {
                slashes += 1;
                continue;
            }
            // A literal quote requires twice the preceding backslashes plus one escape.
            let escapes = if unit == QUOTE {
                slashes * 2 + 1
            } else {
                slashes
            };
            line.extend(std::iter::repeat_n(SLASH, escapes));
            slashes = 0;
            line.push(unit);
        }
        line.extend(std::iter::repeat_n(SLASH, slashes * 2));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}

fn compare_names(a: &[u16], b: &[u16]) -> std::cmp::Ordering {
    // Both environment names are NUL-terminated. Windows uses ordinal case-insensitive order.
    unsafe { CompareStringOrdinal(a.as_ptr(), -1, b.as_ptr(), -1, 1) }.cmp(&CSTR_EQUAL)
}

fn environment(spec: &Invocation<'_>) -> io::Result<Vec<u16>> {
    let mut env = std::env::vars_os()
        .map(|(key, value)| Ok((wide(&key)?, wide(&value)?)))
        .collect::<io::Result<Vec<_>>>()?;
    for (key, value) in spec.env {
        let key = wide(key)?;
        if key.len() == 1 || key.contains(&(b'=' as u16)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid environment key",
            ));
        }
        env.retain(|(existing, _)| !compare_names(existing, &key).is_eq());
        if let Some(value) = value {
            env.push((key, wide(value)?));
        }
    }
    env.sort_by(|(a, _), (b, _)| compare_names(a, b));
    let mut block = Vec::new();
    for (mut key, value) in env {
        *key.last_mut().expect("environment key is NUL-terminated") = b'=' as u16;
        block.extend(key);
        block.extend(value);
    }
    if block.is_empty() {
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn inheritable(handle: &impl AsRawHandle) -> io::Result<OwnedHandle> {
    let mut duplicate = null_mut();
    // Duplicate only the stdio endpoint; the originals stay non-inheritable.
    unsafe {
        let current = GetCurrentProcess();
        win32(DuplicateHandle(
            current,
            handle.as_raw_handle(),
            current,
            &mut duplicate,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ))?;
        Ok(OwnedHandle::from_raw_handle(duplicate))
    }
}

struct Attributes(Vec<usize>);

impl Attributes {
    fn new(handles: &[HANDLE; 3]) -> io::Result<Self> {
        let mut size = 0;
        // The first call obtains the storage size. The second initializes aligned storage.
        unsafe { InitializeProcThreadAttributeList(null_mut(), 1, 0, &mut size) };
        let mut storage = vec![0_usize; size.div_ceil(size_of::<usize>())];
        let list = storage.as_mut_ptr().cast();
        unsafe { win32(InitializeProcThreadAttributeList(list, 1, 0, &mut size))? };
        let attributes = Self(storage);
        // The handle array stays alive until after CreateProcessW returns and the list is dropped.
        unsafe {
            win32(UpdateProcThreadAttribute(
                list,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                null_mut(),
                null(),
            ))?;
        }
        Ok(attributes)
    }

    fn as_ptr(&mut self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.0.as_mut_ptr().cast()
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        // Only successfully initialized lists are wrapped.
        unsafe { DeleteProcThreadAttributeList(self.as_ptr()) };
    }
}

fn create_job() -> io::Result<OwnedHandle> {
    let handle = unsafe { CreateJobObjectW(null(), null()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let job = unsafe { OwnedHandle::from_raw_handle(handle) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    unsafe {
        win32(SetInformationJobObject(
            handle,
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
    }
    Ok(job)
}

fn create_suspended(
    spec: Invocation<'_>,
    stdout: PipeWriter,
    stderr: PipeWriter,
) -> io::Result<(OwnedHandle, OwnedHandle, u32)> {
    if spec
        .program
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Windows batch files are unsupported",
        ));
    }
    let program = wide(spec.program.as_os_str())?;
    let cwd = wide(spec.cwd.as_os_str())?;
    let mut line = command_line(&program, spec.args)?;
    let env = environment(&spec)?;
    let stdin = inheritable(&File::open("NUL")?)?;
    let stdout = inheritable(&stdout)?;
    let stderr = inheritable(&stderr)?;
    let handles = [
        stdin.as_raw_handle(),
        stdout.as_raw_handle(),
        stderr.as_raw_handle(),
    ];
    start_suspended(&program, &mut line, &cwd, &env, &handles)
}

fn start_suspended(
    program: &[u16],
    line: &mut [u16],
    cwd: &[u16],
    env: &[u16],
    handles: &[HANDLE; 3],
) -> io::Result<(OwnedHandle, OwnedHandle, u32)> {
    let mut attributes = Attributes::new(handles)?;
    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = size_of_val(&startup) as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    [
        startup.StartupInfo.hStdInput,
        startup.StartupInfo.hStdOutput,
        startup.StartupInfo.hStdError,
    ] = *handles;
    startup.lpAttributeList = attributes.as_ptr();
    let mut info = PROCESS_INFORMATION::default();
    // Absolute application name bypasses executable search. Only the explicit handles inherit.
    unsafe {
        win32(CreateProcessW(
            program.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            1,
            CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT,
            env.as_ptr().cast(),
            cwd.as_ptr(),
            &startup.StartupInfo,
            &mut info,
        ))?;
        Ok((
            OwnedHandle::from_raw_handle(info.hProcess),
            OwnedHandle::from_raw_handle(info.hThread),
            info.dwProcessId,
        ))
    }
}

pub(super) fn spawn(
    spec: Invocation<'_>,
    stdout: PipeWriter,
    stderr: PipeWriter,
) -> io::Result<(Tree, io::Result<()>)> {
    spawn_in_job(spec, stdout, stderr, |job, child| unsafe {
        win32(AssignProcessToJobObject(job, child))
    })
}

fn spawn_in_job(
    spec: Invocation<'_>,
    stdout: PipeWriter,
    stderr: PipeWriter,
    assign: impl FnOnce(HANDLE, HANDLE) -> io::Result<()>,
) -> io::Result<(Tree, io::Result<()>)> {
    let job = create_job()?;
    let (child, thread, id) = create_suspended(spec, stdout, stderr)?;
    let mut tree = Tree {
        child,
        job,
        id,
        assigned: false,
    };
    let result = assign(tree.job.as_raw_handle(), tree.child.as_raw_handle()).and_then(|()| {
        tree.assigned = true;
        // Resume only after assignment succeeded. The common teardown handles either failure.
        match unsafe { ResumeThread(thread.as_raw_handle()) } {
            1 => Ok(()),
            u32::MAX => Err(io::Error::last_os_error()),
            count => Err(io::Error::other(format!(
                "unexpected thread suspend count {count}"
            ))),
        }
    });
    Ok((tree, result))
}

pub(super) fn prepare_pipe(_: &PipeReader) -> io::Result<()> {
    Ok(())
}

pub(super) fn read_pipe(reader: &mut PipeReader, buffer: &mut [u8]) -> io::Result<Option<usize>> {
    let mut available = 0;
    let result = unsafe {
        PeekNamedPipe(
            reader.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        )
    };
    if let Err(error) = win32(result) {
        return if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
            Ok(Some(0))
        } else {
            Err(error)
        };
    }
    let count = buffer.len().min(available as usize);
    if count == 0 {
        Ok(None)
    } else {
        reader.read(&mut buffer[..count]).map(Some)
    }
}

#[derive(Debug)]
pub(super) struct Tree {
    child: OwnedHandle,
    job: OwnedHandle,
    id: u32,
    assigned: bool,
}

impl Tree {
    pub(super) fn id(&self) -> u32 {
        self.id
    }

    pub(super) fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let child = self.child.as_raw_handle();
        match unsafe { WaitForSingleObject(child, 0) } {
            WAIT_OBJECT_0 => {
                let mut code = 0;
                unsafe { win32(GetExitCodeProcess(child, &mut code))? };
                Ok(Some(ExitStatus::from_raw(code)))
            }
            WAIT_TIMEOUT => Ok(None),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn has_descendants(&mut self) -> io::Result<bool> {
        let mut ids = JOBOBJECT_BASIC_PROCESS_ID_LIST::default();
        // One PID is enough: any list with multiple entries implies a descendant. The job may
        // still list the root briefly after its process handle becomes signaled.
        let result = unsafe {
            QueryInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectBasicProcessIdList,
                (&raw mut ids).cast(),
                size_of_val(&ids) as u32,
                null_mut(),
            )
        };
        match win32(result) {
            Ok(()) => Ok(ids.NumberOfAssignedProcesses > 1
                || (ids.NumberOfProcessIdsInList == 1 && ids.ProcessIdList[0] != self.id as usize)),
            Err(error) if error.raw_os_error() == Some(ERROR_MORE_DATA as i32) => Ok(true),
            Err(error) => Err(error),
        }
    }

    // CHANGED: The job handle remains valid after the root has exited.
    pub(super) fn confirm_inactive(&mut self) -> io::Result<bool> {
        if self.try_wait()?.is_none() {
            return Ok(false);
        }
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        unsafe {
            win32(QueryInformationJobObject(
                self.job.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                size_of_val(&accounting) as u32,
                null_mut(),
            ))?
        };
        Ok(accounting.ActiveProcesses == 0)
    }

    pub(super) fn terminate(&mut self, _: bool) -> io::Result<()> {
        unsafe {
            if self.assigned {
                win32(TerminateJobObject(self.job.as_raw_handle(), 1))
            } else {
                win32(TerminateProcess(self.child.as_raw_handle(), 1))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::{run_with, Error, Output};
    use std::ffi::OsString;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;
    use windows_sys::Win32::Foundation::ERROR_INVALID_HANDLE;

    #[test]
    fn assignment_rejection_keeps_root_suspended() {
        const MARKER: &str = "BITELOCK_TEST_ASSIGNMENT_MARKER";
        if let Some(marker) = std::env::var_os(MARKER) {
            std::fs::write(marker, b"started").unwrap();
            return;
        }
        let temp = tempfile::tempdir().unwrap();
        let marker = temp.path().join("started");
        let args = [
            "--exact",
            "process::platform::tests::assignment_rejection_keeps_root_suspended",
        ]
        .map(OsString::from);
        let invocation = Invocation {
            program: &std::env::current_exe().unwrap(),
            cwd: temp.path(),
            args: &args,
            env: &[(MARKER.into(), Some(marker.clone().into_os_string()))],
        };
        let error = run_with(
            invocation,
            Output::Scout,
            Duration::from_secs(5),
            &AtomicBool::new(false),
            |spec, stdout, stderr| {
                spawn_in_job(spec, stdout, stderr, |_, child| unsafe {
                    assert_eq!(WaitForSingleObject(child, 100), WAIT_TIMEOUT);
                    win32(AssignProcessToJobObject(null_mut(), child))
                })
            },
        )
        .unwrap_err();
        assert!(
            matches!(error, Error::Setup(reason) if reason.raw_os_error() == Some(ERROR_INVALID_HANDLE as i32))
        );
        assert!(!marker.exists());
    }
}
