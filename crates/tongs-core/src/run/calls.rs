//! The calls of one answer (design §6.2, §6.4, §7.3, D13). Each call, in order: the repeat rule; the tool looked up,
//! its arguments checked against its schema and the call planned (the work-folder limit answers here, before any
//! approval); the approval gate, asking the host when the policy says so; for a call with an effect beyond reading,
//! a `started` entry, synced, before the effect; the run with the token; the `tool` entry, synced after an effect.
//!
//! What becomes of the rest of a turn's calls when one stops it:
//!
//! | the call | it gets | the later calls get | the run |
//! |---|---|---|---|
//! | the token fired before it, while it was asked about, or while it ran | `cancelled` (or its output, if it finished) | `cancelled` | ends `cancelled` |
//! | rejected by the host, now or by an earlier "reject always" | `rejected` | `not_run` | goes on: the model reads both |
//! | the approver could not be reached | `not_run` | `not_run` | fails `approval_transport` |
//! | the same call again after the model was told it repeats | `not_run` | `not_run` | ends `repeat_limit` |
//!
//! A call tongs cannot run (`unknown_tool`, `bad_arguments`) is a slip; one that failed, was refused by the work
//! folder or was rejected is the model's next input and counts for the repeat rule (design §6.4). Nothing is ever
//! rewound (D5).

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::error::RunError;
use super::repeats::{Check, Repeats};
use super::turn::Run;
use crate::engine::{Call, CancellationToken};
use crate::entry::{
    Entry, EntryBody, ErrorName, NameError, PolicyEntry, PolicyEvent, StartedEntry, ToolEntry,
    ToolResult,
};
use crate::events::{ApprovalAnswer, CallOutcome, Event, Refusal, Wait, preview};
use crate::ids::EntryId;
use crate::image::{CheckedImage, ImagesFull, LabeledImage, ToolImage};
use crate::journal::JournalError;
use crate::store::Durability;
use crate::todo;
use crate::tools::{
    Admission, Admitted, Allowance, Answer, ApprovalError, ApprovalRequest, Effect, Judgment,
    ToolError, ToolOutput, Toolbox,
};
use crate::units::{Bytes, Millis};

/// What stops the rest of a turn's calls (the module's table).
pub(super) enum Halt {
    /// The host rejected the call: the rest are `not_run`, and the run goes on.
    Rejected,
    /// The token fired, or the host withdrew the request: the rest are `cancelled`, and the run ends
    /// [`super::Stop::Cancelled`].
    Cancelled,
    /// The model made the call it was told repeats: the rest are `not_run`, and the run ends
    /// [`super::Stop::RepeatLimit`].
    RepeatLimit,
    /// The run fails: the rest are `not_run`.
    Fail(RunError),
}

/// What one call came to, as the rest of its turn reads it.
enum Outcome {
    /// The model reads it on, and it stopped nothing.
    Usable,
    /// tongs could not run it (`unknown_tool`, `bad_arguments`): a slip (design §6.4), and it stopped nothing.
    Slip,
    /// It stopped the rest; a call that stops the rest is never a slip.
    Halt(Halt),
}

/// One call answered.
struct Answered {
    /// Its `tool` entry.
    entry: Arc<Entry>,
    /// What it came to.
    outcome: Outcome,
}

impl Answered {
    /// A call that was usable and stopped nothing.
    const fn usable(entry: Arc<Entry>) -> Self {
        Self {
            entry,
            outcome: Outcome::Usable,
        }
    }

    /// A call that stopped the rest with `halt`.
    const fn halt(entry: Arc<Entry>, halt: Halt) -> Self {
        Self {
            entry,
            outcome: Outcome::Halt(halt),
        }
    }
}

/// Where a turn's calls stand while no call has stopped the rest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Open {
    /// Every call so far was a slip.
    Slipping,
    /// A call was usable.
    Usable,
}

/// Where a turn's calls stand, call by call; once the last is answered, what the turn came to (design §6.2: a turn
/// whose every call was a slip is a slip).
pub(super) enum Answering {
    /// No call has stopped the rest: the next call is answered on its own.
    Open(Open),
    /// A call stopped the rest: each later call gets `cancelled` or `not_run`, as the halt says.
    Halted(Halt),
}

