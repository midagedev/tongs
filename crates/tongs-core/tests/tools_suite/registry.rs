//! The registry: fixed order, schema checks at registration and at call time, the constrainable flag, and a host's own
//! tool registered beside the built-in ones.

use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    BoxFuture, Effect, Near, Plan, Registry, SchemaSubset, Tool, ToolCx, ToolError, ToolOutput,
    ToolSpec, Toolbox,
};

use crate::support::{TempDir, cx_over, toolbox};

/// A host tool: one string argument, a `Host` effect, a fixed answer.
struct Echo {
    spec: ToolSpec,
}

impl Echo {
    fn new(name: &str, schema: &str) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(name, "Echoes its text.", schema)?,
        })
    }
}

const ECHO_SCHEMA: &str = r#"{"type":"object","properties":{"text":{"type":"string","maxLength":20}},"required":["text"],"additionalProperties":false}"#;

impl Tool for Echo {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Host {
                class: "echo".to_owned(),
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        _cx: &'a ToolCx,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { Ok(ToolOutput::new(format!("echo: {}", plan.arguments()))) })
    }
}

#[test]
fn the_built_in_tools_register_in_their_fixed_order() {
    let registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    let names: Vec<&str> = registry.specs().map(|spec| spec.name().as_str()).collect();
    assert_eq!(
        names,
        [
            "read", "list", "grep", "write", "edit", "move", "shell", "page"
        ],
        "the header's tool list is in this order every time"
    );
    assert_eq!(registry.len(), 8, "eight tools");
    assert!(!registry.is_empty(), "not empty");
}

#[test]
fn the_specs_are_the_same_bytes_every_time_and_every_schema_is_valid_json() {
    let one = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("registry");
    let two = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("registry");
    let bytes = |registry: &Registry| -> Vec<(String, String, String)> {
        registry
            .specs()
            .map(|spec| {
                (
                    spec.name().to_string(),
                    spec.description().to_owned(),
                    spec.schema().text().to_owned(),
                )
            })
            .collect()
    };
    assert_eq!(
        bytes(&one),
        bytes(&two),
        "two builds of the registry carry the same bytes"
    );
    for (name, description, schema) in bytes(&one) {
        assert!(
            !description.is_empty() && !description.contains("  "),
            "{name}: a plain description"
        );
        serde_json::from_str::<serde_json::Value>(&schema)
            .unwrap_or_else(|error| panic!("{name}: schema is JSON: {error}"));
    }
}

#[test]
fn every_built_in_schema_fits_bloomerys_subset_so_the_forced_retry_can_use_it() {
    let registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("registry");
    for spec in registry.specs() {
        let name = spec.name().as_str();
        assert_eq!(
            registry.constrainable(name),
            Some(true),
            "{name} can be forced with tool_choice"
        );
        assert!(
            spec.schema().outside(&SchemaSubset::BLOOMERY).is_empty(),
            "{name} uses no keyword outside the subset"
        );
    }
    assert_eq!(
        registry.constrainable("nothing"),
        None,
        "an unregistered name has no answer"
    );
}

#[test]
fn a_schema_outside_the_subset_registers_and_is_marked_unconstrainable() {
    let mut registry = Registry::new(SchemaSubset::BLOOMERY);
    let with_pattern = r#"{"type":"object","properties":{"id":{"type":"string","pattern":"^[a-z]+$"}},"required":["id"]}"#;
    registry
        .register(Arc::new(Echo::new("plain", ECHO_SCHEMA).expect("spec")))
        .expect("registers");
    registry
        .register(Arc::new(Echo::new("fancy", with_pattern).expect("spec")))
        .expect("registers anyway");
    assert_eq!(
        registry.constrainable("plain"),
        Some(true),
        "inside the subset"
    );
    assert_eq!(
        registry.constrainable("fancy"),
        Some(false),
        "`pattern` is outside it: kept out of the forced retry only"
    );
    assert_eq!(registry.len(), 2, "both are listed");
    let fancy = registry.get("fancy").expect("registered");
    assert_eq!(
        fancy.spec().schema().outside(&SchemaSubset::BLOOMERY),
        ["pattern"],
        "the keyword that decides it is named"
    );
}

