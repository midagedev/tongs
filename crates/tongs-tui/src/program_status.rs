use crate::esc::base64;
use crate::event::Stop;
use crate::state::Wanted;

const REPORT: &[u8] = b"\x1b]7501;";

// PIN(2026-12-24): the Program Status Protocol, revision 0.4: a `msg` is at most 2048 bytes before its base64.
const MAX_MESSAGE: usize = 2048;

pub const CLEAR: &[u8] = b"\x1b]7501;state=clear\x1b\\";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Rest {
    #[default]
    Idle,
    Done,
    Failed,
}

impl Rest {
    pub(crate) const fn after(stop: &Stop, wanted: Wanted) -> Rest {
        match (stop, wanted) {
            (Stop::Cancelled, Wanted::Answer | Wanted::Stop)
            | (Stop::Done | Stop::Cut { .. }, Wanted::Stop) => Rest::Idle,
            (Stop::Done, Wanted::Answer) => Rest::Done,
            (Stop::Cut { .. }, Wanted::Answer) => Rest::Failed,
        }
    }

    pub(crate) const fn refused(wanted: Wanted) -> Rest {
        match wanted {
            Wanted::Stop => Rest::Idle,
            Wanted::Answer => Rest::Failed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProgramStatus {
    Resting(Rest),
    Working,
    AwaitingApproval { tool: String },
}

impl ProgramStatus {
    const fn pairs(&self) -> &'static [u8] {
        match self {
            ProgramStatus::Resting(Rest::Idle) => b"state=idle:app=tongs",
            ProgramStatus::Resting(Rest::Done) => b"state=done:app=tongs",
            ProgramStatus::Resting(Rest::Failed) => b"state=error:app=tongs",
            ProgramStatus::Working => b"state=working:app=tongs",
            ProgramStatus::AwaitingApproval { .. } => b"state=blocked:kind=permission:app=tongs",
        }
    }

    #[must_use]
    pub fn report(&self) -> Vec<u8> {
        let mut bytes = [REPORT, self.pairs()].concat();
        if let ProgramStatus::AwaitingApproval { tool } = self
            && is_message(tool)
        {
            bytes.extend_from_slice(b":msg=");
            bytes.extend(base64(tool.as_bytes()));
        }
        bytes.extend_from_slice(b"\x1b\\");
        bytes
    }
}

// WHY: an MCP server names its own tools, and one control character makes the terminal drop the whole report.
fn is_message(tool: &str) -> bool {
    (1..=MAX_MESSAGE).contains(&tool.len()) && !tool.chars().any(char::is_control)
}

#[must_use]
pub fn reported_after(reported: bool, written: &[u8]) -> bool {
    reported || written.windows(REPORT.len()).any(|window| window == REPORT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_status_is_one_report_of_the_root_record_that_names_the_program() {
        for (status, wanted) in [
            (
                ProgramStatus::Resting(Rest::Idle),
                "\x1b]7501;state=idle:app=tongs\x1b\\",
            ),
            (
                ProgramStatus::Resting(Rest::Done),
                "\x1b]7501;state=done:app=tongs\x1b\\",
            ),
            (
                ProgramStatus::Resting(Rest::Failed),
                "\x1b]7501;state=error:app=tongs\x1b\\",
            ),
            (
                ProgramStatus::Working,
                "\x1b]7501;state=working:app=tongs\x1b\\",
            ),
            (
                awaiting("shell"),
                "\x1b]7501;state=blocked:kind=permission:app=tongs:msg=c2hlbGw=\x1b\\",
            ),
        ] {
            assert_eq!(
                String::from_utf8_lossy(&status.report()),
                wanted,
                "{status:?}"
            );
        }
    }

    fn awaiting(tool: &str) -> ProgramStatus {
        ProgramStatus::AwaitingApproval {
            tool: tool.to_owned(),
        }
    }

    #[test]
    fn a_tool_name_no_terminal_takes_is_left_out_and_the_wait_still_reported() {
        let long = "x".repeat(MAX_MESSAGE + 1);
        for name in ["", "a\nb", "a\u{1b}]0;x\u{7}", "a\u{9b}m", long.as_str()] {
            assert_eq!(
                String::from_utf8_lossy(&awaiting(name).report()),
                "\x1b]7501;state=blocked:kind=permission:app=tongs\x1b\\",
                "{name:?}"
            );
        }
    }

    #[test]
    fn a_run_the_person_stopped_rests_idle_whatever_it_ended_as() {
        let cut = Stop::Cut {
            why: "length limit".to_owned(),
        };
        for stop in [&Stop::Done, &Stop::Cancelled, &cut] {
            assert_eq!(Rest::after(stop, Wanted::Stop), Rest::Idle, "{stop:?}");
        }
        assert_eq!(Rest::refused(Wanted::Stop), Rest::Idle);
        assert_eq!(Rest::after(&Stop::Done, Wanted::Answer), Rest::Done);
        assert_eq!(Rest::after(&Stop::Cancelled, Wanted::Answer), Rest::Idle);
        assert_eq!(Rest::after(&cut, Wanted::Answer), Rest::Failed);
        assert_eq!(Rest::refused(Wanted::Answer), Rest::Failed);
    }

    #[test]
    fn a_report_anywhere_in_what_was_written_is_remembered() {
        assert!(!reported_after(false, b"\x1b]2;tongs\x1b\\ 7501;"));
        let mut frame = b"row".to_vec();
        frame.extend(ProgramStatus::Working.report());
        frame.extend_from_slice(b"\x07");
        assert!(reported_after(false, &frame));
        assert!(reported_after(true, b"row"));
    }
}
