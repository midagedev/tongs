//! The check after `write` and `edit`, through the tool layer: what the result says, what the session remembers between
//! calls, and what happens when a parser is missing, late, unreadable or cut by a cancel. The executor is scripted, so no
//! parser needs to be on the machine and the tests run the same on every platform.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    BoxFuture, By, CheckTable, Concluded, EditTool, EndOutcome, Engine, Event, ExecEnv, ExecError,
    ExecRequest, Executor, ExitReport, OutputEnd, Probe, RunningCommand, Sandbox, SandboxChoice,
    SandboxState, SchemaSubset, ShellConfig, ShellEnv, SkipWhy, Tool, ToolCx, ToolOutput, Toolbox,
    WriteTool,
};
use tongs_core::workfolder::WorkFolder;

use crate::support::{TempDir, bounded};

/// What the fake does when a program is started.
#[derive(Clone)]
enum Act {
    /// It exits with this code after writing this.
    Exits(i32, &'static str),
    /// It runs until it is ended.
    Hangs,
    /// The call's token has fired when it starts, and it would exit as `Exits` says.
    Cancels(CancellationToken, i32, &'static str),
}

/// What a started command was asked for, as the seat saw it.
#[derive(Clone, Debug)]
struct Seen {
    argv: Vec<String>,
    cwd: PathBuf,
    env: ExecEnv,
    /// The text of the file named by the last word, as it was when the command started.
    file: Option<String>,
}

/// A seat that has the programs it was told about and answers the others with `NotFound`, like a machine without them.
struct Seat {
    acts: BTreeMap<String, Act>,
    seen: Arc<Mutex<Vec<Seen>>>,
}

struct Process {
    events: VecDeque<Event>,
    hang: bool,
    ended: bool,
}

impl Executor for Seat {
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        let file = request
            .argv
            .last()
            .and_then(|last| fs::read_to_string(last).ok());
        self.seen.lock().expect("lock").push(Seen {
            argv: request.argv.clone(),
            cwd: request.cwd.as_path().to_path_buf(),
            env: request.env.clone(),
            file,
        });
        let program = request.argv.first().cloned().unwrap_or_default();
        let result: Result<Box<dyn RunningCommand>, ExecError> = match self.acts.get(&program) {
            None => Err(ExecError::Spawn {
                program,
                kind: io::ErrorKind::NotFound,
            }),
            Some(act) => {
                let (code, text, hang) = match act {
                    Act::Exits(code, text) => (*code, *text, false),
                    Act::Hangs => (0, "", true),
                    Act::Cancels(token, code, text) => {
                        // The cancel is already there when the tool starts reading the command.
                        token.cancel();
                        (*code, *text, false)
                    }
                };
                let mut events = VecDeque::new();
                if !text.is_empty() {
                    events.push_back(Event::Output(text.as_bytes().to_vec()));
                }
                events.push_back(Event::Exited {
                    exit: ExitReport::Code(code),
                    output: OutputEnd::Closed,
                    left: tongs_core::tools::LeftBehind::Nothing,
                });
                Ok(Box::new(Process {
                    events,
                    hang,
                    ended: false,
                }))
            }
        };
        Box::pin(async move { result })
    }
}

impl RunningCommand for Process {
    fn next(&mut self) -> BoxFuture<'_, Result<Event, ExecError>> {
        Box::pin(async move {
            if self.hang && !self.ended {
                std::future::pending::<()>().await;
            }
            self.events.pop_front().ok_or(ExecError::Finished)
        })
    }

    fn end(&mut self) -> BoxFuture<'_, Result<EndOutcome, ExecError>> {
        Box::pin(async move {
            self.ended = true;
            Ok(EndOutcome::Signalled)
        })
    }
}

/// A session: a folder, a context whose seat is scripted, and the file tools with the table they were given.
struct Rig {
    dir: TempDir,
    cx: ToolCx,
    write: WriteTool,
    edit: EditTool,
    seen: Arc<Mutex<Vec<Seen>>>,
}

