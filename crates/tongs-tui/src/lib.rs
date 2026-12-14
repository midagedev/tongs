//! The terminal UI of tongs: a pure function of what the harness says happened, drawn inline in the terminal's own
//! scrollback.
//!
//! # Shape
//!
//! ```text
//!   Msg (event, key, paste, resize, tick, focus)
//!        |
//!        v
//!   reduce(&mut State, Msg) -> Vec<Effect>     no I/O, no clock: time is the last Tick
//!        |
//!        +--> commit(&mut State) -> Vec<Line>  lines that became final, written once into the scrollback
//!        +--> view(&State, &mut Buffer)        the live region: streaming tail, status rule, composer, hints
//!                      |
//!                      v
//!                 Presenter: Buffer -> bytes    relative moves, one synchronized update, only changed cells
//! ```
//!
//! [`Ui`] bundles those steps for a runtime: it applies messages and returns terminal bytes. The runtime (the demo in
//! `examples/demo.rs` is the one in this crate) owns the terminal, the clock and the input thread; nothing else here
//! touches either. A recorded log of [`Msg`] ([`encode`], [`decode`]) replays to the same bytes every time, which is how
//! the screens are tested at four sizes in two palettes and demonstrated without an engine.
//!
//! [`UiEvent`] is the contract with the harness: the only thing the core has to say, in this crate's own types, so
//! the UI depends on no engine and the harness maps its events onto it in one place.
//!
//! # Five choices that give it its character
//!
//! **1. The scrollback is the transcript.** The conversation is never redrawn: it lives in the terminal's own
//! scrollback, where search, selection, copy, tmux and the input method already work and where a resize cannot lose
//! it. The UI owns a live region from the transcript's end to the terminal's last row, so the composer is on the
//! last rows from the first frame and never rides up when a card closes; only the overlays (the tree, the session list and a
//! waiting tool call shown whole) take the alternate screen, and a decision (an approval card) stays inline where the
//! person is already looking; `v` opens the whole call when the card had to cut it, so nothing is approved unseen. The
//! cost of a frame therefore does not grow with the conversation: `examples/demo.rs --frame-time` measures `view` at
//! the same few microseconds with 1k and with 100k tokens already streamed.
//!
//! **2. A committed line is never touched again.** A streaming message becomes final in pieces: a block ends at a
//! blank line outside a fence, and a block that outgrows the live region is cut at a row where the rest of its source
//! renders the same (never inside an inline span, never where the rest would lose its list or quote context). Streamed
//! in any chunking, the rows written to the scrollback equal the rows of rendering the finished text at once, and
//! the test asserts it after every delta. What was on screen is what is in the history: nothing jumps, nothing is
//! drawn twice. While a block is open, an inline marker whose closer has not arrived (`**`, a backtick) is hidden from
//! the tail, so raw markup never flashes; such a row is not committed before it closes.
//!
//! **3. One clock, and an ember for a spinner.** Every moving thing (the spinner, Gleed's eyes at the left of the
//! status rule, the streaming cursor, the reuse meter's fill, the breadcrumb's glow after a move, every elapsed
//! counter) is a function of the latest tick, so a replay is byte-identical and a test can name any instant. The
//! spinner is an ember that warms, glows and cools like metal held in tongs, and heat is the one metaphor: a
//! seven-step scale from cold iron through cherry red to white heat colours what is alive. At the left of the status
//! rule, from 41 columns, Gleed's eyes stand two cells wide while a turn runs, a space after them: they wink in the
//! ember while the machine works and the rule is the row that moves, narrow while a card waits for the person, shut
//! while a stop is on its way, and are open and still while another row carries the ember. An animation that ends in final lines
//! holds them in the live region and commits them in their end state on the tick after its last frame, or at once
//! when anything else is committed first; with reduced motion every animation is its end state and the counters alone
//! say time passes. The runtime is asked for ticks only while something moves: every 80 ms, or once a second when
//! motion is reduced or the window has lost focus, and not at all when idle.
//!
//! **4. The price is on every turn.** Each run ends with one reuse meter after its answer (`██████████████████░░  88%
//! warm · 8.8k reused · 1.2k re-read — branch switch`): the last request's counts, `· last of N requests` when the run
//! made more, and no verdict word when there is no floor to compare with. The hint row keeps the model, the context in
//! use and the last run's share in view, and the tree overlay shows what moving to every node would cost to re-read.
//! A price the core has no fact for is shown as unknown (`re-read ?`, `price unknown`), never as a number. Editing an earlier message makes a branch, drawn inline as a
//! fork rule that says what the branch shares. The harness's central promise, that the engine keeps its work across
//! branches, is a number the person sees at the moment they choose, not a claim.
//!
//! **5. One grammar for waiting and refusing.** `waiting: <what> (<elapsed>)` and `refused: <reason> — <next step>`
//! say, in the same words every time, what is not happening and what to do about it. They shrink in whole pieces as the
//! terminal narrows (the elapsed counter and every number are the last things cut), so no width turns a wait into a
//! silent screen. A message sent while a turn runs waits in view under the composer and goes when the turn ends; a
//! stopped or cut answer gets a calm mark (`◌ cut short after 3s · length limit · the answer above is partial`), not a
//! refusal; and a tool call's row says how it ended in its own glyph, with the check kept for a call that ran and
//! passed.
//!
//! # Text and terminals
//!
//! Text from the model or a file never reaches the terminal as control bytes (ESC, OSC and C1 are shown as symbols);
//! everything is NFC; a wide character is one cell head and one continuation and is never half drawn. A painted
//! background means one of two things: this row is selected, or this is a block of content (the person's message, a code
//! card, a diff row and its hunk header). Nothing else is painted, a live row least of all; outside `TrueColor`, and with
//! `show.surfaces` off, nothing is painted and every state stays readable by glyph and weight. The palette is small
//! (the ember accent, a cold steel for what costs, a warm ash for what is secondary, three states) with every text tone
//! at 4.5:1 or more against common backgrounds, computed in the tests, and a 256- and 16-colour fallback for each; the
//! characters are
//! the same at every depth, so colour never carries meaning alone.
//!
//! # Limits that are known
//!
//! - The resize path is verified against an xterm-style emulator (rows are kept as they were). A terminal that
//!   re-wraps its rows on a narrower window can leave orphan rows of the old live region above the new one; that
//!   needs a hand check on real terminals and is not asserted here.
//! - A terminal that gets shorter (a phone's keyboard opening) pushes the top rows of the old live region into its own
//!   scrollback before it says so, and no escape sequence reaches them: a menu that was open leaves a stale copy of its
//!   rows there. What is on the screen is redrawn at once from where the region began, and whatever the rows, the live
//!   region is no taller than the terminal (one priority, in `layout`, shares the rows).
//! - Composed input (Korean and other input methods) is verified through the cursor placement the composer computes;
//!   how a given terminal draws the input method's preedit text at that cursor is a hand check.
//! - A setext underline (`---` under a line) that arrives after the paragraph's first rows were committed does not
//!   restyle them: a committed line is never rewritten.
//! - A heading, a quote or a list item longer than the live region is committed when it ends (or, for a list, between
//!   items), not row by row: the source cannot be cut inside them without losing their context.