impl Open {
    /// Where the turn stands once a call it reached came to `outcome`.
    fn after(self, outcome: Outcome) -> Answering {
        match outcome {
            Outcome::Usable => Answering::Open(Self::Usable),
            Outcome::Slip => Answering::Open(self),
            Outcome::Halt(halt) => Answering::Halted(halt),
        }
    }
}

/// The calls of one answer, in order: at least one.
pub(super) struct TurnCalls {
    /// The first.
    first: Call,
    /// The rest, in order.
    rest: std::vec::IntoIter<Call>,
}

impl TurnCalls {
    /// `calls`, when the answer made any.
    pub(super) fn of(calls: Vec<Call>) -> Option<Self> {
        let mut rest = calls.into_iter();
        let first = rest.next()?;
        Some(Self { first, rest })
    }
}

/// What a turn's calls came to.
pub(super) struct Called {
    /// The last `tool` entry.
    pub(super) last: Arc<Entry>,
    /// Where the turn stands after its last call.
    pub(super) came: Answering,
}

/// A named error a call is answered with: its name, the text the model reads after the name, the text a person reads.
struct Named {
    /// The name the `tool` entry carries.
    name: ErrorName,
    /// What the model reads after `<name>: ` (the tool message writes the name first).
    for_model: String,
    /// `<name>: <what> — <next step>`, for a person.
    refusal: Refusal,
}

impl Named {
    /// `error`'s name and texts.
    fn of(error: &ToolError) -> Result<Self, NameError> {
        let name = ErrorName::new(error.name())?;
        let text = error.for_model();
        let for_model = text
            .strip_prefix(error.name())
            .and_then(|rest| rest.strip_prefix(": "))
            .unwrap_or(&text)
            .to_owned();
        Ok(Self {
            name,
            for_model,
            refusal: Refusal::of(error),
        })
    }

    /// The repeat rule's: the call was not run again after `limit` identical results in a row (design §6.2).
    fn repeat(limit: u32) -> Result<Self, NameError> {
        Ok(Self {
            name: ErrorName::new(REPEAT_BLOCKED)?,
            for_model: format!(
                "this call, with these arguments, gave the same result {limit} times in a row, so it was not run \
                 again; use the result you have or change the call. The same call once more ends the run."
            ),
            refusal: Refusal::of(&format!(
                "repeat_blocked: the model made the same call with the same result {limit} times in a row, so it \
                 was not run again — the same call once more ends the run"
            )),
        })
    }

    /// A cut answer's: the answer that made the call was cut at the server's length limit, so the call is not run
    /// (design §6.3).
    fn cut_call() -> Result<Self, NameError> {
        Ok(Self {
            name: ErrorName::new(CUT_CALL)?,
            for_model: "your answer was cut at the server's length limit, so this call was not run: its arguments may be \
                        cut too; make the call again, whole"
                .to_owned(),
            refusal: Refusal::of(&"cut_call: the answer was cut at the server's length limit, so this call was not run \
                                  — the model can make it again, whole"),
        })
    }

    /// The last turn's: the run reached its limit of `turns` model turns, so no tool runs now (design §6.2).
    fn turn_limit(turns: u32) -> Result<Self, NameError> {
        Ok(Self {
            name: ErrorName::new(TURN_LIMIT)?,
            for_model: format!(
                "this run has reached its limit of {turns} turns, so this call was not run; do not call a tool, say \
                 what is done, what is not, and the next step."
            ),
            refusal: Refusal::of(&format!(
                "turn_limit: the run reached its limit of {turns} turns, so this call was not run — send a message \
                 to go on"
            )),
        })
    }
}

/// The name of a call the repeat rule did not run.
const REPEAT_BLOCKED: &str = "repeat_blocked";
/// The name of a call the last turn of a run that reached its limit did not run.
const TURN_LIMIT: &str = "turn_limit";
/// The name of a call an answer cut at the server's length limit made, which was not run.
const CUT_CALL: &str = "cut_call";