/// The shell configuration of the rigs: the host's `PATH` and a sandbox that confines nothing, with a temp folder when
/// `temp` is given (what a session that made one has) and none otherwise.
fn config(temp: Option<PathBuf>) -> ShellConfig {
    let state = match temp {
        Some(temp) => SandboxState::resolve(
            SandboxChoice::Default,
            &Probe::ready(Engine::Landlock { abi: 3 }),
            Some(temp),
            &[],
        ),
        None => SandboxState::resolve(
            SandboxChoice::Named(Sandbox::Off),
            &Probe::ready(Engine::Landlock { abi: 3 }),
            None,
            &[],
        ),
    };
    ShellConfig {
        env: ShellEnv::new([("PATH", "/usr/bin")]),
        ..ShellConfig::under(state)
    }
}

fn rig_with(test: &str, table: CheckTable, acts: &[(&str, Act)], with_temp: bool) -> Rig {
    let dir = TempDir::new(test);
    let temp = with_temp.then(|| dir.dir("session-temp"));
    let work_dir = dir.dir("work");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seat = Seat {
        acts: acts
            .iter()
            .map(|(program, act)| ((*program).to_owned(), act.clone()))
            .collect(),
        seen: Arc::clone(&seen),
    };
    let work = WorkFolder::new([&work_dir]).expect("grant the folder");
    let cx = ToolCx::new(work, Arc::new(seat)).with_shell(config(temp));
    Rig {
        dir,
        cx,
        write: WriteTool::with_checks(table.clone()).expect("spec"),
        edit: EditTool::with_checks(table).expect("spec"),
        seen,
    }
}

/// A session with the default table: the built-in scan speaks and no command is started.
fn scan_only(test: &str) -> Rig {
    rig_with(test, CheckTable::default(), &[], false)
}

impl Rig {
    fn file(&self, rel: &str) -> String {
        fs::read_to_string(self.dir.join("work").join(rel)).expect("the file")
    }

    fn started(&self) -> Vec<Seen> {
        self.seen.lock().expect("lock").clone()
    }

    async fn write(&self, path: &str, content: &str) -> ToolOutput {
        self.write_with(path, content, &CancellationToken::new())
            .await
    }

    async fn write_with(
        &self,
        path: &str,
        content: &str,
        cancel: &CancellationToken,
    ) -> ToolOutput {
        let arguments = json!({"path": path, "content": content}).to_string();
        let plan = self.write.plan(&arguments, &self.cx).expect("plans");
        bounded("write", self.write.run(plan, &self.cx, cancel))
            .await
            .expect("a write that was made is a success")
    }

    async fn edit(&self, path: &str, old: &str, new: &str) -> ToolOutput {
        let arguments = json!({"path": path, "old_text": old, "new_text": new}).to_string();
        let plan = self.edit.plan(&arguments, &self.cx).expect("plans");
        bounded(
            "edit",
            self.edit.run(plan, &self.cx, &CancellationToken::new()),
        )
        .await
        .expect("runs")
    }
}

const ADD_CUT: &str = "function add(a, b) {\n  return a + b;\n";

// ---- the built-in scan, no parser ----

#[tokio::test]
async fn a_write_that_is_clean_or_of_a_kind_nothing_reads_is_the_tools_own_line_and_no_record() {
    let rig = scan_only("check_quiet");
    let clean = rig.write("ok.js", "function f() { return 1; }\n").await;
    assert_eq!(
        clean.text(),
        "created ok.js (27 bytes)",
        "a clean scan says nothing: the bytes are what they were before the check existed"
    );
    assert_eq!(
        clean.check().map(|record| (&record.by, record.concluded)),
        Some((&By::Scan, Concluded::Clean)),
        "but the journal keeps that it was checked"
    );
    let notes = rig.write("notes.txt", "a ( b { 'c\n").await;
    assert_eq!(
        notes.text(),
        "created notes.txt (11 bytes)",
        "a kind the scan does not read is left alone"
    );
    assert_eq!(notes.check(), None, "and nothing is recorded");
    assert!(rig.started().is_empty(), "no command was started");
}

