use std::path::PathBuf;

use super::*;
use crate::args::{Attached, Command as Line, Opening, parse};
use crate::config::{Chosen, Name, Named, Pick, Place, Setting, Var};

const ID: &str = "0123456789abcdef0123456789abcdef";
const TOKEN: &str = "dummy-token-replace-me";
const AT: u64 = 1_795_543_200_999;

fn session() -> SessionId {
    ID.parse().expect("a session id")
}

fn chat(line: &str) -> ChatArgs {
    let words: Vec<OsString> = line.split_whitespace().map(OsString::from).collect();
    match parse(&words, Attached::Elsewhere) {
        Ok(Line::Chat(args)) => *args,
        other => panic!("`{line}` is not a chat: {other:?}"),
    }
}

fn settings(endpoint: Option<(&str, Origin)>) -> Resolved {
    Resolved {
        endpoint: endpoint.map(|(value, origin)| Setting {
            value: value.to_owned(),
            origin,
        }),
        ..Resolved::default()
    }
}

fn resume_at(line: &str, settings: &Resolved, token: &str, cwd: &str) -> Option<ProgramResume> {
    let args = chat(line);
    let placement = Placement::new(
        args.work.as_ref().map(|work| work.display().to_string()),
        args.config.as_deref(),
        args.state_dir.as_deref(),
    );
    let placed = match &args.opening {
        Opening::Resume { placing, .. } => *placing,
        Opening::New | Opening::Continue => Placing::OnlyHere,
    };
    ProgramResume::of(
        &args,
        settings,
        &placement,
        placed,
        &OsString::from("tongs"),
        &|name| (name == RESUME_TOKEN).then(|| OsString::from(token)),
        &|| Ok(PathBuf::from(cwd)),
    )
}

fn resume(line: &str, settings: &Resolved) -> ProgramResume {
    let made = resume_at(line, settings, TOKEN, "/home/user/src/project");
    let mut made = made.expect("a terminal that reads reports");
    made.pid = 74877;
    made
}

fn arguments(line: &str, settings: &Resolved, engine: Option<&str>) -> String {
    let made = resume(line, settings);
    let command = made.command.expect("a command");
    command.argv(session(), session(), engine)[1..].join(" ")
}

fn body(bytes: &[u8]) -> String {
    let text = String::from_utf8(bytes.to_vec()).expect("text");
    let body = text
        .strip_prefix("\x1b]7577;")
        .and_then(|rest| rest.strip_suffix("\x1b\\"))
        .expect("one sequence");
    body.to_owned()
}

#[test]
fn a_report_is_signed_as_the_protocols_own_examples_are() {
    let token = Token(TOKEN.to_owned());
    for (text, mac) in [
        (
            "pid=74877:time=1795543200:argv=bnZpbQ==,LVM=,L2hvbWUvdXNlci8ubG9jYWwvc3RhdGUvbnZpbS9zZXNzaW9ucy84ZjJjMWQudmlt",
            "9dbb99bfb856749a87563839d7ce9062818d78cf25909db93f309e0cd3b1909b",
        ),
        (
            "pid=74877:time=1795543200:argv=bGF6eWdpdA==:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==",
            "35cb909805c380336efd3689a125acc774a9dec8422a1d21492ebec06ca758e1",
        ),
    ] {
        assert_eq!(body(&token.signed(text)), format!("{text}:mac={mac}"));
    }
    assert_eq!(
        body(&resume("chat", &settings(None)).cleared(AT)),
        "pid=74877:time=1795543200:clear=1:mac=c30603369f98fef581a4098be889175b0c74f0641e49f8b25f4326cb38f97c93",
        "the time is in whole seconds"
    );
}

#[test]
fn a_report_holds_the_command_and_its_folder_in_base64_and_never_the_token() {
    let bytes = resume("chat", &settings(None))
        .changed(session(), None, AT)
        .expect("the first report");
    let body = body(&bytes);
    let id = String::from_utf8(base64(ID.as_bytes())).expect("base64");
    let wanted = format!(
        "pid=74877:time=1795543200:argv=dG9uZ3M=,Y2hhdA==,LS1zZXNzaW9u,{id}:cwd=L2hvbWUvdXNlci9zcmMvcHJvamVjdA==:mac="
    );
    assert!(body.starts_with(&wanted), "{body}");
    assert!(!body.contains(TOKEN), "{body}");
}

#[test]
fn a_report_is_written_when_the_session_or_the_engine_changes_and_not_again_for_the_same() {
    let other = SessionId::from_bytes([9; 16]);
    let mut made = resume("chat", &settings(None));
    let mut told = |open, moved| made.changed(open, moved, AT).is_some();
    assert!(told(session(), None), "the start");
    assert!(!told(session(), None), "nothing changed");
    assert!(told(session(), Some("fast")), "/model");
    assert!(told(other, Some("fast")), "/new");
    assert!(!told(other, Some("fast")), "nothing changed");
}

#[test]
fn only_a_token_of_the_protocols_alphabet_and_length_makes_reports() {
    let made = |token: &str| resume_at("chat", &settings(None), token, "/w").is_some();
    assert!(made(TOKEN) && made(&"a".repeat(64)));
    for bad in [
        "",
        "short",
        &"a".repeat(65),
        "dummy token replace me",
        "dummy:token:replace:me",
    ] {
        assert!(!made(bad), "{bad:?}");
    }
}