/// What became of the images a call returned.
enum Kept {
    /// Each one's blob is written: what the `tool` entry records.
    Images(Vec<ToolImage>),
    /// The host keeps no blob store, so none could be.
    NoBlobStore,
    /// The request has no room for them: none was kept.
    Full(ImagesFull),
}

/// How an approval request was answered, as the call goes on.
enum Asked {
    /// Run it.
    Allowed(Allowance),
    /// The host rejected it.
    Rejected(String),
    /// The token fired or the host withdrew the request.
    Withdrawn,
    /// No answer could be had.
    Failed(String),
}

impl Run<'_, '_> {
    /// Answers each of `calls`, which the assistant entry `assistant` made, in order (design §6.2: one at a time).
    pub(super) async fn calls(
        &mut self,
        assistant: &Arc<Entry>,
        calls: TurnCalls,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
    ) -> Result<Called, RunError> {
        let TurnCalls { first, rest } = calls;
        let start = Answering::Open(Open::Slipping);
        let (mut last, mut came) = self
            .next(assistant.id, &first, start, cancel, repeats)
            .await?;
        for call in rest {
            (last, came) = self
                .next(assistant.id, &call, came, cancel, repeats)
                .await?;
        }
        Ok(Called { last, came })
    }

    /// Answers each of `calls`, which the last turn of a run that reached its limit of `turns` made, with the named
    /// refusal `turn_limit`: none runs, and none goes through the gate, the repeat rule or the slip count. The last
    /// `tool` entry.
    pub(super) async fn limited(
        &mut self,
        calls: TurnCalls,
        turns: u32,
    ) -> Result<Arc<Entry>, RunError> {
        self.not_run(calls, || Named::turn_limit(turns)).await
    }

    /// Answers each of `calls`, which an answer cut at the server's length limit made, with the named refusal `cut_call`
    /// (design §6.3): none runs, since the arguments of a call the cut reached may be cut too and still read as whole,
    /// and none goes through the gate, the repeat rule or the slip count. The last `tool` entry.
    pub(super) async fn cut(&mut self, calls: TurnCalls) -> Result<Arc<Entry>, RunError> {
        self.not_run(calls, Named::cut_call).await
    }

    /// Answers each of `calls` with the refusal `named` gives, in order, running none. The last `tool` entry.
    async fn not_run(
        &mut self,
        calls: TurnCalls,
        named: impl Fn() -> Result<Named, NameError>,
    ) -> Result<Arc<Entry>, RunError> {
        let TurnCalls { first, rest } = calls;
        let mut last = self.failed(&first, named()?, None, false).await?;
        for call in rest {
            last = self.failed(&call, named()?, None, false).await?;
        }
        Ok(last)
    }

    /// Answers `call` in a turn that stands at `answering`, and says where the turn stands after it: on its own
    /// while no call has stopped the rest, else as the halt says.
    async fn next(
        &mut self,
        assistant: EntryId,
        call: &Call,
        answering: Answering,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
    ) -> Result<(Arc<Entry>, Answering), RunError> {
        match answering {
            Answering::Open(open) => {
                let answered = self.call(assistant, call, cancel, repeats).await?;
                Ok((answered.entry, open.after(answered.outcome)))
            }
            Answering::Halted(halt) => {
                let entry = self.halted(call, &halt).await?;
                Ok((entry, Answering::Halted(halt)))
            }
        }
    }

    /// Answers a call that `halt` stopped before it ran: `cancelled` when the run was cancelled, else `not_run`.
    async fn halted(&mut self, call: &Call, halt: &Halt) -> Result<Arc<Entry>, RunError> {
        let (result, outcome) = match halt {
            Halt::Cancelled => (ToolResult::Cancelled, CallOutcome::Cancelled { took: None }),
            Halt::Rejected | Halt::RepeatLimit | Halt::Fail(_) => {
                (ToolResult::NotRun, CallOutcome::NotRun)
            }
        };
        self.finish(call, result, outcome, FinishExtras::NONE, false)
            .await
    }

