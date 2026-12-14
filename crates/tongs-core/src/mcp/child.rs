use std::fs::File;

use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout};

use super::error::McpError;
use super::spec::ServerSpec;
use crate::tools::ShellEnv;

pub(super) struct Spawned {
    pub(super) child: Child,
    pub(super) stdin: ChildStdin,
    pub(super) stdout: ChildStdout,
    pub(super) stderr: ChildStderr,
    pub(super) probe: File,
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

    pub(in crate::mcp) struct ProcessGroup {
        state: GroupState,
    }

    enum GroupState {
        Running(Pid),
        Released,
    }

    impl ProcessGroup {
        fn running(pgid: Pid) -> Self {
            Self {
                state: GroupState::Running(pgid),
            }
        }

        pub(in crate::mcp) fn terminate(&self) {
            match self.state {
                GroupState::Running(pgid) => {
                    // WHY: a group that is already gone needs no signal; a failure here can only mean that.
                    killpg(pgid, Signal::SIGTERM).ok();
                }
                GroupState::Released => {}
            }
        }

        pub(in crate::mcp) fn kill(&mut self) {
            match mem::replace(&mut self.state, GroupState::Released) {
                GroupState::Running(pgid) => {
                    // WHY: a group that is already gone needs no signal, and that is the only failure.
                    killpg(pgid, Signal::SIGKILL).ok();
                }
                GroupState::Released => {}
            }
        }

        pub(in crate::mcp) fn leader_waited_for(&mut self) {
            match self.state {
                GroupState::Running(pgid) => {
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
        }
    }
}

#[cfg(not(unix))]
mod other {
    use super::{McpError, ServerSpec, ShellEnv, Spawned};

    pub(in crate::mcp) enum ProcessGroup {}

    impl ProcessGroup {
        pub(in crate::mcp) fn terminate(&self) {
            match *self {}
        }

        pub(in crate::mcp) fn kill(&mut self) {
            match *self {}
        }

        pub(in crate::mcp) fn leader_waited_for(&mut self) {
            match *self {}
        }
    }

    pub(in crate::mcp) fn spawn(
        _spec: &ServerSpec,
        _inherited: &ShellEnv,
    ) -> Result<Spawned, McpError> {
        Err(McpError::Unsupported {
            platform: "this platform",
        })
    }
}
