//! What the screen shows of what happens: the person's choices of which rows and parts are drawn.
//!
//! A choice here removes a row or a part of a row and nothing else. Nothing a person must see to be safe is a choice: a
//! refusal, an error, an approval, the sandbox state, a wait before a retry, and a reuse verdict that fell below its
//! floor are drawn whatever is set. The values are types, read once where the chat starts and told to the UI by
//! [`crate::UiEvent::ShowIs`]; a log without that event replays with the defaults, which draw everything.
//!
//! The words a choice is written with (`speed`, `off`, `decode,prompt`) are parsed here and nowhere else: the config
//! file, `tongs config set` and the chat's `/set` all hand their text to [`Show::set`].

use serde::{Deserialize, Serialize};

use crate::event::UiVerdict;

/// Whether one kind of row is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Row {
    /// Drawn (the default).
    #[default]
    Shown,
    /// Not drawn.
    Hidden,
}

impl Row {
    /// The words a row's setting is written and printed with: `true` for drawn, `false` for not.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Row::Shown => "true",
            Row::Hidden => "false",
        }
    }

    /// The setting a word names, when it names one.
    fn parse(text: &str) -> Option<Row> {
        match text {
            "true" => Some(Row::Shown),
            "false" => Some(Row::Hidden),
            _ => None,
        }
    }
}

/// One part of the speed the end-of-turn line says.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    /// The rate the model wrote at.
    Decode,
    /// The rate the engine read the prompt at.
    Prompt,
    /// The wait for the first token.
    FirstToken,
}

impl Part {
    /// Every part, in the order the line says them.
    pub const ALL: [Part; 3] = [Part::Decode, Part::Prompt, Part::FirstToken];

    /// The word a part is written with.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Part::Decode => "decode",
            Part::Prompt => "prompt",
            Part::FirstToken => "first_token",
        }
    }

    /// The part a word names, when it names one.
    fn parse(word: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|part| part.word() == word)
    }
}

/// Which parts of the speed figures are said on the end-of-turn line and in `tongs run`'s summary: a set of [`Part`]s.
/// `/stats` and `--json` say every part whatever this holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<Part>", into = "Vec<Part>")]
pub struct SpeedParts {
    decode: bool,
    prompt: bool,
    first_token: bool,
}

impl Default for SpeedParts {
    /// Every part (the default).
    fn default() -> Self {
        Self::ALL
    }
}

impl From<Vec<Part>> for SpeedParts {
    fn from(parts: Vec<Part>) -> Self {
        Self::of(&parts)
    }
}

impl From<SpeedParts> for Vec<Part> {
    fn from(parts: SpeedParts) -> Self {
        Part::ALL
            .into_iter()
            .filter(|part| parts.has(*part))
            .collect()
    }
}

impl SpeedParts {
    /// Every part.
    pub const ALL: SpeedParts = SpeedParts {
        decode: true,
        prompt: true,
        first_token: true,
    };

    /// No part: the line says its time alone.
    pub const NONE: SpeedParts = SpeedParts {
        decode: false,
        prompt: false,
        first_token: false,
    };

    /// The set of `parts`, a part named twice counting once.
    #[must_use]
    pub fn of(parts: &[Part]) -> SpeedParts {
        SpeedParts {
            decode: parts.contains(&Part::Decode),
            prompt: parts.contains(&Part::Prompt),
            first_token: parts.contains(&Part::FirstToken),
        }
    }

    /// Whether `part` is in the set.
    #[must_use]
    pub const fn has(self, part: Part) -> bool {
        match part {
            Part::Decode => self.decode,
            Part::Prompt => self.prompt,
            Part::FirstToken => self.first_token,
        }
    }

    /// The words the set is printed with: `all`, `off`, or its parts joined by commas in the order the line says them.
    #[must_use]
    pub fn words(self) -> String {
        if self == Self::ALL {
            "all".to_owned()
        } else if self == Self::NONE {
            "off".to_owned()
        } else {
            let words: Vec<&str> = Part::ALL
                .into_iter()
                .filter(|part| self.has(*part))
                .map(Part::word)
                .collect();
            words.join(",")
        }
    }

