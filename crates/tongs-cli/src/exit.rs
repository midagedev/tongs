//! The exit codes of `tongs` (design §11.2): one enum, each variant named in `--help`. The numbers are `sysexits.h`'s
//! where it has a name for the case, so a shell script reads them as it reads any other command's; a case it has no
//! name for ([`Exit::Incomplete`], [`Exit::Refused`], [`Exit::TimedOut`]) takes the next number after its block, 79, 80
//! and 81.

/// How the process ended. `Ok` is 0; every other variant is a refusal that prints one `tongs: <name>: …` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    /// Every step of the script ran to its end, the chat was quit, or the prompt's answer was whole.
    Ok,
    /// The command line was not accepted, or it asks for nothing: an empty prompt, no session to continue.
    Usage,
    /// The script holds an error, or a step cannot run where it stands; for a prompt, standard input that is too large
    /// or not UTF-8 text.
    BadScript,
    /// The script file cannot be read, or the standard input of a prompt cannot.
    NoScript,
    /// The server is not there, or will not take the request as it is.
    Unavailable,
    /// The command failed inside, not for anything the command line or the server did.
    Internal,
    /// The state directory cannot be made or written, or the starter config file cannot.
    CantCreate,
    /// The output cannot be written.
    Output,
    /// The server failed for now: running the same command again may work.
    TryAgain,
    /// The server sent bytes that are not an OpenAI chat stream.
    Protocol,
    /// The server refused the credential.
    NoPermission,
    /// A setting does not fit the machine or the server: no state directory, an unusable key, a model it does not serve, a
    /// config file or a project file that cannot be used, no terminal, the engine a saved session last ran on.
    Config,
    /// `tongs chat` was ended by SIGHUP (its terminal went away), after it cancelled the run and gave the terminal back.
    HungUp,
    /// `tongs chat` was ended by SIGINT, after it cancelled the run and gave the terminal back.
    Interrupted,
    /// `tongs chat` was ended by SIGTERM, after it cancelled the run and gave the terminal back.
    Terminated,
    /// `tongs chat` was ended by SIGQUIT, after it cancelled the run and gave the terminal back.
    Quit,
    /// `tongs run`: the run ended, but its answer is not whole: cut by the length limit, empty, ended on something other
    /// than a normal stop, or stopped by one of the run's own limits (`--max-turns`, the slip and repeat guards). What
    /// arrived is on stdout. `tongs doctor`: the tool question's answer was cut by its length limit, so the check could
    /// not judge it.
    Incomplete,
    /// `tongs run PROMPT`: the answer is whole, but a call the model made was refused (it would have asked, and a run has
    /// no one to ask; a deny rule; plan mode), so the work the answer speaks of may not have been done.
    Refused,
    /// `tongs run PROMPT`: `--timeout` ran out; the run and any tool it had running were stopped.
    TimedOut,
}

impl Exit {
    /// Every code, in the order `--help` lists them.
    pub(crate) const ALL: [Self; 19] = [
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
    ];

    /// The process exit code.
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
            // 128 + the signal's number, as a shell reports a command a signal ended.
            Self::HungUp => 129,
            Self::Interrupted => 130,
            Self::Terminated => 143,
            Self::Quit => 131,
            // sysexits.h ends at 78 (`EX_CONFIG`) and has no word for an answer that is not whole, for a run that
            // finished with a refused call, or for one that ran out of time: the next three numbers.
            Self::Incomplete => 79,
            Self::Refused => 80,
            Self::TimedOut => 81,
        }
    }

    /// Whether a signal ended the command with this exit: SIGHUP, SIGINT, SIGTERM or SIGQUIT. The exit of a signal is
    /// what a chat that was told to stop reports in place of an output failure of leaving (a terminal that hung up
    /// cannot take the last lines), as `chat::settled` ranks it; an error the chat ended with outranks it.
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
            | Self::TimedOut => false,
        }
    }

    /// The name `--help` gives the code.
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
        }
    }

    /// What the code means, as `--help` words it.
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
            Self::Unavailable => "the server is not there, or will not take the request as it is",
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
        }
    }
}

#[cfg(test)]
mod tests;
