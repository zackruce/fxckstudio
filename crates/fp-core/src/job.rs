//! Windows Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
//!
//! Assigning the current process to a job object whose only handle is
//! held by `fxckstudio.exe` itself means the kernel terminates every
//! process in the job (headless Chrome trees, the Qwen3-TTS Python
//! daemon and its `uv` venv grandchild) the instant our handle closes
//! — including on hard kills (`TerminateProcess`, Task Manager,
//! `proc.kill()`), where no `Drop` or shutdown code ever runs. This
//! is the crash-safety backstop behind the explicit
//! `kill_process_tree` shutdown paths in `fp-render`.
//!
//! Zero dependencies: three `extern "system"` calls behind
//! `#[cfg(windows)]`; a no-op returning `false` elsewhere. The job
//! handle is stored in a `static` and never closed (the OS closes it
//! at process exit, which is exactly what triggers the kill).

/// Install the kill-on-close job object for the current process.
/// Idempotent: only the first call creates/assigns the job; later
/// calls report the stored outcome. Returns `true` when this process
/// is assigned to a `KILL_ON_JOB_CLOSE` job (always `false` on
/// non-Windows). Failure is non-fatal: the explicit process-tree
/// shutdown paths still clean up on every graceful exit.
pub fn install_kill_on_close_job() -> bool {
    #[cfg(windows)]
    {
        win::install()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
mod win {
    use std::ffi::c_void;
    use std::sync::OnceLock;

    type Handle = *mut c_void;

    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    /// `JobObjectExtendedLimitInformation` (JOBOBJECTINFOCLASS = 9).
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInformation {
        per_process_user_time: i64,
        per_job_user_time: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInformation {
        basic_limit_information: BasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            info_class: u32,
            info: *const c_void,
            info_length: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn GetCurrentProcess() -> Handle;
        fn GetLastError() -> u32;
    }

    /// The one job handle, kept open for the process lifetime. Stored
    /// as `usize` so the static stays `Sync`; it is never closed —
    /// process exit closes it and the kernel kills the job contents.
    static JOB_HANDLE: OnceLock<usize> = OnceLock::new();
    static INSTALLED: OnceLock<bool> = OnceLock::new();

    pub(super) fn install() -> bool {
        *INSTALLED.get_or_init(|| {
            // SAFETY: plain Win32 handle bookkeeping; every pointer is
            // null or a valid stack struct passed by address, and the
            // job handle outlives the process by design.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if job.is_null() {
                    eprintln!(
                        "fxckstudio: warning: CreateJobObjectW failed (GetLastError={})",
                        GetLastError()
                    );
                    return false;
                }
                let _ = JOB_HANDLE.set(job as usize);

                let mut info = ExtendedLimitInformation::default();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &info as *const ExtendedLimitInformation as *const c_void,
                    std::mem::size_of::<ExtendedLimitInformation>() as u32,
                );
                if ok == 0 {
                    eprintln!(
                        "fxckstudio: warning: SetInformationJobObject(KILL_ON_JOB_CLOSE) failed (GetLastError={})",
                        GetLastError()
                    );
                    return false;
                }

                let ok = AssignProcessToJobObject(job, GetCurrentProcess());
                if ok == 0 {
                    // Already a member of a job that does not allow
                    // nested jobs (e.g. launched inside another job by
                    // a harness): children spawned from here inherit
                    // that outer job instead. Graceful shutdown paths
                    // still kill every tree explicitly.
                    eprintln!(
                        "fxckstudio: warning: AssignProcessToJobObject failed (GetLastError={}); relying on explicit process-tree shutdown",
                        GetLastError()
                    );
                    return false;
                }
                true
            }
        })
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::install_kill_on_close_job;

    #[test]
    fn install_is_idempotent() {
        // First call assigns (or reports why it could not); a second
        // call returns the cached outcome without touching Win32.
        let first = install_kill_on_close_job();
        let second = install_kill_on_close_job();
        assert_eq!(first, second);
    }
}