#![forbid(unsafe_code)]

mod approval;
mod art;
mod buffer;
mod cards;
mod composer;
mod esc;
mod event;
mod fuzzy;
mod gleed;
mod highlight;
mod inspect;
mod layout;
mod log;
mod markdown;
mod mention;
mod menu;
mod meter;
mod msg;
mod pacer;
mod permission;
mod plain;
mod present;
mod sessions;
mod settle;
mod shell;
mod show;
mod slash;
mod sort;
mod speed;
mod state;
mod status;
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

pub use buffer::{Buffer, Cell};
pub use composer::{HISTORY_LIMIT, KeyUse, is_interrupt_key, key_use, opens_editor};
pub use esc::{Keys, Newline, Surface, copy_to_clipboard, fresh_line, scrub, setup, teardown};
pub use event::{
    Ask, Cut, DecodeRate, Edited, Engine, Figures, FileListing, Held, HookListing, HookRow,
    HookRowKind, KeptTurn, LeftOut, McpCard, McpListing, McpState, Mono, MoveKind, NodeId, Price,
    RateSource, ReadSpan, Reason, RetryWhy, SessionCard, SessionId, ShadowedSkillRow, ShellEnd,
    SkillCommand, SkillListing, SkillRow, SkippedSkillRow, SkippedTool, StatsCard, StatsRequest,
    StatsSession, Stop, Tokens, ToolFilter, ToolOutcome, TreeNode, TreeSnapshot, UiEvent, UiImage,
    UiVerdict, UnlistedSkillRow, UntrustedProjectHooks, WaitKind,
};
pub use log::{LogError, decode, encode};
pub use msg::{Decision, Effect, Key, KeyCode, Mods, Msg, Notice, Notify};
pub use pacer::{Pacer, Script};
pub use permission::{ApprovalMode, SandboxShown};
pub use plain::{tool_row, tool_row_annotated, tool_row_filtered};
pub use present::{Frame, Presenter};
pub use settle::SETTLE_MS;
pub use show::{Form, Part, Row, Show, ShowKey, SpeedParts};
pub use slash::words as slash_words;
pub use speed::{rate_words, wait_words};
pub use state::{Config, State, Ticked, commit, reduce, reduce_at};
pub use status::Motion;
pub use status::retry_words;
pub use style::{Attrs, Color, Depth, Palette, Role, Scheme, Style, Theme, Tint, parse_theme};
pub use text::{Line, Span};
pub use todo::{Mark, TodoChange, TodoEdit, TodoItem, TodoList, TodoSwitch, TwoDoing};
pub use ui::Ui;
pub use view::view;
pub use width::is_terminal_hazard;
