use tongs_core::engine::openai::{Endpoint, Reach};
use tongs_tui::{Row, Show, ShowKey};

const HIDE: &str = "`tongs config set show.endpoint false` hides this line";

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

pub(crate) fn row(endpoint: &Endpoint, show: Show) -> Option<String> {
    (show.row(ShowKey::Endpoint) == Row::Shown)
        .then(|| text(endpoint))
        .flatten()
}

#[cfg(test)]
mod tests;