#[tokio::test]
async fn a_write_cut_off_inside_a_block_says_which_opener_was_never_closed() {
    let rig = scan_only("check_cut");
    let said = rig.write("add.js", ADD_CUT).await;
    assert_eq!(
        said.text(),
        "created add.js (37 bytes)\nnote: check add.js (balance scan): 1 new\nadd.js:1: `{` opened here is never closed\n    function add(a, b) {",
        "the tool's line first, then the marker, the count, the finding and the text of its line"
    );
    let record = said.check().expect("a record");
    assert_eq!(
        (record.open, record.new, record.concluded),
        (1, 1, Concluded::Found),
        "one open, one new"
    );
    assert_eq!(
        rig.file("add.js"),
        ADD_CUT,
        "the check changed nothing: the file is what was written"
    );
}

#[tokio::test]
async fn an_edit_that_moves_a_finding_down_reports_none_new_and_one_still_open_and_the_fix_clears_it()
 {
    let rig = scan_only("check_edits");
    rig.write("add.js", ADD_CUT).await;
    let moved = rig
        .edit(
            "add.js",
            "function add(a, b) {",
            "// adds\nfunction add(a, b) {",
        )
        .await;
    assert_eq!(
        moved.text(),
        "edited add.js (line 1)\nnote: check add.js (balance scan): no new, 1 still open",
        "the same finding, now on line 2, is not new"
    );
    let third = rig.edit("add.js", "a + b", "a - b").await;
    assert_eq!(
        third.text(),
        "edited add.js (line 3)\nnote: check add.js (balance scan): no new, 1 still open\nsame findings remain since 2 edits",
        "three checks of the same finding: the note says so, as a fact"
    );
    let fixed = rig
        .edit("add.js", "  return a - b;\n", "  return a - b;\n}\n")
        .await;
    assert_eq!(
        fixed.text(),
        "edited add.js (lines 3-4)\nnote: check add.js (balance scan): no findings now; 1 were open",
        "the finding is gone"
    );
    let again = rig.edit("add.js", "a - b", "a * b").await;
    assert_eq!(
        again.text(),
        "edited add.js (line 3)",
        "and a clean file is silent again"
    );
}

#[tokio::test]
async fn an_edit_that_adds_a_defect_reports_it_new_beside_the_one_still_open() {
    let rig = scan_only("check_new_beside_old");
    rig.write("add.js", ADD_CUT).await;
    let worse = rig.edit("add.js", "a + b;", "foo(a + b;").await;
    assert_eq!(
        worse.text(),
        "edited add.js (line 2)\nnote: check add.js (balance scan): 1 new, 1 still open\nadd.js:2: `(` opened here is never closed\n    return foo(a + b;",
        "the new finding is shown; the old one is counted"
    );
}

#[tokio::test]
async fn findings_are_remembered_per_file() {
    let rig = scan_only("check_per_file");
    rig.write("a.js", "f(\n").await;
    let other = rig.write("b.js", "f(\n").await;
    assert!(
        other.text().contains("1 new"),
        "the same defect in another file is new there: {}",
        other.text()
    );
}

#[tokio::test]
async fn json_that_parses_says_so_and_json_that_does_not_names_the_parsers_words() {
    let rig = scan_only("check_json");
    let good = rig.write("a.json", "{\"a\": [1, 2]}\n").await;
    assert_eq!(
        good.text(),
        "created a.json (14 bytes)\nnote: check a.json (json): passed",
        "a real parse ran, and its pass is said once"
    );
    let bad = rig.write("b.json", "{\"a\": [1, 2,\n \"b\": 3}\n").await;
    assert_eq!(
        bad.text(),
        "created b.json (22 bytes)\nnote: check b.json (json): 1 new\nb.json:2: expected `,` or `]`\n    \"b\": 3}",
        "the parser's message and the text of its line"
    );
    let jsonc = rig
        .write("tsconfig.json", "{\n  // a comment\n  \"a\": 1,\n}\n")
        .await;
    assert_eq!(
        jsonc.text(),
        "created tsconfig.json (29 bytes)",
        "JSON with comments is read by the tools that use it: silent"
    );
    assert_eq!(
        jsonc.check().map(|record| record.concluded),
        Some(Concluded::Unsure),
        "and recorded as one the check could not tell"
    );
}

