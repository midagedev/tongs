use super::{Busy, Session};
use crate::BoxFuture;
use crate::engine::CancellationToken;
use crate::entry::{CommandEntry, EntryBody};
use crate::run::error::CommandError;
use crate::run::turn::{Ctx, Run};
use crate::store::Durability;
use crate::tools::{CallSite, ShellReport, ShellTool, ToolCx, ToolError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandOutcome {
    pub entry: CommandEntry,
    pub stopped_background: bool,
}

impl Session {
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
        let cx = seat
            .set
            .cx(state.tools.work().clone())
            .with_window(state.engine.context_window())
            .at(CallSite {
                session,
                turn: 0,
                at: seats.clock.now(),
                earlier: 0,
            });
        let report = run_line(&ShellTool::for_person()?, command, &cx, &cancel).await?;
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

// WHY: boxed and never inlined, so the shell future is built once, here, and not again in each crate that awaits a command.
#[inline(never)]
fn run_line<'a>(
    shell: &'a ShellTool,
    command: &'a str,
    cx: &'a ToolCx,
    cancel: &'a CancellationToken,
) -> BoxFuture<'a, Result<ShellReport, ToolError>> {
    Box::pin(shell.run_line(command, cx, cancel))
}
