//! A person's own command (`!cmd` in the chat): run on the shell tool's owner with the person's own environment,
//! journaled as a `command` entry, and read by the model on the next request as a user-side note
//! ([`crate::entry::CommandEntry::note`]).

use super::{Busy, Session};
use crate::engine::CancellationToken;
use crate::entry::{CommandEntry, EntryBody};
use crate::run::error::CommandError;
use crate::run::turn::{Ctx, Run};
use crate::store::Durability;
use crate::tools::ShellTool;

/// What a person's command came to: the entry the journal holds, and whether a process the command started in its
/// background was still in its process group when the command ended on its own, and so was stopped with it (issue #19).
/// The entry's bytes are what they always were ([`CommandEntry`]); the flag is the host's, to tell the person what the
/// model's result tells the model ([`crate::tools::ShellReport::stopped_background`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutcome {
    /// The `command` entry, as it was written to the journal.
    pub entry: CommandEntry,
    /// Whether the command ended on its own with a background process still in its group, which was stopped.
    pub stopped_background: bool,
}

impl Session {
    /// Runs `command`, a line the person typed, in the work folder as the `shell` tool runs a call (the same
    /// executor, output cap and process group; the host's longest timeout), with no approval: the person typed it. It
    /// gets the environment of the process that runs the chat, whole ([`ShellTool::for_person`]), not the allow-list
    /// the model's calls get: it is the person's own command. Its end and bounded output are appended to the active
    /// path as a synced `command` entry, which the model reads on the next request. Nothing is sent to the engine and
    /// no run starts. What comes back is the entry and whether a background process the command left was stopped with
    /// it ([`CommandOutcome`]), which the entry itself does not say.
    ///
    /// # Errors
    ///
    /// [`CommandError::Busy`] while a run is on; [`CommandError::NoShell`] for a harness with no tools;
    /// [`CommandError::Tool`] for a line with nothing in it, a work folder that cannot be resolved or a process that
    /// could not be started (nothing is written); [`CommandError::Journal`] when the journal could not be read or
    /// repaired, so the command did not run; [`CommandError::NotRecorded`] when the entry cannot be written after the
    /// command ran, with the entry that says what it did.
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires the command's process group is ended (terminate, then kill after a grace period) and the
    /// call returns `cancelled` with the output so far (`stopped_background` is then `false`: the cancel ended the
    /// group). Dropped while the command runs, the process group is ended at once and nothing is written; dropped
    /// while the entry is written, the line lands whole, torn or not at all, and the session's next call repairs the
    /// journal as after a dropped run.
    pub async fn run_command_outcome(
        &self,
        command: &str,
        cancel: CancellationToken,
    ) -> Result<CommandOutcome, CommandError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| CommandError::Busy { session })?;
        let seats = self.inner.seats.as_ref();
        self.settle_interrupted(&mut state).await?;
        let Some(seat) = seats.tools.as_ref() else {
            return Err(CommandError::NoShell);
        };
        let cx = seat.set.cx(state.tools.work().clone());
        let report = ShellTool::for_person()?
            .run_line(command, &cx, &cancel)
            .await?;
        let entry = CommandEntry {
            command: command.to_owned(),
            ended: report.end(),
            output: report.output_text(),
        };
        let ctx = Ctx {
            seats,
            events: &self.inner.events,
        };
        Run::new(&mut state, &ctx)
            .append_path_as(EntryBody::Command(entry.clone()), Durability::Synced)
            .await
            .map_err(|error| CommandError::NotRecorded {
                entry: Box::new(entry.clone()),
                error,
            })?;
        Ok(CommandOutcome {
            entry,
            stopped_background: report.stopped_background(),
        })
    }

    /// [`Self::run_command_outcome`] without the flag: the `command` entry alone, for a host that does not tell the
    /// person what became of a job the line left in its background. The entry is the same, byte for byte.
    ///
    /// # Errors
    ///
    /// As [`Self::run_command_outcome`]'s.
    ///
    /// # Cancel safety
    ///
    /// As [`Self::run_command_outcome`]'s: the same future is awaited, and the flag is dropped after it returns.
    pub async fn run_command(
        &self,
        command: &str,
        cancel: CancellationToken,
    ) -> Result<CommandEntry, CommandError> {
        self.run_command_outcome(command, cancel)
            .await
            .map(|outcome| outcome.entry)
    }
}