// ---- a parser on the machine ----

const NODE_SAYS_LINE_7: &str = "/t/check-1.js:6\n  let let = 2;\n      ^^^\n\nSyntaxError: let is disallowed as a lexically bound name\n";

const NODE_SAYS: &str = "/x/let.js:1\nlet let = 1;\n    ^^^\n\nSyntaxError: let is disallowed as a lexically bound name\n    at wrapSafe (node:internal/modules/cjs/loader:1787:18)\n\nNode.js v24.16.0\n";

fn with_node(test: &str, act: Act) -> Rig {
    rig_with(test, CheckTable::builtin(), &[("node", act)], false)
}

#[tokio::test]
async fn a_parser_that_ran_gives_the_verdict_and_replaces_the_scans_and_is_started_as_shell_starts_a_command()
 {
    let rig = with_node("check_parser_found", Act::Exits(1, NODE_SAYS));
    let said = rig.write("let.js", "let let = 1;\n").await;
    assert_eq!(
        said.text(),
        "created let.js (13 bytes)\nnote: check let.js (node --check): 1 new\nlet.js:1: let is disallowed as a lexically bound name\n    let let = 1;",
        "the scan found nothing in this file; the parser's finding is the result, with no path or stack of its own"
    );
    let started = rig.started();
    let one = started.first().expect("one command");
    let file = rig.dir.join("work").join("let.js");
    assert_eq!(
        one.argv,
        [
            "node".to_owned(),
            "--check".to_owned(),
            file.display().to_string()
        ],
        "the parser's words, then the file's path as the last"
    );
    assert_eq!(one.cwd, rig.dir.join("work"), "in the work folder");
    assert_eq!(
        one.env,
        ExecEnv::Only(ShellEnv::new([("PATH", "/usr/bin")])),
        "with the host's allow-list and nothing else: the environment shell gives the model"
    );
    assert_eq!(
        one.file.as_deref(),
        Some("let let = 1;\n"),
        "on the file as it was written, already in place"
    );
    assert_eq!(
        said.check().map(|record| record.by.clone()),
        Some(By::Parser("node --check".to_owned())),
        "the journal says who judged"
    );
}

/// A parser is started without asking, on a path the model chose: a file named like an option must never be read as one.
#[tokio::test]
async fn a_file_named_like_an_option_is_handed_to_the_parser_by_its_absolute_path() {
    let rig = with_node("check_option_name", Act::Exits(0, ""));
    rig.write("-r.js", "const a = 1;\n").await;
    let started = rig.started();
    let word = started
        .first()
        .and_then(|one| one.argv.last())
        .expect("a command was started");
    assert!(
        !word.starts_with('-'),
        "the last word is never an option of the parser: {word}"
    );
    assert_eq!(
        word,
        &rig.dir.join("work").join("-r.js").display().to_string(),
        "it is the absolute path of the file"
    );
}

#[tokio::test]
async fn a_parser_that_passes_says_so_in_one_line_and_is_started_again_for_the_next_write() {
    let rig = with_node("check_parser_pass", Act::Exits(0, ""));
    let said = rig.write("a.js", "const a = 1;\n").await;
    assert_eq!(
        said.text(),
        "created a.js (13 bytes)\nnote: check a.js (node --check): passed",
        "a real parse passed"
    );
    rig.edit("a.js", "1", "2").await;
    assert_eq!(rig.started().len(), 2, "each write is parsed");
}

