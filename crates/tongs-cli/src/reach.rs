//! The line that says where the conversation goes, when the engine is not on this machine.
//!
//! Everything the model reads reaches the engine: the whole request carries the messages, the project file and the
//! output of every file the model read, so an engine on another machine receives those files. The person chose the
//! endpoint, but the file a model reads on its own (a `.env` in the work folder) is not something they chose to send, so
//! the start says where it goes. One line, once, in the chat's opening information, on `tongs run`'s standard error, and
//! again in the chat after a move to another engine (`/model`), whose host may not be the one the chat started on.
//!
//! What tells it, by [`Reach`] (the address as written; no name is looked up):
//!
//! - [`Reach::ThisMachine`] (`localhost`, a loopback address): no line. Nothing leaves the machine.
//! - [`Reach::PrivateNetwork`] (an address in a private range): a line, worded for what the address does say: another
//!   machine on a private network. A machine on a LAN is not this one, and whose it is the address does not say, so it
//!   is told once and can be switched off; it is not told as a hosted service.
//! - [`Reach::Elsewhere`] (any other address, any other name): a line that names the host and says only what is known:
//!   it is not this machine, and tongs cannot tell from a name whether it is on the person's network or hosted.
//!
//! tongs has no unix-socket endpoint (an endpoint is an `http` or `https` URL), so there is no such class. The line is
//! never in `--json` output, which keeps standard output for events; the standard error line is where a run says what it
//! was started with. `--quiet` leaves it out, as it does every line of that channel. The setting `show.endpoint`
//! switches it off.

use tongs_core::engine::openai::{Endpoint, Reach};
use tongs_tui::{Row, Show, ShowKey};

/// What a person does to hide the line, said in the line.
const HIDE: &str = "`tongs config set show.endpoint false` hides this line";

/// The line for `endpoint`, whatever the person chose to show: `None` for an engine on this machine.
pub(crate) fn text(endpoint: &Endpoint) -> Option<String> {
    let host = endpoint.authority();
    match endpoint.reach() {
        Reach::ThisMachine => None,
        Reach::PrivateNetwork => Some(format!(
            "the engine is {host}, another machine on a private network: it receives the whole conversation, the project file and every file the model reads. {HIDE}"
        )),
        Reach::Elsewhere => Some(format!(
            "the engine is {host}, which is not this machine (tongs cannot tell from its name whether it is on your network or a hosted service): it receives the whole conversation, the project file and every file the model reads. {HIDE}"
        )),
    }
}

/// The line for `endpoint`, unless `show` hides it.
pub(crate) fn row(endpoint: &Endpoint, show: Show) -> Option<String> {
    (show.row(ShowKey::Endpoint) == Row::Shown)
        .then(|| text(endpoint))
        .flatten()
}

#[cfg(test)]
mod tests;
