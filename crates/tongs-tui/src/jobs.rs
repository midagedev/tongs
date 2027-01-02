use crate::buffer::Buffer;
use crate::event::{JobLine, Mono};
use crate::layout::{more, window_slice};
use crate::msg::{Effect, Key, KeyCode};
use crate::sessions::{hints, hints_within, overlay_title, put_pair};
use crate::state::QUIT_WINDOW_MS;
use crate::status::elapsed;
use crate::style::{Palette, Role, Style, Tint};
use crate::text::Line;
use crate::todo::{INDENT, NONE_AT, TEXT_MIN};
use crate::width::{clean, display_width, exact, truncate_boundary};

// PIN(2026-12-18): design value. A followed log is read again once a second: a person reads a server's lines at that
// pace, and each read is at most 16 KiB of the file's end.
const FOLLOW_MS: u64 = 1_000;

// PIN(2026-12-18): design value. Three rows name what runs without taking a 24-row screen's transcript; `/jobs` has
// the rest, and the status rule counts them all.
const ROWS_MAX: usize = 3;

// PIN(2026-12-22): design value. The least of a followed job's title kept beside its key (`tongs · [3] …`); on a
// screen too narrow for both the title is drawn alone.
const TITLE_MIN: u16 = 12;

#[derive(Clone, Debug)]
pub(crate) struct Seen {
    pub(crate) line: JobLine,
    pub(crate) since: Mono,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct JobsSeen {
    rows: Vec<Seen>,
}

impl JobsSeen {
    pub(crate) fn told(&mut self, lines: Vec<JobLine>, now: Mono) {
        self.rows = lines
            .into_iter()
            .map(|line| Seen {
                since: Mono(now.0.saturating_sub(line.ran_ms)),
                line,
            })
            .collect();
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    pub(crate) fn running(&self) -> impl Iterator<Item = &Seen> {
        self.rows.iter().filter(|seen| seen.line.end.is_none())
    }

    pub(crate) fn to_next_second(&self, now: Mono) -> Option<u64> {
        self.running()
            .map(|seen| 1_000 - now.since(seen.since) % 1_000)
            .min()
    }
}

pub(crate) fn count_badge(running: usize, palette: Palette) -> Option<Line> {
    let noun = if running == 1 { "job" } else { "jobs" };
    (running > 0).then(|| Line::styled(&format!("{running} {noun}"), palette.style(Role::Dim)))
}

pub(crate) fn wanted_rows(running: usize, rows: u16) -> usize {
    if rows <= NONE_AT {
        0
    } else {
        running.min(ROWS_MAX)
    }
}

#[inline(never)]
pub(crate) fn live_rows(
    jobs: &JobsSeen,
    budget: usize,
    now: Mono,
    mark: (&str, Style),
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let running: Vec<&Seen> = jobs.running().collect();
    let more = running.len().saturating_sub(budget);
    let shown = if more > 0 {
        budget.saturating_sub(1)
    } else {
        budget
    };
    let mut rows: Vec<Line> = running
        .iter()
        .take(shown)
        .map(|seen| live_row(seen, now, mark, width, palette))
        .collect();
    if more > 0 && budget > 0 {
        let more = running.len() - shown;
        let words = format!("{INDENT}… {more} more · /jobs");
        rows.push(Line::styled(&words, palette.style(Role::Dim)).truncated(width));
    }
    rows
}

// WHY: one loop pushes every span, so a row's many pieces cost one copy of the span code and not one each.
#[inline(never)]
fn line_of(parts: &[(&str, Style)]) -> Line {
    let mut line = Line::new();
    for (text, style) in parts {
        line.push_text(text, *style);
    }
    line
}

fn live_row(seen: &Seen, now: Mono, mark: (&str, Style), width: u16, palette: Palette) -> Line {
    let [text, dim, faint] = [Role::Text, Role::Dim, Role::Faint].map(|role| palette.style(role));
    let head = format!(" [{}] ", seen.line.number);
    let time = elapsed(now.since(seen.since));
    let used = display_width(INDENT) + display_width(mark.0) + display_width(&head);
    let room = width.saturating_sub(used + 3 + display_width(&time));
    if room < TEXT_MIN {
        return line_of(&[(INDENT, text), mark, (&head, text), (&time, dim)]).truncated(width);
    }
    let command = truncate_boundary(&clean(&exact(first_line(&seen.line.command))), room);
    let left = room - display_width(&command);
    let last = clean(seen.line.last.trim());
    let last = if left >= TEXT_MIN + 3 {
        truncate_boundary(&last, left - 3)
    } else {
        String::new()
    };
    let gap = if last.is_empty() { "" } else { " · " };
    line_of(&[
        (INDENT, text),
        mark,
        (&head, text),
        (&command, text),
        (" · ", faint),
        (&time, dim),
        (gap, faint),
        (&last, dim),
    ])
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[derive(Debug, Default)]
pub(crate) struct JobsView {
    selected: usize,
    follow: Option<Follow>,
    armed: Option<(u64, Mono)>,
    said: Option<String>,
}

#[derive(Debug)]
struct Follow {
    number: u64,
    lines: Vec<String>,
    asked: Mono,
}

pub(crate) enum JobsStep {
    Stay(Vec<Effect>),
    Close,
}

impl JobsView {
    pub(crate) fn key(&mut self, key: Key, jobs: &JobsSeen, now: Mono) -> JobsStep {
        let ctrl = key.mods.ctrl && !key.mods.alt;
        if ctrl && matches!(key.code, KeyCode::Char('c' | 't' | 'o')) {
            return JobsStep::Close;
        }
        let armed = self.armed.take();
        self.said = None;
        let back = !ctrl && matches!(key.code, KeyCode::Esc | KeyCode::Char('q'));
        if self.follow.is_some() {
            if back {
                self.follow = None;
            }
            return JobsStep::Stay(Vec::new());
        }
        let last = jobs.rows.len().saturating_sub(1);
        self.selected = self.selected.min(last);
        let job = jobs.rows.get(self.selected).map(|seen| &seen.line);
        let up = !ctrl && matches!(key.code, KeyCode::Up | KeyCode::Char('k'));
        let down = !ctrl && matches!(key.code, KeyCode::Down | KeyCode::Char('j'));
        let stop = !ctrl && key.code == KeyCode::Char('x');
        if back {
            return JobsStep::Close;
        } else if up || down {
            self.selected = if down {
                (self.selected + 1).min(last)
            } else {
                self.selected.saturating_sub(1)
            };
        } else if let Some(job) = job.filter(|_| key.code == KeyCode::Enter) {
            self.follow = Some(Follow {
                number: job.number,
                lines: Vec::new(),
                asked: now,
            });
            return JobsStep::Stay(vec![Effect::JobTail { number: job.number }]);
        } else if let Some(job) = job.filter(|_| stop) {
            let number = job.number;
            if job.end.is_some() {
                self.said = Some(format!("[{number}] has ended"));
            } else if job.kept {
                self.said = Some(format!(
                    "[{number}] stays after tongs: tongs does not stop it"
                ));
            } else if armed
                .is_some_and(|(at, since)| at == number && now.since(since) < QUIT_WINDOW_MS)
            {
                return JobsStep::Stay(vec![Effect::Jobs {
                    words: format!("kill {number}"),
                }]);
            } else {
                self.armed = Some((number, now));
            }
        }
        JobsStep::Stay(Vec::new())
    }

    pub(crate) fn tail(&mut self, number: u64, lines: Vec<String>) {
        if let Some(follow) = self
            .follow
            .as_mut()
            .filter(|follow| follow.number == number)
        {
            follow.lines = lines;
        }
    }

    pub(crate) fn due(&mut self, now: Mono) -> Vec<Effect> {
        let mut due = Vec::new();
        if self
            .armed
            .is_some_and(|(_, since)| now.since(since) >= QUIT_WINDOW_MS)
        {
            self.armed = None;
            due.push(Effect::Redraw);
        }
        if let Some(follow) = self
            .follow
            .as_mut()
            .filter(|follow| now.since(follow.asked) >= FOLLOW_MS)
        {
            follow.asked = now;
            due.push(Effect::JobTail {
                number: follow.number,
            });
        }
        due
    }

    pub(crate) fn wait(&self, jobs: &JobsSeen, now: Mono) -> Option<u64> {
        let follow = self
            .follow
            .as_ref()
            .map(|follow| FOLLOW_MS.saturating_sub(now.since(follow.asked)).max(1));
        let armed = self
            .armed
            .map(|(_, since)| QUIT_WINDOW_MS.saturating_sub(now.since(since)))
            .filter(|left| *left > 0);
        [follow, armed, jobs.to_next_second(now)]
            .into_iter()
            .flatten()
            .min()
    }

    #[inline(never)]
    pub(crate) fn draw(&self, jobs: &JobsSeen, now: Mono, buf: &mut Buffer, palette: Palette) {
        let (w, h) = (buf.width(), buf.height());
        if w == 0 || h == 0 {
            return;
        }
        if let Some(follow) = &self.follow {
            let seen = jobs
                .rows
                .iter()
                .find(|seen| seen.line.number == follow.number);
            let what = seen.map_or_else(String::new, |seen| {
                format!(
                    "[{}] {}",
                    follow.number,
                    clean(&exact(first_line(&seen.line.command)))
                )
            });
            let keys = hints(&[("esc", "back")], palette);
            let title = overlay_title(&what, palette);
            // WHY: the way back outranks the rest of a long command, so the title gives up its end to keep the key; on a
            // screen too narrow for both, the key goes and the title has the row.
            let room = w.saturating_sub(keys.width() + 2);
            if room >= TITLE_MIN {
                put_pair(buf, 0, &title.truncated(room), Some(&keys));
            } else {
                put_pair(buf, 0, &title, None);
            }
            let foot = u16::from(seen.is_some() && h >= 3);
            let room = usize::from(h.saturating_sub(1 + foot));
            let skip = follow.lines.len().saturating_sub(room);
            for (y, text) in (1..).zip(follow.lines.iter().skip(skip)) {
                buf.put_line(
                    0,
                    y,
                    &Line::styled(&clean(text), palette.style(Role::Text)).truncated(w),
                    w,
                );
            }
            if let Some(seen) = seen.filter(|_| h >= 3) {
                let foot = format!("{} · {}", state_words(seen, now), seen.line.log);
                buf.put_line(
                    0,
                    h - 1,
                    &Line::styled(&foot, palette.style(Role::Dim)).truncated(w),
                    w,
                );
            }
            return;
        }
        let pairs = [
            ("↑↓", "move"),
            ("enter", "follow"),
            ("x", "stop"),
            ("esc", "close"),
        ];
        let keys = hints(&pairs, palette);
        let title = overlay_title("jobs", palette);
        // WHY: where the keys do not fit beside the title they take the row under it, so a narrow screen keeps them.
        let beside = title.width() + keys.width() + 2 <= w;
        put_pair(buf, 0, &title, beside.then_some(&keys));
        let under = !beside && h >= 4;
        if under {
            let mut row = Line::styled(INDENT, Style::DEFAULT);
            let room = w.saturating_sub(row.width());
            if let Some(keys) = hints_within(&pairs, room, palette) {
                row.append(&keys);
                buf.put_line(0, 1, &row, w);
            }
        }
        let foot = match (&self.armed, &self.said) {
            (Some((number, _)), _) => Some(hints(
                &[("x", &format!("again to stop [{number}]"))],
                palette,
            )),
            (None, Some(said)) => Some(Line::styled(said, palette.style(Role::Dim))),
            (None, None) => None,
        }
        .filter(|_| h >= 3);
        let top = if h >= 6 || under { 2 } else { 1 };
        let room = h.saturating_sub(top + u16::from(foot.is_some()));
        let selected = self.selected.min(jobs.rows.len().saturating_sub(1));
        let slice = window_slice(jobs.rows.len(), selected, usize::from(room));
        let mut y = top;
        if slice.above > 0 {
            buf.put_line(0, y, &more(slice.above, palette), w);
            y += 1;
        }
        for (at, seen) in jobs
            .rows
            .iter()
            .enumerate()
            .take(slice.end)
            .skip(slice.start)
        {
            let tint = (at == selected).then_some(Tint::Selected);
            let failed = seen.line.end.as_ref().is_some_and(|end| end.failed);
            let state = if failed { Role::Warn } else { Role::Dim };
            let [accent, text, said, faint, dim] =
                [Role::Accent, Role::Text, state, Role::Faint, Role::Dim].map(|role| {
                    tint.map_or_else(|| palette.style(role), |tint| palette.on(role, tint))
                });
            let mark = if tint.is_some() { "› " } else { "  " };
            let line = line_of(&[
                (mark, accent),
                (&format!("[{}] ", seen.line.number), text),
                (&state_words(seen, now), said),
                (" · ", faint),
                (&clean(&exact(first_line(&seen.line.command))), text),
                (" · ", faint),
                (&seen.line.log, dim),
            ]);
            buf.put_line(0, y, &line.truncated(w), w);
            y += 1;
        }
        if slice.below > 0 && y < h {
            buf.put_line(0, y, &more(slice.below, palette), w);
        }
        if let Some(foot) = foot {
            buf.put_line(0, h - 1, &foot.truncated(w), w);
        }
    }
}

fn state_words(seen: &Seen, now: Mono) -> String {
    match &seen.line.end {
        None if seen.line.kept => format!("running {} · stays", elapsed(now.since(seen.since))),
        None => format!("running {}", elapsed(now.since(seen.since))),
        Some(end) => format!("{} after {}", end.words, elapsed(seen.line.ran_ms)),
    }
}
