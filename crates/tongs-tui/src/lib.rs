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
//!        +--> view(&State, &mut Buffer)        the live region: streaming tail, status line, composer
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
//! it. The UI owns a live region of a few rows at the bottom; only the tree overlay takes the alternate screen. The
//! cost of a frame therefore does not grow with the conversation: `examples/demo.rs --frame-time` measures `view` at
//! the same few microseconds with 1k and with 100k tokens already streamed.
//!
//! **2. A committed line is never touched again.** A streaming message becomes final in pieces: a block ends at a
//! blank line outside a fence, and a block that outgrows the live region is cut at a row where the rest of its source
//! renders the same (never inside an inline span, never where the rest would lose its list or quote context). Streamed
//! in any chunking, the rows written to the scrollback equal the rows of rendering the finished text at once, and
//! the test asserts it after every delta. What was on screen is what is in the history: nothing jumps, nothing is
//! drawn twice.
//!
//! **3. One clock, and an ember for a spinner.** Every moving thing (the spinner, every elapsed counter) is a
//! function of the latest tick, so a replay is byte-identical and a test can name any instant. The spinner is an
//! ember that warms, glows and cools like metal held in tongs; with reduced motion it is a steady glow and the
//! counters alone say time passes. The runtime is asked for ticks only while something moves: every 80 ms, or once a
//! second when motion is reduced or the window has lost focus, and not at all when idle.
//!
//! **4. The price is on every turn.** Each turn ends with the reuse meter (`█████████░ 8.8k reused · 1.2k re-read
//! (branch switch)`) and the tree overlay shows what moving to every node would cost to re-read. The harness's
//! central promise, that the engine keeps its work across branches, is a number the person sees at the moment they
//! choose, not a claim.
//!
//! **5. One grammar for waiting and refusing.** `waiting: <what> (<elapsed>)` and `refused: <reason> — <next step>`
//! say, in the same words every time, what is not happening and what to do about it. They shrink in whole pieces as the
//! terminal narrows (the elapsed counter and every number are the last things cut), so no width turns a wait into a
//! silent screen.
//!
//! # Text and terminals
//!
//! Text from the model or a file never reaches the terminal as control bytes (ESC, OSC and C1 are shown as symbols);
//! everything is NFC; a wide character is one cell head and one continuation and is never half drawn. There is no
//! painted background anywhere: styles carry a foreground and attributes only, in the terminal's default or ANSI-16
//! colours with one RGB accent that falls back to the 256- and 16-colour tables.
//!
//! # Limits that are known
//!
//! - The resize path is verified against an xterm-style emulator (rows are kept as they were). A terminal that
//!   re-wraps its rows on a narrower window can leave orphan rows of the old live region above the new one; that
//!   needs a hand check on real terminals and is not asserted here.
//! - Composed input (Korean and other input methods) is verified through the cursor placement the composer computes;
//!   how a given terminal draws the input method's preedit text at that cursor is a hand check.
//! - A setext underline (`---` under a line) that arrives after the paragraph's first rows were committed does not
//!   restyle them: a committed line is never rewritten.
//! - A heading, a quote or a list item longer than the live region is committed when it ends (or, for a list, between
//!   items), not row by row: the source cannot be cut inside them without losing their context.

#![forbid(unsafe_code)]

mod buffer;
mod cards;
mod composer;
mod esc;
mod event;
mod log;
mod markdown;
mod meter;
mod msg;
mod pacer;
mod present;
mod state;
mod status;
mod stream;
mod style;
#[cfg(test)]
mod testutil;
mod text;
mod tree;
mod ui;
mod view;
mod width;

pub use buffer::{Buffer, Cell};
pub use esc::{copy_to_clipboard, setup, teardown};
pub use event::{
    Mono, NodeId, Price, Tokens, TreeNode, TreeSnapshot, UiEvent, UiVerdict, WaitKind,
};
pub use log::{LogError, decode, encode};
pub use msg::{Effect, Key, KeyCode, Mods, Msg};
pub use pacer::Pacer;
pub use present::{Frame, Presenter};
pub use state::{Config, State, commit, reduce};
pub use status::Motion;
pub use style::{Attrs, Color, Depth, Palette, Role, Style, Theme};
pub use text::{Line, Span};
pub use ui::Ui;
pub use view::view;
