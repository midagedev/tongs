//! The server's process: a child of the host in its own process group, with its three standard streams piped, ended
//! as a group ([`ProcessGroup`]), so a grandchild a package runner starts cannot outlive the server.
//!
//! Unix only, as the shell tool's executor: ending a process tree on Windows needs a job object, and [`spawn`] refuses
//! there by name.

use std::fs::File;

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};

use super::error::McpError;
use super::spec::ServerSpec;
use crate::tools::ShellEnv;

/// A started server: the process, its pipes and its group.
pub(super) struct Spawned {
    /// The process; dropped, it is killed.
    pub(super) child: Child,
    /// Where tongs writes messages.
    pub(super) stdin: ChildStdin,
    /// Where the server writes messages.
    pub(super) stdout: ChildStdout,
    /// Where the server writes its logs.
    pub(super) stderr: ChildStderr,
    /// The server's output a second time: the same open pipe, by another descriptor. The reader's own wait for the
    /// pipe goes through the runtime's driver, which says an end is there a moment after the kernel made it; a read on
    /// this handle asks the kernel, without waiting.
    pub(super) probe: File,
    /// The process group, killed when dropped running.
    pub(super) group: ProcessGroup,
}

#[cfg(unix)]
pub(super) use unix::{ProcessGroup, spawn};

#[cfg(not(unix))]
pub(super) use other::{ProcessGroup, spawn};

#[cfg(unix)]
mod unix {
    use std::io;
    use std::mem;
    use std::os::fd::AsFd;
    use std::process::Stdio;

    use nix::errno::Errno;
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    use tokio::process::Command;

    use super::{File, McpError, ServerSpec, ShellEnv, Spawned};

    /// The server's process group. Dropped while running, the whole group is killed.
    pub(in crate::mcp) struct ProcessGroup {
        state: GroupState,
    }

    /// Where the group is: `Running` until it is killed or found empty after its leader was waited for, then `Released`,
    /// never signalled again (a group without a process has an id that may be reused).
    enum GroupState {
        /// Signals reach the group with this id.
        Running(Pid),
        /// Killed, or gone by itself; nothing is sent any more.
        Released,
    }

    impl ProcessGroup {
        /// The running group `pgid`.
        fn running(pgid: Pid) -> Self {
            Self {
                state: GroupState::Running(pgid),
            }
        }

        /// Asks every process of the group to end (`SIGTERM`).
        pub(in crate::mcp) fn terminate(&self) {
            match self.state {
                GroupState::Running(pgid) => {
                    // A group that is already gone needs no signal; a failure here can only mean that.
                    killpg(pgid, Signal::SIGTERM).ok();
                }
                GroupState::Released => {}
            }
        }

        /// Kills every process of the group (`SIGKILL`) and releases it.
        pub(in crate::mcp) fn kill(&mut self) {
            match mem::replace(&mut self.state, GroupState::Released) {
                GroupState::Running(pgid) => {
                    // As in `terminate`: the only failure is a group that is already gone.
                    killpg(pgid, Signal::SIGKILL).ok();
                }
                GroupState::Released => {}
            }
        }

        /// The leader was waited for. A group with no process left is released here: its id may be reused from now on, so
        /// nothing is sent to it again. One with a process left keeps its id while that one lives, and `terminate` and
        /// `kill` reach it as before.
        pub(in crate::mcp) fn leader_waited_for(&mut self) {
            match self.state {
                GroupState::Running(pgid) => {
                    // `terminate`'s call without a signal: it only asks whether any process of the group is left.
                    if killpg(pgid, None) == Err(Errno::ESRCH) {
                        self.state = GroupState::Released;
                    }
                }
                GroupState::Released => {}
            }
        }
    }

    impl Drop for ProcessGroup {
        fn drop(&mut self) {
            self.kill();
        }
    }