    /// Answers one call: the repeat rule, the plan, the approval, then the run.
    async fn call(
        &mut self,
        assistant: EntryId,
        call: &Call,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
    ) -> Result<Answered, RunError> {
        if cancel.is_cancelled() {
            let outcome = CallOutcome::Cancelled { took: None };
            let entry = self
                .finish(
                    call,
                    ToolResult::Cancelled,
                    outcome,
                    FinishExtras::NONE,
                    false,
                )
                .await?;
            return Ok(Answered::halt(entry, Halt::Cancelled));
        }
        match repeats.check(call) {
            Check::Run => {}
            Check::Block => {
                self.ctx.events.send(Event::RepeatBlocked {
                    call: call.id.clone(),
                    tool: call.name.clone(),
                });
                let limit = repeats.limit();
                let entry = self
                    .failed(call, Named::repeat(limit)?, None, false)
                    .await?;
                return Ok(Answered::usable(entry));
            }
            Check::Stop => {
                let entry = self
                    .finish(
                        call,
                        ToolResult::NotRun,
                        CallOutcome::NotRun,
                        FinishExtras::NONE,
                        false,
                    )
                    .await?;
                return Ok(Answered::halt(entry, Halt::RepeatLimit));
            }
        }
        let Some(toolbox) = self.state.tools.toolbox() else {
            let unknown = ToolError::UnknownTool {
                name: call.name.as_str().to_owned(),
                known: Vec::new(),
            };
            return self.not_planned(call, &unknown, repeats).await;
        };
        let prepared = match toolbox.prepare(call.name.as_str(), &call.arguments) {
            Ok(prepared) => prepared,
            Err(error) => return self.not_planned(call, &error, repeats).await,
        };
        self.ctx.events.send(Event::CallPlanned {
            call: call.id.clone(),
            tool: call.name.clone(),
            effects: prepared.plan().effects().to_vec(),
        });
        // The mode is read once for this call and written to the journal before the call is judged, so the journal
        // says which mode every call ran under.
        let mode = toolbox.gate().mode();
        self.state.record_mode(self.ctx.seats, mode).await?;
        let allowance = match toolbox.gate().judge_under(prepared.plan(), mode) {
            Judgment::Settled(Admission::Allowed(allowance)) => allowance,
            Judgment::Settled(Admission::Rejected { why, remembered }) => {
                return self.rejected(call, why, remembered, repeats).await;
            }
            Judgment::Settled(Admission::Barred(bar)) => {
                return self
                    .not_planned(call, &ToolError::Barred(bar), repeats)
                    .await;
            }
            Judgment::Ask(request) => match self.ask(&toolbox, call, request, cancel).await {
                Asked::Allowed(allowance) => allowance,
                Asked::Rejected(why) => return self.rejected(call, why, false, repeats).await,
                Asked::Withdrawn => {
                    let outcome = CallOutcome::Cancelled { took: None };
                    let entry = self
                        .finish(
                            call,
                            ToolResult::Cancelled,
                            outcome,
                            FinishExtras::NONE,
                            false,
                        )
                        .await?;
                    return Ok(Answered::halt(entry, Halt::Cancelled));
                }
                Asked::Failed(detail) => {
                    let entry = self
                        .finish(
                            call,
                            ToolResult::NotRun,
                            CallOutcome::NotRun,
                            FinishExtras::NONE,
                            false,
                        )
                        .await?;
                    let failed = RunError::ApprovalTransport { detail };
                    return Ok(Answered::halt(entry, Halt::Fail(failed)));
                }
            },
        };
        let admitted = Admitted::by(prepared, allowance);
        self.execute(assistant, call, &toolbox, admitted, cancel, repeats)
            .await
    }

