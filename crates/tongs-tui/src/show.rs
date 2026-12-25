use serde::{Deserialize, Serialize};

use crate::event::UiVerdict;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Row {
    #[default]
    Shown,
    Hidden,
}

impl Row {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Row::Shown => "true",
            Row::Hidden => "false",
        }
    }

    fn parse(text: &str) -> Option<Row> {
        match text {
            "true" => Some(Row::Shown),
            "false" => Some(Row::Hidden),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Part {
    Decode,
    Prompt,
    FirstToken,
}

impl Part {
    pub const ALL: [Part; 3] = [Part::Decode, Part::Prompt, Part::FirstToken];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Part::Decode => "decode",
            Part::Prompt => "prompt",
            Part::FirstToken => "first_token",
        }
    }

    fn parse(word: &str) -> Option<Part> {
        Part::ALL.into_iter().find(|part| part.word() == word)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "Vec<Part>", into = "Vec<Part>")]
pub struct SpeedParts {
    decode: bool,
    prompt: bool,
    first_token: bool,
}

impl Default for SpeedParts {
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
    pub const ALL: SpeedParts = SpeedParts {
        decode: true,
        prompt: true,
        first_token: true,
    };

    pub const NONE: SpeedParts = SpeedParts {
        decode: false,
        prompt: false,
        first_token: false,
    };

    #[must_use]
    pub fn of(parts: &[Part]) -> SpeedParts {
        SpeedParts {
            decode: parts.contains(&Part::Decode),
            prompt: parts.contains(&Part::Prompt),
            first_token: parts.contains(&Part::FirstToken),
        }
    }

    #[must_use]
    pub const fn has(self, part: Part) -> bool {
        match part {
            Part::Decode => self.decode,
            Part::Prompt => self.prompt,
            Part::FirstToken => self.first_token,
        }
    }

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Thinking {
    Line,
    #[default]
    Full,
    Off,
}

impl Thinking {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Thinking::Line => "line",
            Thinking::Full => "full",
            Thinking::Off => "off",
        }
    }

    fn parse(text: &str) -> Option<Thinking> {
        match text {
            "line" | "true" => Some(Thinking::Line),
            "full" => Some(Thinking::Full),
            "off" | "false" => Some(Thinking::Off),
            _ => None,
        }
    }

    #[must_use]
    pub const fn next(self) -> Thinking {
        match self {
            Thinking::Line => Thinking::Full,
            Thinking::Full => Thinking::Off,
            Thinking::Off => Thinking::Line,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Parts,
    Row,
    Thinking,
}

impl Form {
    #[must_use]
    pub const fn rule(self) -> &'static str {
        match self {
            Form::Parts => "is not all, off, or a list of decode, prompt and first_token",
            Form::Row => "is not true or false",
            Form::Thinking => "is not line, full, off, true or false",
        }
    }
}

macro_rules! choices {
    ($($variant:ident: $word:literal, $form:ident, $about:literal;)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum ShowKey {
            $(
                $variant,
            )+
        }

        const CHOICES: usize = [$($word),+].len();

        impl ShowKey {
            pub const ALL: [ShowKey; CHOICES] = [$(ShowKey::$variant),+];

            pub const TABLE: &'static [(&'static str, &'static str)] = &[$(($word, $about)),+];

            #[must_use]
            pub const fn word(self) -> &'static str {
                match self {
                    $(ShowKey::$variant => $word,)+
                }
            }

            #[must_use]
            pub const fn path(self) -> &'static str {
                match self {
                    $(ShowKey::$variant => concat!("show.", $word),)+
                }
            }

            #[must_use]
            pub const fn about(self) -> &'static str {
                match self {
                    $(ShowKey::$variant => $about,)+
                }
            }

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
        "true or false (the default): the reuse meter row after every turn; a turn whose reuse fell below the floor is drawn whatever this says, and the status row has the share after each turn";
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
    Jobs: "jobs", Row,
        "true (the default) or false: a row above the status rule for each running background job, with its number, command, time and last line of output; the rule's `N jobs` count stays whatever this says";
}

impl ShowKey {
    #[must_use]
    pub fn parse(word: &str) -> Option<ShowKey> {
        ShowKey::ALL.into_iter().find(|key| key.word() == word)
    }

    #[must_use]
    pub const fn rule(self) -> &'static str {
        self.form().rule()
    }

    const fn bit(self) -> u32 {
        1 << self as u32
    }
}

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

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if takes the field by reference"
)]
fn is_true(flag: &bool) -> bool {
    *flag
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Show {
    pub speed: SpeedParts,
    #[serde(default = "whole_by_default", skip_serializing_if = "is_true")]
    whole: bool,
    hidden: Hidden,
}

fn whole_by_default() -> bool {
    true
}

impl Default for Show {
    fn default() -> Self {
        Self {
            speed: SpeedParts::default(),
            whole: true,
            hidden: Hidden(ShowKey::Meter.bit()),
        }
    }
}

impl Show {
    #[must_use]
    pub const fn row(self, key: ShowKey) -> Row {
        if self.hidden.0 & key.bit() != 0 {
            Row::Hidden
        } else {
            Row::Shown
        }
    }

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

    #[must_use]
    pub fn thinking_cycled(self) -> Show {
        let next = self.thinking().next();
        self.set(ShowKey::Thinking, next.word()).unwrap_or(self)
    }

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

    #[must_use]
    pub fn value(self, key: ShowKey) -> String {
        match key.form() {
            Form::Parts => self.speed.words(),
            Form::Row => self.row(key).word().to_owned(),
            Form::Thinking => self.thinking().word().to_owned(),
        }
    }

    #[must_use]
    pub fn draws_meter(self, verdict: Option<&UiVerdict>) -> bool {
        self.row(ShowKey::Meter) == Row::Shown || matches!(verdict, Some(UiVerdict::Missed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_hides_the_meter_alone_and_every_value_prints_as_the_word_that_sets_it() {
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
        assert_eq!(shown.value(ShowKey::Meter), "false");
        assert_eq!(shown.hidden, Hidden(ShowKey::Meter.bit()));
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
        // WHY: the cycle, and that it changes nothing else.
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
        // WHY: a log without the figure is the default; one that hid the thought by its old word still hides it.
        let old_hidden: Show = serde_json::from_str(
            r#"{"speed":["decode","prompt","first_token"],"hidden":["thinking"]}"#,
        )
        .unwrap_or_default();
        assert_eq!(old_hidden.thinking(), Thinking::Off);
        let old_shown: Show =
            serde_json::from_str(r#"{"speed":["decode","prompt","first_token"],"hidden":[]}"#)
                .unwrap_or_default();
        let all = Show::default().set(ShowKey::Meter, "true");
        assert_eq!(
            Ok(old_shown),
            all,
            "no figure: whole, and the meter that log drew"
        );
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
        let shown = Show::default()
            .set(ShowKey::Meter, "true")
            .unwrap_or_default();
        assert!(shown.draws_meter(None));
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
        assert_eq!(hidden.row(ShowKey::Eyes), Row::Shown);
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