    /// The set `text` names: `all`, `off`, or parts joined by commas. A part named twice, an empty part and any other
    /// word are refused (`None`).
    fn parse(text: &str) -> Option<SpeedParts> {
        match text {
            "all" => Some(Self::ALL),
            "off" => Some(Self::NONE),
            list => {
                let mut parts = Vec::new();
                for word in list.split(',') {
                    let part = Part::parse(word)?;
                    if parts.contains(&part) {
                        return None;
                    }
                    parts.push(part);
                }
                Some(Self::of(&parts))
            }
        }
    }
}

/// How the model's reasoning is drawn ([`ShowKey::Thinking`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Thinking {
    /// One row for a thought: the line being written while it runs, and its first line once it has ended.
    Line,
    /// Whole: its text in rows under a head row while it runs, and all of it in the scrollback, under `thought for 3s`,
    /// once it has ended.
    #[default]
    Full,
    /// Not at all.
    Off,
}

impl Thinking {
    /// The word the value is written with.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Thinking::Line => "line",
            Thinking::Full => "full",
            Thinking::Off => "off",
        }
    }

    /// The value a word names, when it names one. `true` and `false` are `line` and `off`: the words a file written
    /// before `full` existed says, which must keep working.
    fn parse(text: &str) -> Option<Thinking> {
        match text {
            "line" | "true" => Some(Thinking::Line),
            "full" => Some(Thinking::Full),
            "off" | "false" => Some(Thinking::Off),
            _ => None,
        }
    }

    /// The next value of the cycle `/thinking` walks, `line → full → off → line`.
    #[must_use]
    pub const fn next(self) -> Thinking {
        match self {
            Thinking::Line => Thinking::Full,
            Thinking::Full => Thinking::Off,
            Thinking::Off => Thinking::Line,
        }
    }
}

/// How a choice's value is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    /// A set of the speed's parts: `all`, `off` or a list (only `speed` has it).
    Parts,
    /// A row or a drawing shown or not: `true` or `false`.
    Row,
    /// How the model's reasoning is drawn: `line`, `full` or `off`, or `true` and `false` for `line` and `off` (only
    /// `thinking` has it).
    Thinking,
}

impl Form {
    /// What a value of this form must be, as a refusal finishes its sentence `<key> ...`.
    #[must_use]
    pub const fn rule(self) -> &'static str {
        match self {
            Form::Parts => "is not all, off, or a list of decode, prompt and first_token",
            Form::Row => "is not true or false",
            Form::Thinking => "is not line, full, off, true or false",
        }
    }
}

/// The table of the choices: every choice is one row, and a row that lacks a field does not compile. The columns are the
/// variant, the word the choice is written with in `show` and typed after `/set`, how its value is written ([`Form`]) and
/// what it does, as the help and the docs say it. A choice that shows or hides one more row is one more row here, and
/// nowhere else in this file: its storage, its words, its refusal, its listing and the `show` table of the config file
/// all come from the rows.
macro_rules! choices {
    ($($variant:ident: $word:literal, $form:ident, $about:literal;)+) => {
        /// A choice of [`Show`], by the word it is written with: one variant per row of the table.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum ShowKey {
            $(
                #[doc = concat!("The choice written `", $word, "`.")]
                $variant,
            )+
        }

        /// How many choices there are.
        const CHOICES: usize = [$($word),+].len();

        impl ShowKey {
            /// Every choice, in the order they are listed.
            pub const ALL: [ShowKey; CHOICES] = [$(ShowKey::$variant),+];

            /// Each choice's word and what it does, as the config file's `show` table lists them.
            pub const TABLE: &'static [(&'static str, &'static str)] = &[$(($word, $about)),+];

            /// The word the choice is written with.
            #[must_use]
            pub const fn word(self) -> &'static str {
                match self {
                    $(ShowKey::$variant => $word,)+
                }
            }

            /// The key of the config file that holds the choice: `show.` and its word.
            #[must_use]
            pub const fn path(self) -> &'static str {
                match self {
                    $(ShowKey::$variant => concat!("show.", $word),)+
                }
            }

            /// What the choice does, as the help and the docs say it.
            #[must_use]
            pub const fn about(self) -> &'static str {
                match self {
                    $(ShowKey::$variant => $about,)+
                }
            }

            /// How the choice's value is written.
            #[must_use]
            pub const fn form(self) -> Form {
                match self {
                    $(ShowKey::$variant => Form::$form,)+
                }
            }
        }
    };
}