#[test]
fn a_duplicate_name_and_a_malformed_schema_are_refused_by_name() {
    let mut registry = Registry::new(SchemaSubset::BLOOMERY);
    registry
        .register(Arc::new(Echo::new("echo", ECHO_SCHEMA).expect("spec")))
        .expect("first");
    let duplicate = registry
        .register(Arc::new(Echo::new("echo", ECHO_SCHEMA).expect("spec")))
        .expect_err("second");
    assert_eq!(duplicate.name(), "duplicate_tool", "two tools, one name");
    assert_eq!(
        registry.len(),
        1,
        "the first stays and the second was not added"
    );
    for (name, schema, want) in [
        ("e1", "not json", "bad_schema"),
        ("e2", r#"{"type":"array"}"#, "bad_schema"),
        (
            "e3",
            r#"{"type":"object","properties":{"a":{"type":"strng"}}}"#,
            "bad_schema",
        ),
        (
            "e4",
            r#"{"type":"object","properties":{"a":{"type":"string"}},"required":["b"]}"#,
            "bad_schema",
        ),
        (
            "e5",
            r#"{"type":"object","properties":{"a":{"enum":[]}}}"#,
            "bad_schema",
        ),
        ("Bad Name", ECHO_SCHEMA, "bad_tool_name"),
        ("", ECHO_SCHEMA, "bad_tool_name"),
        ("1abc", ECHO_SCHEMA, "bad_tool_name"),
        ("readFile", ECHO_SCHEMA, "bad_tool_name"),
        ("read-file", ECHO_SCHEMA, "bad_tool_name"),
        ("read file", ECHO_SCHEMA, "bad_tool_name"),
        ("naïve", ECHO_SCHEMA, "bad_tool_name"),
    ] {
        let error = Echo::new(name, schema)
            .err()
            .unwrap_or_else(|| panic!("{name:?} {schema} was accepted"));
        assert_eq!(error.name(), want, "{name:?} with {schema}");
    }
}

#[test]
fn a_bad_schema_names_the_place_with_a_json_pointer() {
    let error = ToolSpec::new(
        "echo",
        "d",
        r#"{"type":"object","properties":{"a":{"type":"strng"}}}"#,
    )
    .expect_err("bad type");
    let ToolError::BadSchema { at, .. } = &error else {
        panic!("expected bad_schema, got {error:?}")
    };
    assert_eq!(at, "/properties/a/type", "the pointer says where");
}

#[tokio::test]
async fn a_host_tool_registers_beside_the_built_in_ones_and_goes_through_the_same_gate() {
    let dir = TempDir::new("registry_host_tool");
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("registry");
    registry
        .register(Arc::new(Echo::new("echo", ECHO_SCHEMA).expect("spec")))
        .expect("registers");
    assert_eq!(
        registry.specs().last().map(|spec| spec.name().as_str()),
        Some("echo"),
        "last, in registration order"
    );
    let scripted = Arc::new(tongs_core::tools::Scripted::new(vec![Ok(
        tongs_core::tools::Decision::AllowOnce,
    )]));
    let toolbox = Toolbox::new(
        registry,
        cx_over(&[dir.path()]),
        tongs_core::tools::ApprovalGate::new(
            Arc::clone(&scripted) as _,
            tongs_core::tools::ApprovalPolicy::default(),
        ),
    );
    let executed = toolbox
        .execute("echo", r#"{"text":"hi"}"#, &CancellationToken::new())
        .await
        .expect("runs");
    assert_eq!(
        executed.output.text(),
        r#"echo: {"text":"hi"}"#,
        "the host tool answered"
    );
    let asked = scripted.asked();
    assert_eq!(
        asked.len(),
        1,
        "a Host effect asks under the default policy"
    );
    assert_eq!(
        asked.first().expect("one").describe(),
        "host action echo",
        "and the prompt names the class"
    );
}

#[test]
fn an_unknown_tool_lists_the_tools_that_exist_and_bad_arguments_are_named_with_one_sentence() {
    let dir = TempDir::new("registry_args");
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let unknown = toolbox.prepare("rm", "{}").err().expect("no such tool");
    assert_eq!(
        unknown.for_model(),
        r#"unknown_tool: there is no tool named "rm". The tools are: read, list, grep, write, edit, move, shell, page. If the task needs something none of these does, say so in your answer instead of looking for another way."#,
        "the name asked, the tools that exist in the session's order, and the way out: say so in the answer"
    );
    for (tool, args, want) in [
        ("read", "not json", "the arguments are not valid JSON"),
        ("read", "[]", "the arguments must be one JSON object"),
        ("read", "{}", "missing required property \"path\""),
        (
            "read",
            r#"{"path": 3}"#,
            "/path: expected string, got integer",
        ),
        (
            "read",
            r#"{"path": "a", "extra": 1}"#,
            "unknown property \"extra\"; the properties are end_line, path, start_line",
        ),
        (
            "shell",
            r#"{"command": "echo", "timeout_s": "5"}"#,
            "/timeout_s: expected integer, got string",
        ),
    ] {
        let error = toolbox
            .prepare(tool, args)
            .err()
            .unwrap_or_else(|| panic!("{tool} {args} was accepted"));
        let text = error.for_model();
        assert_eq!(error.name(), "bad_arguments", "{tool} {args}");
        assert!(
            text.contains(want),
            "{tool} {args}: wanted {want:?} in {text:?}"
        );
        assert!(
            !text.contains('\n') && text.ends_with('.'),
            "one sentence: {text:?}"
        );
    }
}

#[test]
fn the_first_problem_is_the_same_whichever_order_the_json_lists_its_members() {
    let dir = TempDir::new("registry_order");
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let one = toolbox
        .prepare("write", r#"{"zzz": 1, "aaa": 2}"#)
        .err()
        .expect("bad")
        .for_model();
    let two = toolbox
        .prepare("write", r#"{"aaa": 2, "zzz": 1}"#)
        .err()
        .expect("bad")
        .for_model();
    assert_eq!(
        one, two,
        "the checks run in a fixed order, not the arguments' order"
    );
}

#[test]
fn every_error_text_for_the_model_is_one_line_ending_in_a_full_stop_led_by_its_name() {
    use tongs_core::tools::{ApprovalError, Bytes, ExecError};
    use tongs_core::workfolder::WorkFolderError;
    let errors = [
        ToolError::UnknownTool {
            name: "x".to_owned(),
            known: vec!["read".to_owned(), "list".to_owned()],
        },
        ToolError::DuplicateTool {
            name: "x".to_owned(),
        },
        ToolError::BadToolName {
            name: "X".to_owned(),
        },
        ToolError::BadArguments {
            tool: "read".to_owned(),
            detail: "/path: expected string, got integer".to_owned(),
        },
        ToolError::from(WorkFolderError::NotGranted),
        ToolError::from(ApprovalError::Cancelled),
        ToolError::from(ExecError::EmptyCommand),
        ToolError::Rejected {
            tool: "shell".to_owned(),
            why: "no".to_owned(),
        },
        ToolError::NotFound {
            path: "a".to_owned(),
        },
        ToolError::NotAFile {
            path: "a".to_owned(),
        },
        ToolError::NotADirectory {
            path: "a".to_owned(),
        },
        ToolError::AlreadyExists {
            path: "a".to_owned(),
        },
        ToolError::NotText {
            path: "a".to_owned(),
        },
        ToolError::FileTooLarge {
            path: "a".to_owned(),
            bytes: Bytes::new(9),
            limit: Bytes::new(8),
        },
        ToolError::ContentTooLarge {
            bytes: Bytes::new(9),
            limit: Bytes::new(8),
        },
        ToolError::NoMatch {
            path: "a".to_owned(),
            near: Near::Nowhere { first: 'x' },
        },
        ToolError::AmbiguousMatch {
            path: "a".to_owned(),
            count: 7,
            lines: vec![1, 2, 3, 4, 5],
        },
        ToolError::NoChange {
            path: "a".to_owned(),
        },
        ToolError::BadPattern {
            detail: "unclosed group".to_owned(),
        },
        ToolError::IsRoot {
            path: ".".to_owned(),
        },
        ToolError::CrossDevice {
            from: "a".to_owned(),
            to: "b".to_owned(),
        },
        ToolError::Cancelled { partial: None },
        ToolError::Unsupported {
            what: "x",
            platform: "y",
        },
        ToolError::WorkerLost,
    ];
    for error in &errors {
        let text = error.for_model();
        assert!(
            text.starts_with(&format!("{}: ", error.name())),
            "{text:?} starts with {}",
            error.name()
        );
        assert!(
            text.ends_with('.') && !text.contains('\n'),
            "one line ending in a full stop: {text:?}"
        );
        assert!(
            !error.to_string().is_empty(),
            "the person's text exists for {}",
            error.name()
        );
    }
}

#[test]
fn schema_arguments_are_checked_before_the_tool_plans() {
    let dir = TempDir::new("registry_before_plan");
    let toolbox = toolbox(cx_over(&[dir.path()]));
    let error = toolbox
        .prepare(
            "read",
            &json!({"path": "../outside", "start_line": "x"}).to_string(),
        )
        .err()
        .expect("bad");
    assert_eq!(
        error.name(),
        "bad_arguments",
        "the schema's refusal comes before the work-folder's"
    );
}
