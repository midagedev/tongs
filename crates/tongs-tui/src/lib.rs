#![forbid(unsafe_code)]

mod approval;
mod art;
mod buffer;
mod cards;
mod command;
mod composer;
mod diff_blanks;
mod esc;
mod event;
mod fuzzy;
mod gleed;
mod highlight;
mod inspect;
mod jobs;
mod layout;
mod link;
mod log;
mod markdown;
mod mcp_call;
mod mention;
mod menu;
mod meter;
mod msg;
mod opening;
mod pacer;
mod permission;
mod plain;
mod present;
pub mod program_status;
mod sessions;
mod shell;
mod show;
mod slash;
mod sort;
mod speed;
mod state;
mod status;
mod stop_check;
mod stream;
mod style;
#[cfg(test)]
mod testutil;
mod text;
pub mod title;
mod todo;
mod tree;
mod ui;
mod view;
mod width;

pub use approval::ANY_CALL;
pub use buffer::{Buffer, Cell};
pub use composer::{HISTORY_LIMIT, KeyUse, is_interrupt_key, key_use, opens_editor};
pub use esc::{
    Keys, Newline, Surface, base64, copy_to_clipboard, fresh_line, scrub, setup, teardown,
};
pub use event::{
    Ask, CommandWrites, Cut, DecodeRate, Edited, Engine, Figures, FileListing, Held, HookListing,
    HookRow, HookRowKind, JobLine, JobLineEnd, KeptTurn, LeftOut, McpCard, McpListing, McpState,
    Mono, MoveKind, NodeId, Price, RateSource, ReadSpan, Reason, RetryWhy, SessionCard, SessionId,
    ShadowedSkillRow, ShellEnd, SkillCommand, SkillListing, SkillRow, SkippedSkillRow, SkippedTool,
    StartFacts, StatsCard, StatsRequest, StatsSession, Stop, Tokens, ToolFilter, ToolOutcome,
    TreeNode, TreeSnapshot, UiEvent, UiImage, UiVerdict, UnlistedSkillRow, UntrustedProjectHooks,
    WaitKind,
};
pub use log::{LogError, decode, encode};
pub use msg::{Decision, Effect, Key, KeyCode, Mods, Msg, Notice, Notify};
pub use pacer::{Pacer, Script};
pub use permission::{ApprovalMode, SandboxShown};
pub use plain::{tool_row, tool_row_annotated, tool_row_filtered};
pub use present::{Frame, Presenter};
pub use show::{Form, Part, Row, Show, ShowKey, SpeedParts};
pub use slash::words as slash_words;
pub use speed::{rate_words, wait_words};
pub use state::{Config, LONGEST_MOTION_MS, State, Ticked, commit, reduce, reduce_at};
pub use status::Motion;
pub use status::retry_words;
pub use style::{Attrs, Color, Depth, Palette, Role, Scheme, Style, Theme, Tint, parse_theme};
pub use text::{Line, Span};
pub use todo::{Mark, TodoChange, TodoEdit, TodoItem, TodoList, TodoSwitch, TwoDoing};
pub use ui::Ui;
pub use view::{IDLE_HINT, view};
pub use width::{display_width, is_terminal_hazard};