choices! {
    Speed: "speed", Parts,
        "all (the default), off, or a list of decode, prompt and first_token: which parts of the speed figures stand after `done in` on the end-of-turn line and in the summary of tongs run; /stats and --json always carry every figure";
    Meter: "meter", Row,
        "true (the default) or false: the reuse meter row after a turn; a turn whose reuse fell below the floor is drawn whatever this says";
    Thinking: "thinking", Thinking,
        "full (the default), line or off (true and false are line and off): the model's reasoning, whole while it is thought and in the scrollback after under `thought for 3s`; one row a thought; or none";
    Notes: "notes", Row,
        "true (the default) or false: the dim rows that say what tongs told the model (where the work folder is, that nobody is at the terminal)";
    Splash: "splash", Row,
        "true (the default) or false: the drawing that opens a chat; false opens it with the one-row header";
    Eyes: "eyes", Row,
        "true (the default) or false: Gleed's eyes at the left of the status rule; false draws the rule as a narrow terminal has it, the words from its first cell";
    Endpoint: "endpoint", Row,
        "true (the default) or false: the line, once at the start and after a move to another engine, that says the engine is not on this machine and gets the whole conversation and every file the model reads; never said for an engine on this machine";
    Todo: "todo", Row,
        "true (the default) or false: the todo checklist above the status rule while a run works on the list, and the `todo from before` row when a run starts with a list left; the todo rows the transcript keeps are drawn whatever this says";
    Surfaces: "surfaces", Row,
        "true (the default) or false: subtle background tints for code blocks, diffs, selected rows and badges on truecolour terminals; false leaves every background transparent";
    Title: "title", Row,
        "true (the default) or false: the terminal's window or tab title, which names the chat and the session, marks a run that works or waits for you, and is put back at exit; false writes nothing to it";
}

impl ShowKey {
    /// The choice a word names, when it names one.
    #[must_use]
    pub fn parse(word: &str) -> Option<ShowKey> {
        ShowKey::ALL.into_iter().find(|key| key.word() == word)
    }

    /// What a value of this choice must be, as a refusal finishes its sentence `<key> ...`.
    #[must_use]
    pub const fn rule(self) -> &'static str {
        self.form().rule()
    }

    /// The choice's place among the hidden rows: one bit.
    const fn bit(self) -> u32 {
        1 << self as u32
    }
}

/// The rows that are not drawn: a set of the choices whose [`Form`] is [`Form::Row`] that were set to `false`, and
/// `thinking` when it is `off`. It is written as the list of their words, so a log says which.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<ShowKey>", into = "Vec<ShowKey>")]
struct Hidden(u32);

impl From<Vec<ShowKey>> for Hidden {
    fn from(keys: Vec<ShowKey>) -> Self {
        Hidden(keys.into_iter().fold(0, |bits, key| bits | key.bit()))
    }
}

impl From<Hidden> for Vec<ShowKey> {
    fn from(hidden: Hidden) -> Self {
        ShowKey::ALL
            .into_iter()
            .filter(|key| hidden.0 & key.bit() != 0)
            .collect()
    }
}