    /// Asks the host about `request` (design §7.3): the request and its wait as events, then the answer.
    async fn ask(
        &self,
        toolbox: &Toolbox,
        call: &Call,
        request: ApprovalRequest,
        cancel: &CancellationToken,
    ) -> Asked {
        let request = Arc::new(request);
        self.ctx.events.send(Event::ApprovalRequested {
            call: call.id.clone(),
            request: Arc::clone(&request),
        });
        self.ctx.events.send(Event::Waiting {
            wait: Wait::Approval {
                call: call.id.clone(),
            },
            since: self.ctx.seats.clock.now(),
        });
        let (asked, answer) = match toolbox.gate().ask(&request, cancel).await {
            Ok(Answer::Allowed(allowance)) => (
                Asked::Allowed(allowance.clone()),
                ApprovalAnswer::Allowed(allowance),
            ),
            Ok(Answer::Rejected { why }) => (
                Asked::Rejected(why.clone()),
                ApprovalAnswer::Rejected { why },
            ),
            Err(ApprovalError::Cancelled) => (Asked::Withdrawn, ApprovalAnswer::Withdrawn),
            Err(ApprovalError::Transport { detail }) => {
                let refusal = Refusal::of(&ApprovalError::Transport {
                    detail: detail.clone(),
                });
                (Asked::Failed(detail), ApprovalAnswer::Failed { refusal })
            }
        };
        self.ctx.events.send(Event::ApprovalDecided {
            call: call.id.clone(),
            answer,
        });
        asked
    }

    /// Runs an admitted call: its "always" key as `policy` entries, its `started` entry when it has an effect beyond
    /// reading (both synced), the tool with the token, and its `tool` entry (synced after an effect).
    async fn execute(
        &mut self,
        assistant: EntryId,
        call: &Call,
        toolbox: &Toolbox,
        admitted: Admitted,
        cancel: &CancellationToken,
        repeats: &mut Repeats,
    ) -> Result<Answered, RunError> {
        if let Allowance::Always(key) = admitted.allowance() {
            for part in key.parts() {
                self.append_side(EntryBody::Policy(PolicyEntry {
                    event: PolicyEvent::Always {
                        tool: call.name.clone(),
                        key: part.to_string(),
                    },
                }))
                .await?;
            }
        }
        let effectful = admitted
            .plan()
            .effects()
            .iter()
            .any(Effect::is_beyond_reading);
        if effectful {
            self.append_side(EntryBody::Started(StartedEntry {
                entry: assistant,
                call: call.id.clone(),
            }))
            .await?;
        }
        let since = self.ctx.seats.clock.now();
        self.ctx.events.send(Event::CallStarted {
            call: call.id.clone(),
            tool: call.name.clone(),
            allowance: admitted.allowance().clone(),
        });
        self.ctx.events.send(Event::Waiting {
            wait: Wait::Tool {
                call: call.id.clone(),
            },
            since,
        });
        let site = self.made.site(
            self.state.journal.session(),
            self.ctx.seats.clock.now(),
            call.name.as_str(),
        );
        let ran = toolbox.run_at(admitted, site, cancel).await;
        self.made.answered(call.name.as_str());
        let took = Millis::new(self.ctx.seats.clock.now().get().saturating_sub(since.get()));
        match ran {
            Ok(output) => {
                self.finish_output(call, output, took, effectful, repeats)
                    .await
            }
            Err(ToolError::Cancelled { .. }) => {
                let outcome = CallOutcome::Cancelled { took: Some(took) };
                let entry = self
                    .finish(
                        call,
                        ToolResult::Cancelled,
                        outcome,
                        FinishExtras::NONE,
                        effectful,
                    )
                    .await?;
                Ok(Answered::halt(entry, Halt::Cancelled))
            }
            Err(error) => {
                let named = Named::of(&error)?;
                repeats.record(call, &error_result(&named));
                let entry = self.failed(call, named, Some(took), effectful).await?;
                Ok(Answered::usable(entry))
            }
        }
    }