fn started_on(name: &str, endpoint: Option<(&str, Origin)>) -> Resolved {
    Resolved {
        engine: Some(Chosen {
            name: Name::new(name).expect("a name"),
            pick: Pick::Default,
        }),
        ..settings(endpoint)
    }
}

#[test]
fn an_address_given_by_hand_is_repeated_and_one_of_the_file_is_not() {
    let at = |origin| settings(Some(("http://h:1", origin)));
    assert_eq!(
        arguments(
            "chat --endpoint http://h:1 --model m --key-env KEY --reuse whole --exclusive",
            &at(Origin::Flag),
            None
        ),
        format!(
            "chat --session {ID} --endpoint http://h:1 --model m --key-env KEY --reuse whole --exclusive"
        ),
        "the key's variable by name: the key itself is in no flag"
    );
    assert_eq!(
        arguments("chat", &at(Origin::Env(Var::Endpoint)), None),
        format!("chat --session {ID} --endpoint http://h:1"),
        "the variable may not be set where the terminal restores"
    );
    let file = Origin::file(Path::new("/c.json"), "engines.spark.endpoint".to_owned());
    assert_eq!(
        arguments(
            "chat",
            &started_on("spark", Some(("http://h:1", file))),
            Some("spark")
        ),
        format!("chat --session {ID} --engine=spark"),
        "by name also when the file or the session chose it: a session made by /new records no engine of its own"
    );
}

#[test]
fn the_flags_of_the_start_belong_to_the_engine_it_started_on_and_to_no_other() {
    let line = "chat --engine spark --endpoint http://h:1 --model big --no-tools";
    let settings = started_on("spark", Some(("http://h:1", Origin::Flag)));
    assert_eq!(
        arguments(line, &settings, Some("fast")),
        format!("chat --session {ID} --engine=fast --no-tools")
    );
    assert_eq!(
        arguments(line, &settings, Some("spark")),
        format!("chat --session {ID} --engine=spark --endpoint http://h:1 --model big --no-tools"),
        "also after /model came back to it"
    );
}

#[test]
fn what_held_the_chat_back_is_repeated_and_what_gave_it_more_is_not() {
    assert_eq!(
        arguments(
            "chat --no-tools --no-mcp --no-memory --no-skills --no-hooks --no-project-file --sandbox work-folder --freeze tests/** --freeze=--x --add-dir /d:ro",
            &settings(None),
            None
        ),
        format!(
            "chat --session {ID} --no-tools --no-mcp --no-memory --no-skills --no-hooks --no-project-file --sandbox work-folder --freeze tests/** --freeze=--x --add-dir /d:ro"
        )
    );
    let digest = "a".repeat(64);
    assert_eq!(
        arguments(
            &format!(
                "chat --allow-all --mode all --sandbox off --shell-env A --freeze-detect-only --trust-project-hooks {digest} --trust-folder-config {digest}"
            ),
            &settings(None),
            None
        ),
        format!("chat --session {ID}")
    );
}

#[test]
fn the_reported_command_is_one_the_parser_reads_back() {
    let by_flag = Resolved {
        config_place: Some(Place {
            path: PathBuf::from("c.json"),
            named: Named::Flag,
        }),
        ..Resolved::default()
    };
    let line = arguments(
        "chat --session 0a --here --work /w --config c.json --state-dir st --no-tools --sandbox work-folder --freeze a/** --freeze b/**",
        &by_flag,
        None,
    );
    let args = chat(&line);
    assert_eq!(
        (args.opening, args.work, args.config, args.state_dir),
        (
            Opening::Resume {
                id: ID.to_owned(),
                placing: Placing::HereAnyway
            },
            Some(PathBuf::from("/w")),
            Some(PathBuf::from("c.json")),
            Some(PathBuf::from("st"))
        )
    );
    assert_eq!(
        (args.no_tools, args.sandbox.as_deref(), args.freeze),
        (
            true,
            Some("work-folder"),
            vec!["a/**".to_owned(), "b/**".to_owned()]
        )
    );
}

#[test]
fn a_command_no_terminal_takes_clears_the_one_before_it() {
    let long = format!("chat --freeze {}", "x".repeat(MAX_BYTES));
    let many = format!("chat{}", " --freeze x".repeat(MAX_ARGUMENTS));
    for line in [long.as_str(), many.as_str()] {
        let bytes = resume(line, &settings(None))
            .changed(session(), None, AT)
            .expect("told");
        assert!(body(&bytes).contains(":clear=1:"), "{line}");
    }
    let mut odd = resume_at("chat", &settings(None), TOKEN, "/w/a\nb").expect("made");
    let bytes = odd.changed(session(), None, AT).expect("told");
    assert!(
        body(&bytes).contains(":clear=1:"),
        "a folder with a line break"
    );
}

#[test]
fn the_program_is_a_bare_name_as_typed_or_an_absolute_path() {
    let of = |name: &str| program_of(&OsString::from(name), Path::new("/w"));
    assert_eq!(of("tongs").as_deref(), Some("tongs"));
    assert_eq!(of("/opt/bin/tongs").as_deref(), Some("/opt/bin/tongs"));
    assert_eq!(of("target/tongs").as_deref(), Some("/w/target/tongs"));
    assert_eq!(of("./tongs").as_deref(), Some("/w/./tongs"));
    assert_eq!(of(""), None);
}
