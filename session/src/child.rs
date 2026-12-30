//! Programs the compositor starts and does not control.

use std::{io, os::unix::process::CommandExt, process::Command};

use smithay::reexports::rustix::process::setsid;

/// The descriptors after stdin, stdout and stderr.
const FIRST_PRIVATE_DESCRIPTOR: libc::c_uint = 3;

/// Gives the child a session of its own and none of our descriptors.
pub fn detach(command: &mut Command) {
    // Safety: both calls are async-signal-safe and touch no memory of ours.
    unsafe {
        command.pre_exec(|| {
            let _ = setsid();
            close_private_descriptors_on_exec()
        });
    }
}

/// Graphics drivers open some descriptors without `O_CLOEXEC`: the render
/// node, and the fence of each frame in flight. Marked and not closed, because
/// the standard library reports a failed exec through a descriptor of its own.
///
/// Call it only between fork and exec.
pub fn close_private_descriptors_on_exec() -> io::Result<()> {
    // Safety: a system call on integers.
    let result = unsafe {
        libc::close_range(
            FIRST_PRIVATE_DESCRIPTOR,
            libc::c_uint::MAX,
            libc::CLOSE_RANGE_CLOEXEC as libc::c_int,
        )
    };
    match result {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use std::{fs::File, os::fd::AsRawFd, process::Stdio};

    use smithay::reexports::rustix::io::{FdFlags, fcntl_setfd};

    use super::*;

    #[test]
    fn a_detached_program_inherits_no_descriptor_of_ours() {
        let leaky = File::open("/dev/null").expect("a descriptor");
        fcntl_setfd(&leaky, FdFlags::empty()).expect("inheritable");

        let mut list = Command::new("sh");
        list.args(["-c", "ls /proc/$$/fd; true"])
            .stdin(Stdio::null());
        detach(&mut list);
        let output = list.output().expect("a listing");

        let descriptors = String::from_utf8_lossy(&output.stdout);
        let leaked = leaky.as_raw_fd().to_string();
        assert!(
            descriptors.lines().any(|descriptor| descriptor == "0"),
            "no listing: {descriptors:?}"
        );
        assert!(
            !descriptors.lines().any(|descriptor| descriptor == leaked),
            "the child holds our descriptor {leaked}"
        );
    }

    #[test]
    fn a_missing_program_is_reported() {
        let mut missing = Command::new("/nonexistent/program");
        detach(&mut missing);
        assert_eq!(
            missing.spawn().err().map(|error| error.kind()),
            Some(io::ErrorKind::NotFound)
        );
    }
}