#[tokio::test]
async fn a_parser_that_is_not_on_the_machine_is_asked_for_once_and_the_scan_speaks() {
    let rig = rig_with("check_absent", CheckTable::builtin(), &[], false);
    let first = rig.write("a.js", "f(\n").await;
    assert_eq!(
        first.text(),
        "created a.js (3 bytes)\nnote: check a.js (balance scan): 1 new\na.js:1: `(` opened here is never closed\n    f(",
        "the scan's word, and nothing about a parser that is missing"
    );
    assert_eq!(
        first
            .check()
            .and_then(|record| record.skipped.clone())
            .map(|skipped| (skipped.program, skipped.why)),
        Some(("node".to_owned(), SkipWhy::Absent)),
        "the journal names it"
    );
    rig.write("b.js", "g(\n").await;
    assert_eq!(
        rig.started().len(),
        1,
        "found missing once, not started again this session"
    );
}

#[tokio::test]
async fn a_parser_that_fails_in_words_nobody_reads_leaves_the_verdict_to_the_scan() {
    let rig = with_node(
        "check_not_understood",
        Act::Exits(1, "node: bad option: --check\n"),
    );
    let said = rig.write("a.js", "f(\n").await;
    assert!(
        said.text().contains("(balance scan)"),
        "the scan spoke: {}",
        said.text()
    );
    assert_eq!(
        said.check()
            .and_then(|record| record.skipped.clone())
            .map(|skipped| skipped.why),
        Some(SkipWhy::NotUnderstood),
        "and the record says why the parser did not"
    );
}

#[tokio::test]
async fn module_syntax_in_a_plain_script_is_a_verdict_about_loading_and_the_scan_speaks() {
    let rig = with_node(
        "check_module",
        Act::Exits(
            1,
            "/x/a.js:1\nimport a from 'a';\n^^^^^^\n\nSyntaxError: Cannot use import statement outside a module\n",
        ),
    );
    let said = rig.write("a.js", "import a from 'a';\n").await;
    assert_eq!(
        said.text(),
        "created a.js (19 bytes)",
        "the scan finds nothing and says nothing"
    );
    assert_eq!(
        said.check()
            .and_then(|record| record.skipped.clone())
            .map(|skipped| skipped.why),
        Some(SkipWhy::Context),
        "the record names the reason"
    );
}

#[tokio::test]
async fn a_cancel_while_the_parser_runs_leaves_the_write_a_success_with_the_scans_word() {
    let token = CancellationToken::new();
    let rig = with_node("check_cancel", Act::Cancels(token.clone(), 0, ""));
    let said = rig.write_with("a.js", "f(\n", &token).await;
    assert!(
        said.text().starts_with("created a.js (3 bytes)"),
        "the call is the write's: {}",
        said.text()
    );
    assert_eq!(rig.file("a.js"), "f(\n", "the file was written and stays");
    assert_eq!(
        said.check()
            .and_then(|record| record.skipped.clone())
            .map(|skipped| skipped.why),
        Some(SkipWhy::Cancelled),
        "the record says the parser was cut"
    );
}

#[tokio::test(start_paused = true)]
async fn a_parser_that_runs_past_two_seconds_is_ended_and_the_scan_speaks() {
    let rig = with_node("check_timeout", Act::Hangs);
    let said = rig.write("a.js", "f(\n").await;
    assert!(
        said.text().contains("(balance scan)"),
        "the scan spoke: {}",
        said.text()
    );
    assert_eq!(
        said.check()
            .and_then(|record| record.skipped.clone())
            .map(|skipped| skipped.why),
        Some(SkipWhy::TimedOut),
        "the record says the parser was too slow"
    );
}

