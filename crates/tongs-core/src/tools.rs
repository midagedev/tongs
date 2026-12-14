//! Tools: the host-registered interface and the v0 set (design §7).
//!
//! A tool is planned, approved and run. [`Tool::plan`] reads the arguments the server sent and lists the call's
//! [`Effect`]s without a side effect; the [`ApprovalGate`] asks the host about every effect the policy says asks; and
//! [`Tool::run`] does the work, resolving each path again first. The built-in tools are `read`, `list`, `grep`, `write`,
//! `edit`, `move`, `shell` and `page`, all under the [work-folder limit](crate::workfolder).
//!
//! The outputs that enter the model's context are deterministic: the same input gives the same bytes, and every refusal
//! is a [`ToolError`] with a name, a text for the model and a text for a person.

mod approval;
mod check;
mod cx;
mod error;
mod files;
pub(crate) mod glob;
mod guard;
mod memory;
mod mode;
mod name;
mod output;
mod page;
mod plan;
mod registry;
mod rules;
mod schema;
mod seam;
mod shell;
mod skill;
mod spec;
mod stop;
mod support;
mod tell;
mod todo;
mod toolbox;

pub use approval::{
    Admission, AllowAll, Allowance, Answer, ApprovalError, ApprovalGate, ApprovalPolicy,
    ApprovalRequest, Approver, Bar, Decision, DenyAll, Judgment, ReadPolicy, Scripted,
};
pub use check::{
    By, CheckRecord, CheckTable, Concluded, ContentDigest, LastCheck, SkipWhy, Skipped, TableError,
    last_check,
};
pub use cx::{CallSite, FileLimits, HeldEnv, PersonEnv, ShellConfig, ShellEnv, ToolCx};
pub use error::{Near, ToolError};
pub(crate) use files::load_ignore;
pub use files::{
    EditTool, GrepTool, ListTool, MoveTool, Reach, ReadTool, WalkBounds, WorkFiles, WriteTool,
    list_work_files, overview,
};
pub use guard::{FrozenGlobError, Guard, Protected};
pub use memory::{ForgetTool, RememberTool};
pub use mode::{AllPermit, ApprovalMode, ModeError, ModeSeat, Recorded, Reopened, recorded_mode};
pub use name::ToolName;
pub use output::{APPLIED_DIFF_ROWS, AppliedChange, Said, ToolOutput};
pub use page::{
    Browser, Browsers, Card, Cpus, ErrorKind, FailedRequest, Finding, FoundBy, Frames, Graphics,
    Listed, Load, Located, Missing, NotUsed, OwnSandbox, PageCheck, PageError, PageFault,
    PageReport, PageSeat, PageTool, Place, Rendering, RunsAs, Screen, Search, Seconds, Shot,
    Verdict, Waits,
};
pub(crate) use page::{Opened, Target, open as open_page};
pub use plan::{AlwaysKey, Effect, KeyPart, MemoryAct, Plan};
pub use registry::{Registry, Tool};
pub use rules::{
    BUILTIN, BadRule, HOOK_TOOLS, RULE_MAX_CHARS, Rule, RuleError, Rules, Sense, Subject,
    ToolMatcher,
};
pub use schema::{Schema, SchemaSubset};
pub use seam::{BoxFuture, Bytes, Millis};
pub(crate) use shell::Capture;
pub use shell::{
    Captured, Confine, EndOutcome, Ended, Engine, Event, ExecEnv, ExecError, ExecRequest, Executor,
    ExitReport, Kept, LeftBehind, Limit, LocalExecutor, NoExecutor, OutputEnd, Probe,
    RunningCommand, STOPPED_BACKGROUND_NOTICE, Sandbox, SandboxChoice, SandboxError, SandboxState,
    ShellReport, ShellTool, Unavailable, WorkConfinement,
};
pub use skill::{SKILL_TOOL_DESCRIPTION, SKILL_TOOL_NAME, SkillTool};
pub use spec::ToolSpec;
pub(crate) use stop::Unpaid;
pub use stop::{NAME_MAX, StopCheckError, StopCheckSpec, StopChecks};
pub(crate) use support::{push_fmt, spawn_blocking_erased};
pub use tell::TellTool;
pub use todo::TodoTool;
pub use toolbox::{Admitted, Executed, Prepared, Toolbox};