    /// Starts `spec`'s command with exactly `inherited` and the spec's own variables, in its own process group.
    pub(in crate::mcp) fn spawn(
        spec: &ServerSpec,
        inherited: &ShellEnv,
    ) -> Result<Spawned, McpError> {
        let failed = |kind: io::ErrorKind| McpError::Spawn {
            server: spec.name().clone(),
            command: spec.command().to_owned(),
            kind,
        };
        let mut command = Command::new(spec.command());
        command
            .args(spec.args())
            .env_clear()
            .envs(inherited.vars())
            .envs(spec.env())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .kill_on_drop(true);
        if let Some(cwd) = spec.cwd() {
            command.current_dir(cwd);
        }
        let mut child = command.spawn().map_err(|error| failed(error.kind()))?;
        let pgid = child
            .id()
            .and_then(|pid| i32::try_from(pid).ok())
            .map(Pid::from_raw)
            .ok_or_else(|| failed(io::ErrorKind::InvalidData))?;
        let group = ProcessGroup::running(pgid);
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(failed(io::ErrorKind::BrokenPipe));
        };
        // A second descriptor of the same open pipe, so it is non-blocking as the first. A failure ends the server as
        // the one above does: the child and the group are dropped on the way out.
        let probe = stdout
            .as_fd()
            .try_clone_to_owned()
            .map(File::from)
            .map_err(|error| failed(error.kind()))?;
        Ok(Spawned {
            child,
            stdin,
            stdout,
            stderr,
            probe,
            group,
        })
    }

    #[cfg(test)]
    mod tests {
        use std::os::unix::process::CommandExt;
        use std::process::Command;

        use super::{GroupState, Pid, ProcessGroup};

        /// A process of its own group that is over: waited for, as a leader is once the reader saw it exit.
        fn waited_leader() -> ProcessGroup {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", ":"]).process_group(0);
            let mut child = command.spawn().expect("start a process of its own group");
            let pgid =
                Pid::from_raw(i32::try_from(child.id()).expect("a started process has an id"));
            child.wait().expect("wait for it");
            ProcessGroup::running(pgid)
        }

        #[test]
        fn a_group_with_no_process_left_is_released_when_its_leader_is_waited_for() {
            let mut group = waited_leader();
            group.leader_waited_for();
            assert!(
                matches!(group.state, GroupState::Released),
                "no process of the group is left, so its id may be reused: nothing is sent to it again"
            );
        }

        #[test]
        fn a_group_with_a_process_left_keeps_its_id_when_its_leader_is_waited_for() {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", "/bin/sleep 30 &"]).process_group(0);
            let mut child = command.spawn().expect("start a process of its own group");
            let pgid =
                Pid::from_raw(i32::try_from(child.id()).expect("a started process has an id"));
            child.wait().expect("wait for it");
            let mut group = ProcessGroup::running(pgid);
            group.leader_waited_for();
            assert!(
                matches!(group.state, GroupState::Running(_)),
                "the child the leader left in its group keeps the group's id taken, so a signal still reaches it"
            );
            // The group's drop kills it: the sleeper is ended, not left for the machine.
        }
    }
}

#[cfg(not(unix))]
mod other {
    use super::{McpError, ServerSpec, ShellEnv, Spawned};

    /// No process group exists where nothing can be spawned.
    pub(in crate::mcp) enum ProcessGroup {}

    impl ProcessGroup {
        /// Never called: no group exists.
        pub(in crate::mcp) fn terminate(&self) {
            match *self {}
        }

        /// Never called: no group exists.
        pub(in crate::mcp) fn kill(&mut self) {
            match *self {}
        }

        /// Never called: no group exists.
        pub(in crate::mcp) fn leader_waited_for(&mut self) {
            match *self {}
        }
    }

    /// Refuses by name: ending a server's process tree here needs a job object.
    pub(in crate::mcp) fn spawn(
        _spec: &ServerSpec,
        _inherited: &ShellEnv,
    ) -> Result<Spawned, McpError> {
        Err(McpError::Unsupported {
            platform: "this platform",
        })
    }
}