#[tokio::test]
async fn a_row_the_person_added_is_run_and_read_for_a_path_line_message() {
    let table = CheckTable::default()
        .with("lua", &["luac".to_owned(), "-p".to_owned()])
        .expect("a row");
    let rig = rig_with(
        "check_lua",
        table,
        &[(
            "luac",
            Act::Exits(1, "luac: x.lua:3: unexpected symbol near 'end'\n"),
        )],
        false,
    );
    let said = rig.write("x.lua", "a = 1\nb = 2\nend\n").await;
    assert_eq!(
        said.text(),
        "created x.lua (16 bytes)\nnote: check x.lua (luac): 1 new\nx.lua:3: unexpected symbol near 'end'\n    end",
        "a kind the scan does not read, judged by their command"
    );
}

#[tokio::test]
async fn a_row_taken_away_leaves_the_scan_and_no_command() {
    let table = CheckTable::builtin().with("js", &[]).expect("a row");
    let rig = rig_with(
        "check_row_off",
        table,
        &[("node", Act::Exits(1, NODE_SAYS))],
        false,
    );
    let said = rig.write("let.js", "let let = 1;\n").await;
    assert_eq!(
        said.text(),
        "created let.js (13 bytes)",
        "the scan finds nothing"
    );
    assert!(rig.started().is_empty(), "and no command was started");
}

// ---- an HTML page ----

const PAGE: &str = "<!doctype html>\n<html>\n<body>\n<script>\nconst a = 1;\nfunction f() {\n  let let = 2;\n}\n</script>\n<p>hi</p>\n<script type=\"module\">\nimport x from './x.js';\nconst b = 2;\n</script>\n</body>\n</html>\n";

#[tokio::test]
async fn a_page_is_parsed_script_by_script_in_files_that_keep_the_pages_own_line_numbers() {
    let rig = rig_with(
        "check_html",
        CheckTable::builtin(),
        &[("node", Act::Exits(0, ""))],
        true,
    );
    let said = rig.write("page.html", PAGE).await;
    let started = rig.started();
    assert_eq!(
        started.len(),
        2,
        "the classic scripts and the modules are two files"
    );
    let (classic, module) = (&started[0], &started[1]);
    assert!(
        classic
            .argv
            .last()
            .is_some_and(|file| std::path::Path::new(file)
                .extension()
                .is_some_and(|ext| ext == "js")),
        "{:?}: the classic scripts in a .js file",
        classic.argv
    );
    assert_eq!(
        classic.file.as_deref(),
        Some("\n\n\n\nconst a = 1;\nfunction f() {\n  let let = 2;\n}\n"),
        "the script's body at the line it has in the page: the lines above it are blank, so a line of the file is the same line of the page"
    );
    assert!(
        module
            .argv
            .last()
            .is_some_and(|file| std::path::Path::new(file)
                .extension()
                .is_some_and(|ext| ext == "mjs")),
        "{:?}: the modules in a .mjs file, where `import` and top-level `await` are the syntax",
        module.argv
    );
    assert_eq!(
        module.file.as_deref(),
        Some("\n\n\n\n\n\n\n\n\n\n\nimport x from './x.js';\nconst b = 2;\n"),
        "the module's body starts on line 11 of the page"
    );
    assert_eq!(
        said.text(),
        "created page.html (190 bytes)\nnote: check page.html (node --check): passed",
        "both parsed: {}",
        said.text()
    );
    assert_eq!(
        fs::read_dir(rig.dir.join("session-temp"))
            .expect("the temp folder")
            .count(),
        0,
        "the files written for the parser are taken away"
    );
}

#[tokio::test]
async fn a_syntax_error_in_a_pages_script_is_reported_on_the_pages_line() {
    let rig = rig_with(
        "check_html_error",
        CheckTable::builtin(),
        &[("node", Act::Exits(1, NODE_SAYS_LINE_7))],
        true,
    );
    let said = rig
        .write("page.html", "<!doctype html>\n<body>\n<script>\nconst a = 1;\nfunction f() {\n  let let = 2;\n}\n</script>\n</body>\n")
        .await;
    assert_eq!(
        said.text().lines().nth(1),
        Some("note: check page.html (node --check): 1 new"),
        "the parser judged the page: {}",
        said.text()
    );
    assert!(
        said.text()
            .contains("page.html:6: let is disallowed as a lexically bound name\n    let let = 2;"),
        "its line is the page's line, and the evidence is the page's text: {}",
        said.text()
    );
}

