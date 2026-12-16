#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    Ok,
    Usage,
    BadScript,
    NoScript,
    Unavailable,
    Internal,
    CantCreate,
    Output,
    TryAgain,
    Protocol,
    NoPermission,
    Config,
    HungUp,
    Interrupted,
    Terminated,
    Quit,
    Incomplete,
    Refused,
    TimedOut,
    FrozenRestore,
}

impl Exit {
    pub(crate) const ALL: [Self; 20] = [
        Self::Ok,
        Self::Usage,
        Self::BadScript,
        Self::NoScript,
        Self::Unavailable,
        Self::Internal,
        Self::CantCreate,
        Self::Output,
        Self::TryAgain,
        Self::Protocol,
        Self::NoPermission,
        Self::Config,
        Self::HungUp,
        Self::Interrupted,
        Self::Terminated,
        Self::Quit,
        Self::Incomplete,
        Self::Refused,
        Self::TimedOut,
        Self::FrozenRestore,
    ];

    pub(crate) const fn code(self) -> u8 {
        match self {
            Self::Ok => 0,
            Self::Usage => 64,
            Self::BadScript => 65,
            Self::NoScript => 66,
            Self::Unavailable => 69,
            Self::Internal => 70,
            Self::CantCreate => 73,
            Self::Output => 74,
            Self::TryAgain => 75,
            Self::Protocol => 76,
            Self::NoPermission => 77,
            Self::Config => 78,
            Self::HungUp => 129,
            Self::Interrupted => 130,
            Self::Terminated => 143,
            Self::Quit => 131,
            Self::Incomplete => 79,
            Self::Refused => 80,
            Self::TimedOut => 81,
            Self::FrozenRestore => 82,
        }
    }

    pub(crate) const fn by_signal(self) -> bool {
        match self {
            Self::HungUp | Self::Interrupted | Self::Terminated | Self::Quit => true,
            Self::Ok
            | Self::Usage
            | Self::BadScript
            | Self::NoScript
            | Self::Unavailable
            | Self::Internal
            | Self::CantCreate
            | Self::Output
            | Self::TryAgain
            | Self::Protocol
            | Self::NoPermission
            | Self::Config
            | Self::Incomplete
            | Self::Refused
            | Self::TimedOut
            | Self::FrozenRestore => false,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Usage => "usage",
            Self::BadScript => "bad_script",
            Self::NoScript => "no_script",
            Self::Unavailable => "unavailable",
            Self::Internal => "internal",
            Self::CantCreate => "cant_create",
            Self::Output => "output",
            Self::TryAgain => "try_again",
            Self::Protocol => "protocol",
            Self::NoPermission => "no_permission",
            Self::Config => "config",
            Self::HungUp => "hung_up",
            Self::Interrupted => "interrupted",
            Self::Terminated => "terminated",
            Self::Quit => "quit",
            Self::Incomplete => "incomplete",
            Self::Refused => "refused",
            Self::TimedOut => "timed_out",
            Self::FrozenRestore => "frozen_restore",
        }
    }

    pub(crate) const fn meaning(self) -> &'static str {
        match self {
            Self::Ok => {
                "every step of the script ran to its end, the chat was quit, or the prompt's answer was whole (a run with no call refused)"
            }
            Self::Usage => {
                "the command line was not accepted, or it asks for nothing (an empty prompt, no session to continue)"
            }
            Self::BadScript => {
                "the script has an error, or a step cannot run where it stands; for -p, standard input that is too large or not UTF-8"
            }
            Self::NoScript => "the script file cannot be read, or the standard input of -p cannot",
            Self::Unavailable => {
                "the server is not there, or will not take the request as it is (a spent quota or balance is `quota_spent`)"
            }
            Self::Internal => "tongs failed inside; this is a defect to report",
            Self::CantCreate => {
                "the state directory cannot be made or written, or the starter config file"
            }
            Self::Output => "the output cannot be written (a closed pipe, a full disk)",
            Self::TryAgain => {
                "the server failed for now (busy, loading, cut off) or limited its clients and the run's retries did not get past it, or the session is open elsewhere: run the same command again"
            }
            Self::Protocol => "the server sent bytes that are not an OpenAI chat stream",
            Self::NoPermission => "the server refused the key",
            Self::Config => {
                "a setting does not fit: no state directory, an unusable key, a model the server does not serve, a config file or a project file that cannot be used, no terminal, the engine a saved session last ran on"
            }
            Self::HungUp => {
                "chat or run: the terminal went away (SIGHUP); the run was cancelled first"
            }
            Self::Interrupted => {
                "chat or run: SIGINT; the run (and its tools) was cancelled, and a chat's terminal given back, first"
            }
            Self::Terminated => {
                "chat or run: SIGTERM; the run (and its tools) was cancelled, and a chat's terminal given back, first"
            }
            Self::Quit => {
                "chat or run: SIGQUIT; the run (and its tools) was cancelled, and a chat's terminal given back, first"
            }
            Self::Incomplete => {
                "run: the answer is not whole (cut by the length limit, empty, not ended by the model's stop, or stopped by --max-turns or the repeat guard); what arrived is on stdout. doctor: the tool question's answer was cut by its length limit, so the check could not judge it"
            }
            Self::Refused => {
                "run PROMPT: the answer is whole, but a call was refused (it needed approval, a deny rule, or plan mode); the result says how many"
            }
            Self::TimedOut => {
                "run PROMPT: --timeout ran out; the run and the tool it had running were stopped"
            }
            Self::FrozenRestore => {
                "run PROMPT: a command changed a frozen path and tongs could not put it back; inspect and restore the file manually"
            }
        }
    }
}

#[cfg(test)]
mod tests;
