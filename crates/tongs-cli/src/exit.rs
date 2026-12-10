//! The exit codes of `tongs` (design §11.2): one enum, each variant named in `--help`. The numbers are `sysexits.h`'s
//! where it has a name for the case, so a shell script reads them as it reads any other command's.

/// How the process ended. `Ok` is 0; every other variant is a refusal that prints one `tongs: <name>: …` line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exit {
    /// Every step of the script ran to its end, or the chat was quit.
    Ok,
    /// The command line was not accepted.
    Usage,
    /// The script holds an error, or a step cannot run where it stands.
    BadScript,
    /// The script file cannot be read.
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
    /// config file that cannot be used.
    Config,
    /// `tongs chat` was ended by SIGHUP (its terminal went away), after it cancelled the run and gave the terminal back.
    HungUp,
    /// `tongs chat` was ended by SIGINT, after it cancelled the run and gave the terminal back.
    Interrupted,
    /// `tongs chat` was ended by SIGTERM, after it cancelled the run and gave the terminal back.
    Terminated,
}

impl Exit {
    /// Every code, in the order `--help` lists them.
    pub(crate) const ALL: [Self; 15] = [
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
        }
    }

    /// What the code means, as `--help` words it.
    pub(crate) const fn meaning(self) -> &'static str {
        match self {
            Self::Ok => "every step of the script ran to its end, or the chat was quit",
            Self::Usage => "the command line was not accepted",
            Self::BadScript => "the script has an error, or a step cannot run where it stands",
            Self::NoScript => "the script file cannot be read",
            Self::Unavailable => "the server is not there, or will not take the request as it is",
            Self::Internal => "tongs failed inside; this is a defect to report",
            Self::CantCreate => {
                "the state directory cannot be made or written, or the starter config file"
            }
            Self::Output => "the output cannot be written (a closed pipe, a full disk)",
            Self::TryAgain => {
                "the server failed for now (busy, loading, cut off), or the session is open elsewhere: run the same command again"
            }
            Self::Protocol => "the server sent bytes that are not an OpenAI chat stream",
            Self::NoPermission => "the server refused the key",
            Self::Config => {
                "a setting does not fit: no state directory, an unusable key, a model the server does not serve, a config file that cannot be used, no terminal"
            }
            Self::HungUp => "chat: the terminal went away (SIGHUP); the run was cancelled first",
            Self::Interrupted => {
                "chat: SIGINT; the run was cancelled and the terminal given back first"
            }
            Self::Terminated => {
                "chat: SIGTERM; the run was cancelled and the terminal given back first"
            }
        }
    }
}

#[cfg(test)]
mod tests;