/// Whether a flag is set: a `show` that draws the reasoning whole writes no `whole` figure, so a log made before the
/// value existed and one written with it are the same bytes.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if takes the field by reference"
)]
fn is_true(flag: &bool) -> bool {
    *flag
}

/// What the screen shows, as the person chose it. The default is everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Show {
    /// Which speed parts the end-of-turn line says.
    pub speed: SpeedParts,
    /// Whether the model's reasoning is drawn whole ([`Thinking::Full`]); `line` clears it, and `off` is the row's bit
    /// in `hidden`. A log without the figure reads as whole, the default.
    #[serde(default = "whole_by_default", skip_serializing_if = "is_true")]
    whole: bool,
    /// The rows set to `false`.
    hidden: Hidden,
}

/// A log without the figure was written when the reasoning was shown whole, the default.
fn whole_by_default() -> bool {
    true
}

impl Default for Show {
    /// Everything, the reasoning whole.
    fn default() -> Self {
        Self {
            speed: SpeedParts::default(),
            whole: true,
            hidden: Hidden::default(),
        }
    }
}

impl Show {
    /// Whether the row or drawing `key` names is drawn. `speed` is no row: it is always `Shown` here, and
    /// [`Show::speed`] says what it holds. `thinking` is `Hidden` when it is `off`, and [`Show::thinking`] says which
    /// of the others it is.
    #[must_use]
    pub const fn row(self, key: ShowKey) -> Row {
        if self.hidden.0 & key.bit() != 0 {
            Row::Hidden
        } else {
            Row::Shown
        }
    }

    /// How the model's reasoning is drawn.
    #[must_use]
    pub const fn thinking(self) -> Thinking {
        if self.hidden.0 & ShowKey::Thinking.bit() != 0 {
            Thinking::Off
        } else if self.whole {
            Thinking::Full
        } else {
            Thinking::Line
        }
    }

    /// This choice with `thinking` moved one step of the cycle `/thinking` walks (`Thinking::next`).
    #[must_use]
    pub fn thinking_cycled(self) -> Show {
        let next = self.thinking().next();
        self.set(ShowKey::Thinking, next.word()).unwrap_or(self)
    }

