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

impl Session {
    /// Runs `command`, a line the person typed, in the work folder as the `shell` tool runs a call (the same
    /// executor, output cap and process group; the host's longest timeout), with no approval: the person typed it. It
    /// gets the environment of the process that runs the chat, whole ([`ShellTool::for_person`]), not the allow-list
    /// the model's calls get: it is the person's own command. Its end and bounded output are appended to the active
    /// path as a synced `command` entry, which the model reads on the next request, and returned. Nothing is sent to
    /// the engine and no run starts.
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
    /// call returns the entry, `cancelled` with the output so far. Dropped while the command runs, the process group
    /// is ended at once and nothing is written; dropped while the entry is written, the line lands whole, torn or not
    /// at all, and the session's next call repairs the journal as after a dropped run.
    pub async fn run_command(
        &self,
        command: &str,
        cancel: CancellationToken,
    ) -> Result<CommandEntry, CommandError> {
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
        Run {
            state: &mut state,
            ctx: &ctx,
        }
        .append_path_as(EntryBody::Command(entry.clone()), Durability::Synced)
        .await
        .map_err(|error| CommandError::NotRecorded {
            entry: Box::new(entry.clone()),
            error,
        })?;
        Ok(entry)
    }
}