#[tokio::test]
async fn a_page_whose_scripts_pass_is_checked_for_its_markup_too() {
    let rig = rig_with(
        "check_html_markup",
        CheckTable::builtin(),
        &[("node", Act::Exits(0, ""))],
        true,
    );
    let said = rig
        .write(
            "page.html",
            "<p>a</p>\n<script>const a = 1;</script>\n<!-- never closed\n",
        )
        .await;
    assert_eq!(
        said.text(),
        "created page.html (57 bytes)\nnote: check page.html (node --check): 1 new\npage.html:3: comment `<!--` opened here is not closed before the end of the file\n    <!-- never closed",
        "the scripts are the parser's, the markup is the scan's"
    );
}

#[tokio::test]
async fn a_page_with_no_temp_folder_in_the_session_is_checked_by_the_scan_alone() {
    let rig = rig_with(
        "check_html_no_temp",
        CheckTable::builtin(),
        &[("node", Act::Exits(0, ""))],
        false,
    );
    let said = rig
        .write("page.html", "<script>\nfunction f() {\n</script>\n")
        .await;
    assert!(
        said.text().contains("(balance scan)") && said.text().contains("page.html:2:"),
        "the scan found the open block in the script, at the page's line: {}",
        said.text()
    );
    assert!(rig.started().is_empty(), "no command was started");
    assert_eq!(
        said.check()
            .and_then(|record| record.skipped.clone())
            .map(|skipped| skipped.why),
        Some(SkipWhy::NoTemp),
        "and the record says why"
    );
}

#[tokio::test]
async fn two_scripts_that_each_declare_a_name_are_not_one_scripts_redeclaration() {
    let rig = rig_with(
        "check_html_redeclared",
        CheckTable::builtin(),
        &[(
            "node",
            Act::Exits(
                1,
                "/t/c.js:2\nconst a = 2;\n      ^\n\nSyntaxError: Identifier 'a' has already been declared\n",
            ),
        )],
        true,
    );
    let said = rig
        .write(
            "page.html",
            "<script>\nconst a = 1;\n</script>\n<script>\nconst a = 2;\n</script>\n",
        )
        .await;
    assert_eq!(
        said.text(),
        "created page.html (64 bytes)",
        "read as one file the scripts would clash; the scan finds nothing and says nothing"
    );
    assert_eq!(
        said.check()
            .and_then(|record| record.skipped.clone())
            .map(|skipped| skipped.why),
        Some(SkipWhy::Context),
        "the record names the reason"
    );
}

// ---- through the registry ----

#[tokio::test]
async fn the_registry_a_host_builds_hands_its_table_to_write_and_edit() {
    let dir = TempDir::new("check_registry");
    let work = dir.dir("work");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let seat = Seat {
        acts: BTreeMap::from([("node".to_owned(), Act::Exits(0, ""))]),
        seen: Arc::clone(&seen),
    };
    let cx = ToolCx::new(WorkFolder::new([&work]).expect("grant"), Arc::new(seat))
        .with_shell(config(None));
    let registry = Toolbox::builtin_registry_with(SchemaSubset::BLOOMERY, &CheckTable::builtin())
        .expect("registers");
    let gate = tongs_core::tools::ApprovalGate::new(
        Arc::new(tongs_core::tools::AllowAll),
        tongs_core::tools::ApprovalPolicy::default(),
    );
    let toolbox = Toolbox::new(registry, cx, gate);
    let executed = bounded(
        "write",
        toolbox.execute(
            "write",
            &json!({"path": "a.js", "content": "const a = 1;\n"}).to_string(),
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("runs");
    assert_eq!(
        executed.output.text(),
        "created a.js (13 bytes)\nnote: check a.js (node --check): passed",
        "the table reached the tool"
    );
    assert_eq!(seen.lock().expect("lock").len(), 1, "one command");
}