    /// This choice with `key` set as `text` says.
    ///
    /// # Errors
    ///
    /// [`ShowKey::rule`]'s reason, as a refusal finishes its sentence, when `text` is not a value of `key`.
    pub fn set(mut self, key: ShowKey, text: &str) -> Result<Show, &'static str> {
        let refused = key.rule();
        match key.form() {
            Form::Parts => self.speed = SpeedParts::parse(text).ok_or(refused)?,
            Form::Row => match Row::parse(text).ok_or(refused)? {
                Row::Shown => self.hidden.0 &= !key.bit(),
                Row::Hidden => self.hidden.0 |= key.bit(),
            },
            Form::Thinking => match Thinking::parse(text).ok_or(refused)? {
                Thinking::Full => {
                    self.hidden.0 &= !key.bit();
                    self.whole = true;
                }
                Thinking::Line => {
                    self.hidden.0 &= !key.bit();
                    self.whole = false;
                }
                Thinking::Off => {
                    self.hidden.0 |= key.bit();
                    self.whole = false;
                }
            },
        }
        Ok(self)
    }

    /// The words `key` is printed with.
    #[must_use]
    pub fn value(self, key: ShowKey) -> String {
        match key.form() {
            Form::Parts => self.speed.words(),
            Form::Row => self.row(key).word().to_owned(),
            Form::Thinking => self.thinking().word().to_owned(),
        }
    }

    /// Whether the meter row of a turn whose reuse compared as `verdict` is drawn: always when the meter is shown, and a
    /// verdict of `missed` (the reuse fell below the floor the engine promised, with no cause named) is drawn even when it
    /// is not, because hiding it would hide a failure.
    #[must_use]
    pub fn draws_meter(self, verdict: Option<&UiVerdict>) -> bool {
        self.row(ShowKey::Meter) == Row::Shown || matches!(verdict, Some(UiVerdict::Missed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_shows_everything_and_every_value_prints_as_the_word_that_sets_it() {
        let shown = Show::default();
        for key in ShowKey::ALL {
            let printed = shown.value(key);
            assert_eq!(
                Show::default().set(key, &printed).as_ref(),
                Ok(&shown),
                "{} printed as `{printed}` must read back to the same choice",
                key.word()
            );
        }
        assert_eq!(shown.value(ShowKey::Speed), "all");
        assert_eq!(shown.value(ShowKey::Meter), "true");
    }

    #[test]
    fn speed_takes_all_off_or_a_list_and_refuses_everything_else() {
        let set = |text| Show::default().set(ShowKey::Speed, text).map(|s| s.speed);
        assert_eq!(set("all"), Ok(SpeedParts::ALL));
        assert_eq!(set("off"), Ok(SpeedParts::NONE));
        assert_eq!(
            set("prompt,decode").map(SpeedParts::words),
            Ok("decode,prompt".to_owned()),
            "a list is read as a set and printed in the order the line says the parts"
        );
        for bad in [
            "",
            "on",
            "decode,",
            "decode,decode",
            "tokens",
            "All",
            "decode prompt",
        ] {
            assert_eq!(
                set(bad),
                Err(ShowKey::Speed.rule()),
                "`{bad}` is none of the words speed takes"
            );
        }
    }

    #[test]
    fn a_row_takes_true_or_false_only() {
        for key in ShowKey::ALL
            .into_iter()
            .filter(|key| key.form() == Form::Row)
        {
            assert!(Show::default().set(key, "false").is_ok());
            for bad in ["off", "on", "yes", "False", ""] {
                assert_eq!(
                    Show::default().set(key, bad),
                    Err("is not true or false"),
                    "{} must refuse `{bad}`",
                    key.word()
                );
            }
        }
    }

    #[test]
    fn thinking_is_whole_by_default_takes_line_full_and_off_and_the_old_true_and_false() {
        assert_eq!(
            Show::default().thinking(),
            Thinking::Full,
            "readable by default"
        );
        assert_eq!(Show::default().value(ShowKey::Thinking), "full");
        let set = |text| {
            Show::default()
                .set(ShowKey::Thinking, text)
                .map(Show::thinking)
        };
        for (text, value, word) in [
            ("line", Thinking::Line, "line"),
            ("full", Thinking::Full, "full"),
            ("off", Thinking::Off, "off"),
            ("true", Thinking::Line, "line"),
            ("false", Thinking::Off, "off"),
        ] {
            assert_eq!(set(text), Ok(value), "`{text}` names {word}");
            assert_eq!(
                Show::default()
                    .set(ShowKey::Thinking, text)
                    .unwrap_or_default()
                    .value(ShowKey::Thinking),
                word,
                "`{text}` is printed back as the value's own word"
            );
        }
        assert_eq!(set("Line"), Err(ShowKey::Thinking.rule()));
        for bad in ["on", "yes", "whole", "all", ""] {
            assert_eq!(
                set(bad),
                Err("is not line, full, off, true or false"),
                "`{bad}` is none of the words thinking takes"
            );
        }
        // The cycle, and that it changes nothing else.
        let line = Show::default()
            .set(ShowKey::Meter, "false")
            .unwrap_or_default()
            .thinking_cycled();
        assert_eq!(line.thinking(), Thinking::Off, "full, then off");
        assert_eq!(line.row(ShowKey::Meter), Row::Hidden);
        assert_eq!(
            line.thinking_cycled().thinking(),
            Thinking::Line,
            "then line"
        );
        assert_eq!(
            line.thinking_cycled().thinking_cycled().thinking(),
            Thinking::Full,
            "and back to full"
        );
    }

    #[test]
    fn a_log_without_the_figure_reads_whole_and_one_that_hid_the_thought_still_hides_it() {
        // A log without the figure is the default; one that hid the thought by its old word still hides it.
        let old_hidden: Show = serde_json::from_str(
            r#"{"speed":["decode","prompt","first_token"],"hidden":["thinking"]}"#,
        )
        .unwrap_or_default();
        assert_eq!(old_hidden.thinking(), Thinking::Off);
        let old_shown: Show =
            serde_json::from_str(r#"{"speed":["decode","prompt","first_token"],"hidden":[]}"#)
                .unwrap_or_default();
        assert_eq!(old_shown, Show::default(), "no figure: the default, whole");
        let whole = serde_json::to_string(&Show::default()).unwrap_or_default();
        assert!(
            !whole.contains("whole"),
            "the default writes no figure, so the log is as it was: {whole}"
        );
        let line = serde_json::to_string(&Show::default().thinking_cycled().thinking_cycled())
            .unwrap_or_default();
        assert!(line.contains("\"whole\":false"), "{line}");
    }

    #[test]
    fn the_meter_hidden_still_draws_a_verdict_of_missed_and_nothing_else() {
        let hidden = Show::default()
            .set(ShowKey::Meter, "false")
            .unwrap_or_default();
        assert!(!hidden.draws_meter(None));
        assert!(!hidden.draws_meter(Some(&UiVerdict::Met)));
        assert!(!hidden.draws_meter(Some(&UiVerdict::Unknown)));
        assert!(
            hidden.draws_meter(Some(&UiVerdict::Missed)),
            "a miss is a failure"
        );
        assert!(Show::default().draws_meter(None));
    }

    #[test]
    fn a_choice_travels_through_the_log_as_json_and_comes_back_equal() {
        let shown = Show::default()
            .set(ShowKey::Speed, "decode,first_token")
            .and_then(|s| s.set(ShowKey::Thinking, "false"))
            .unwrap_or_default();
        let text = serde_json::to_string(&shown).unwrap_or_default();
        let back: Result<Show, _> = serde_json::from_str(&text);
        assert_eq!(back.ok(), Some(shown), "{text}");
    }

    #[test]
    fn the_table_gives_each_choice_one_word_one_path_and_one_bit_and_only_speed_is_a_set_of_parts()
    {
        assert!(
            ShowKey::ALL.len() <= 32,
            "the hidden rows are one bit a choice of a `u32`"
        );
        for (at, key) in ShowKey::ALL.into_iter().enumerate() {
            assert_eq!(key.path(), format!("show.{}", key.word()));
            assert_eq!(ShowKey::parse(key.word()), Some(key));
            assert_eq!(ShowKey::TABLE.get(at), Some(&(key.word(), key.about())));
            assert_eq!(
                serde_json::to_string(&key).unwrap_or_default(),
                format!("\"{}\"", key.word()),
                "a choice is written in a log as its word"
            );
        }
        let parts: Vec<ShowKey> = ShowKey::ALL
            .into_iter()
            .filter(|key| key.form() == Form::Parts)
            .collect();
        assert_eq!(
            parts,
            [ShowKey::Speed],
            "`Show` holds one set of parts, `speed`: a second would need a field of its own"
        );
    }

    #[test]
    fn setting_a_row_back_to_true_clears_it_and_one_row_leaves_the_others_alone() {
        let hidden = Show::default()
            .set(ShowKey::Notes, "false")
            .and_then(|s| s.set(ShowKey::Splash, "false"))
            .unwrap_or_default();
        assert_eq!(hidden.row(ShowKey::Notes), Row::Hidden);
        assert_eq!(hidden.row(ShowKey::Splash), Row::Hidden);
        assert_eq!(hidden.row(ShowKey::Meter), Row::Shown);
        let back = hidden.set(ShowKey::Notes, "true").unwrap_or_default();
        assert_eq!(back.row(ShowKey::Notes), Row::Shown);
        assert_eq!(
            back.row(ShowKey::Splash),
            Row::Hidden,
            "the other is as it was"
        );
        assert_eq!(back.speed, SpeedParts::ALL, "and the speed too");
    }
}