    /// Applies any side effects of a succeeded `output` (todo answer, read-only grant, outbox post, image blobs),
    /// journals the `tool` entry, and emits [`Event::CallFinished`].
    async fn finish_output(
        &mut self,
        call: &Call,
        output: ToolOutput,
        took: Millis,
        effectful: bool,
        repeats: &mut Repeats,
    ) -> Result<Answered, RunError> {
        let mut output = self.todo_answered(output);
        if let Some(named) = self.grant_of(&output).await? {
            repeats.record(call, &error_result(&named));
            let entry = self.failed(call, named, Some(took), effectful).await?;
            return Ok(Answered::usable(entry));
        }
        let exit = output.exit();
        if let Some(post) = output.post() {
            self.ctx.events.send(Event::Posted {
                call: call.id.clone(),
                turn: post.turn,
                text: Arc::from(post.text.as_str()),
            });
        }
        let check = output.check().cloned();
        let said = output.said().clone();
        let change = output.take_change();
        let todo = output.todo().cloned();
        let (text, shown) = output.into_parts();
        let kept = self.keep_images(shown).await?;
        let (result, outcome) = match kept {
            Kept::Images(images) => {
                let outcome = CallOutcome::Output {
                    exit,
                    bytes: Bytes::of_len(text.len()),
                    preview: preview(&text),
                    took,
                    images: images.iter().map(ToolImage::image).collect(),
                    said,
                };
                (
                    ToolResult::Output {
                        text,
                        exit,
                        images,
                        check,
                    },
                    outcome,
                )
            }
            // The host keeps no image files: the call is answered by name, and the picture is not in the result
            // (never a result that names an image nothing holds).
            Kept::NoBlobStore => {
                let named = Named::of(&ToolError::NoBlobStore)?;
                repeats.record(call, &error_result(&named));
                let entry = self.failed(call, named, Some(took), effectful).await?;
                return Ok(Answered::usable(entry));
            }
            // The request is full of images: the call is answered by name and none is kept, and the answer names
            // what makes room in that state (`ImagesFull::next_step`: a compaction keeps the last turn whole, so
            // the images of earlier turns go once a later turn has begun, or the person branches back before an
            // earlier image; the same words whether or not a `context` is configured, which arms the compaction).
            Kept::Full(room) => {
                let named = Named::of(&ToolError::TooManyImages { room })?;
                repeats.record(call, &error_result(&named));
                let entry = self.failed(call, named, Some(took), effectful).await?;
                return Ok(Answered::usable(entry));
            }
        };
        repeats.record(call, &result);
        let extras = FinishExtras { change, todo };
        let entry = self
            .finish(call, result, outcome, extras, effectful)
            .await?;
        Ok(Answered::usable(entry))
    }

    /// The output of a call that set the todo list, answered against the list on the path before it: the counts, or
    /// `unchanged:` and the counts when the call sent the list as it was ([`todo::answer`]). Any other output as it is.
    fn todo_answered(&self, output: ToolOutput) -> ToolOutput {
        let Some(list) = output.todo().map(Arc::clone) else {
            return output;
        };
        let before = self.state.todo.standing();
        output.with_text(todo::answer(&list, before.list()))
    }

    /// The read-only grant a call's output asked for, applied ([`Self::apply_grant_dir`]).
    async fn grant_of(&mut self, output: &ToolOutput) -> Result<Option<Named>, RunError> {
        self.apply_grant_dir(output.grant_dir().map(Path::to_path_buf))
            .await
    }

    /// Grants read-only access to `dir`, when a call asked for one, for the rest of this session and appends a synced
    /// [`PolicyEvent::GrantDir`] side entry when a new root was added. Returns `Ok(Some(named))` if the folder itself
    /// cannot be opened (a tool-level failure), or `Err` on a journal I/O error.
    async fn apply_grant_dir(&mut self, dir: Option<PathBuf>) -> Result<Option<Named>, RunError> {
        let Some(dir) = dir else {
            return Ok(None);
        };
        match self.state.tools.grant_read_only(&dir) {
            Ok(Some(added)) => {
                self.append_side(EntryBody::Policy(PolicyEntry {
                    event: PolicyEvent::GrantDir { added },
                }))
                .await?;
                Ok(None)
            }
            Ok(None) => Ok(None),
            Err(error) => Ok(Some(Named::of(&ToolError::WorkFolder(error))?)),
        }
    }

    /// Writes the blob of each image a call returned, before the `tool` entry that names it (a crash between the two
    /// leaves a blob no line names, which the next open removes), and says what to record. A host with no blob store
    /// keeps none, and says so ([`Kept::NoBlobStore`]); a request with no room for them keeps none either
    /// ([`Kept::Full`], checked for all of the call's images before the first blob is written); any other failure of the
    /// journal ends the run.
    async fn keep_images(&mut self, shown: Vec<LabeledImage>) -> Result<Kept, RunError> {
        let all: Vec<&CheckedImage> = shown.iter().map(|shown| &shown.image).collect();
        if !all.is_empty()
            && let Err(room) = self.state.journal.check_room(&all)
        {
            return Ok(Kept::Full(room));
        }
        let mut images = Vec::with_capacity(shown.len());
        for LabeledImage { label, image } in shown {
            match self.state.journal.put_image(&image).await {
                Ok(()) => images.push(ToolImage::new(label, image.image_ref())),
                Err(JournalError::NoBlobStore { .. }) => return Ok(Kept::NoBlobStore),
                Err(JournalError::ImagesFull(room)) => return Ok(Kept::Full(room)),
                Err(error) => return Err(error.into()),
            }
        }
        Ok(Kept::Images(images))
    }

