//! The native launcher's Unix side: a child's own process group, its death
//! signal, and the signals a stop sends.

/// Give the child a process group of its own (so a stop reaches what the
/// engine started, and a terminal's Ctrl-C to lmgw does not reach the
/// engine first) and, on Linux, `PR_SET_PDEATHSIG(SIGKILL)`, checked against
/// a parent that died before the call took effect.
pub(super) fn configure(cmd: &mut tokio::process::Command) {
    cmd.process_group(0);
    crate::child::spawner::die_with_parent(cmd.as_std_mut());
}

/// `SIGTERM` to the child's process group: true, the stop escalates to
/// [`kill`] after the grace.
pub(super) fn ask_to_stop(pid: u32) -> bool {
    signal_group(pid, libc::SIGTERM);
    true
}

/// `SIGKILL` to the child's process group.
pub(super) fn kill(pid: u32) {
    signal_group(pid, libc::SIGKILL);
}

fn signal_group(pid: u32, sig: libc::c_int) {
    let Ok(pgid) = libc::pid_t::try_from(pid) else {
        return;
    };
    // SAFETY: a plain system call on a group id lmgw created (the child's
    // own pid, `process_group(0)`); ESRCH once the group is gone is the
    // requested state.
    unsafe {
        libc::kill(-pgid, sig);
    }
}