    /// Answers a call refused before any approval: a slip for `unknown_tool` and `bad_arguments` (design §6.4), the
    /// model's next input for any other refusal (`outside_work_folder`, `not_granted`, the tool's own).
    async fn not_planned(
        &mut self,
        call: &Call,
        error: &ToolError,
        repeats: &mut Repeats,
    ) -> Result<Answered, RunError> {
        let named = Named::of(error)?;
        let outcome = if error.is_slip() {
            Outcome::Slip
        } else {
            Outcome::Usable
        };
        if let Outcome::Slip = outcome {
            self.ctx.events.send(Event::Slip {
                call: call.id.clone(),
                tool: call.name.clone(),
                error: named.name.clone(),
            });
        }
        repeats.record(call, &error_result(&named));
        let entry = self.failed(call, named, None, false).await?;
        Ok(Answered { entry, outcome })
    }

    /// Answers a call the host rejected; the turn's later calls are not run (the module's table).
    async fn rejected(
        &mut self,
        call: &Call,
        why: String,
        remembered: bool,
        repeats: &mut Repeats,
    ) -> Result<Answered, RunError> {
        let result = ToolResult::Rejected {
            why: Some(why.clone()),
        };
        repeats.record(call, &result);
        let outcome = CallOutcome::Rejected { why, remembered };
        let entry = self
            .finish(call, result, outcome, FinishExtras::NONE, false)
            .await?;
        Ok(Answered::halt(entry, Halt::Rejected))
    }

    /// Writes a call's named error as its `tool` entry.
    async fn failed(
        &mut self,
        call: &Call,
        named: Named,
        took: Option<Millis>,
        synced: bool,
    ) -> Result<Arc<Entry>, RunError> {
        let result = error_result(&named);
        let outcome = CallOutcome::Failed {
            error: named.name,
            refusal: named.refusal,
            took,
        };
        self.finish(call, result, outcome, FinishExtras::NONE, synced)
            .await
    }

    /// Writes `call`'s `tool` entry, synced when `synced` (the call had an effect), and sends its
    /// [`Event::CallFinished`].
    async fn finish(
        &mut self,
        call: &Call,
        result: ToolResult,
        outcome: CallOutcome,
        extras: FinishExtras,
        synced: bool,
    ) -> Result<Arc<Entry>, RunError> {
        let durability = if synced {
            Durability::Synced
        } else {
            Durability::Written
        };
        let entry = self
            .append_path_as(
                EntryBody::Tool(ToolEntry {
                    call: call.id.clone(),
                    result,
                }),
                durability,
            )
            .await?;
        self.ctx.events.send(Event::CallFinished {
            call: call.id.clone(),
            tool: call.name.clone(),
            entry: entry.id,
            outcome,
            change: extras.change,
            todo: extras.todo,
        });
        Ok(entry)
    }
}

/// Optional display payloads attached to [`Event::CallFinished`] that never enter the journal or the model's context.
struct FinishExtras {
    change: Option<Box<crate::tools::AppliedChange>>,
    todo: Option<Arc<crate::todo::TodoList>>,
}

impl FinishExtras {
    const NONE: Self = Self {
        change: None,
        todo: None,
    };
}

/// Which refusals tongs answers as a slip (design §6.4). A method of the enum that lives beside its one caller: a
/// variant added to [`ToolError`] stops this build until it is placed here, not silently on the usable side.
impl ToolError {
    /// Whether a call refused with this error is a slip: tongs could not run it at all, the tool is not one it has
    /// or the arguments do not fit. Every other refusal is the model's next input.
    const fn is_slip(&self) -> bool {
        match self {
            Self::UnknownTool { .. } | Self::BadArguments { .. } => true,
            Self::DuplicateTool { .. }
            | Self::BadToolName { .. }
            | Self::BadSchema { .. }
            | Self::WorkFolder(_)
            | Self::Approval(_)
            | Self::Exec(_)
            | Self::Mcp(_)
            | Self::Memory(_)
            | Self::Outbox(_)
            | Self::Page(_)
            | Self::Todo(_)
            | Self::Skill(_)
            | Self::Rejected { .. }
            | Self::Barred(_)
            | Self::NotFound { .. }
            | Self::NotAFile { .. }
            | Self::SpecialFile { .. }
            | Self::NotADirectory { .. }
            | Self::AlreadyExists { .. }
            | Self::NotText { .. }
            | Self::FileTooLarge { .. }
            | Self::ContentTooLarge { .. }
            | Self::NoMatch { .. }
            | Self::AmbiguousMatch { .. }
            | Self::NoChange { .. }
            | Self::BadPattern { .. }
            | Self::IsRoot { .. }
            | Self::CrossDevice { .. }
            | Self::Io { .. }
            | Self::Cancelled { .. }
            | Self::Unsupported { .. }
            | Self::Image { .. }
            | Self::CannotSee { .. }
            | Self::NoBlobStore
            | Self::TooManyImages { .. }
            | Self::WorkerLost => false,
        }
    }
}

/// The `tool` entry's result for a named error.
fn error_result(named: &Named) -> ToolResult {
    ToolResult::Error {
        name: named.name.clone(),
        message: named.for_model.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether the turn stands open with a usable call.
    fn usable(stands: &Answering) -> bool {
        matches!(stands, Answering::Open(Open::Usable))
    }

    /// Where a turn stands after two calls that came to `first` and `second`.
    fn after_two(first: Outcome, second: Outcome) -> Answering {
        match Open::Slipping.after(first) {
            Answering::Open(open) => open.after(second),
            Answering::Halted(halt) => Answering::Halted(halt),
        }
    }

    #[test]
    fn a_usable_call_and_a_slip_leave_the_turn_usable_in_either_order() {
        assert!(usable(&after_two(Outcome::Slip, Outcome::Usable)));
        assert!(usable(&after_two(Outcome::Usable, Outcome::Slip)));
        assert!(usable(&after_two(Outcome::Usable, Outcome::Usable)));
        assert!(matches!(
            after_two(Outcome::Slip, Outcome::Slip),
            Answering::Open(Open::Slipping)
        ));
    }

    #[test]
    fn a_halt_stops_the_turn_after_a_slip_or_a_usable_call() {
        for first in [Outcome::Slip, Outcome::Usable] {
            assert!(matches!(
                after_two(first, Outcome::Halt(Halt::Rejected)),
                Answering::Halted(Halt::Rejected)
            ));
        }
        assert!(matches!(
            Open::Slipping.after(Outcome::Halt(Halt::Cancelled)),
            Answering::Halted(Halt::Cancelled)
        ));
    }

    #[test]
    fn the_repeat_message_says_how_many_results_in_a_row_reached_the_limit() {
        // The limit is the harness's (`Limits::repeats`: 2 by default, and set by whoever builds the harness), so a
        // "twice" written here is wrong wherever else it is set.
        for limit in [1, 2, 3] {
            let named =
                Named::repeat(limit).expect("`repeat_blocked` is a name a tool entry carries");
            assert_eq!(
                named.for_model,
                format!(
                    "this call, with these arguments, gave the same result {limit} times in a row, so it was not \
                     run again; use the result you have or change the call. The same call once more ends the run."
                ),
                "the model is told how many results in a row the limit of {limit} counts"
            );
            assert_eq!(
                named.refusal.text(),
                format!(
                    "repeat_blocked: the model made the same call with the same result {limit} times in a row, so \
                     it was not run again — the same call once more ends the run"
                ),
                "a person reads how many results in a row the limit of {limit} counts"
            );
            assert_eq!(
                named.name.as_str(),
                "repeat_blocked",
                "the entry's error name"
            );
        }
    }
}
