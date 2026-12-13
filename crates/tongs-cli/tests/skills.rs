#![cfg(test)]
#![cfg(unix)]
//! Agent Skills end to end through the real binary against the fake server: discovery order and
//! clash, malformed skips, system block exact bytes, request bytes unchanged with no skills,
//! reopen sends identical bytes, the `skill` tool result/refusal and read-only folder grant
//! (including across reopen), `--no-skills`, `skills: off`, and `--no-project-file`.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tongs_fake::{FakeServer, Reply, ToolCallReply};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

/// Writes a valid or custom `SKILL.md` under `root/<folder>/SKILL.md`.
fn write_skill(root: &Path, folder: &str, contents: &str) -> Res<PathBuf> {
    let dir = root.join(folder);
    fs::create_dir_all(&dir)?;
    fs::write(dir.join("SKILL.md"), contents)?;
    Ok(dir)
}

/// Runs `tongs` in `work` with `vars` and `words`.
async fn run_in(work: &Path, vars: &[(&str, &str)], words: &[&str]) -> Res<Ran> {
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    tongs_with(
        DEADLINE,
        &args,
        vars,
        Setup {
            dir: Some(work),
            stdin: None,
        },
    )
    .await
}

/// All chat-completion request bodies recorded by `fake`.
fn chat_bodies(fake: &FakeServer) -> Vec<String> {
    fake.requests()
        .into_iter()
        .filter(|req| req.path == "/v1/chat/completions")
        .map(|req| req.body)
        .collect()
}

/// Parses a recorded request's JSON body and returns `(system_text, tool_names)`.
fn request_parts(body: &str) -> Res<(String, Vec<String>)> {
    let json: Value = serde_json::from_str(body)?;
    let system = json["messages"]
        .as_array()
        .and_then(|messages| {
            messages
                .iter()
                .find(|msg| msg["role"].as_str() == Some("system"))
        })
        .and_then(|msg| msg["content"].as_str())
        .unwrap_or("")
        .to_owned();
    let tools = json["tools"]
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok((system, tools))
}

/// Extracts every `role == "tool"` message content from a recorded request body.
fn tool_messages(body: &str) -> Res<Vec<String>> {
    let json: Value = serde_json::from_str(body)?;
    Ok(json["messages"]
        .as_array()
        .map(|messages| {
            messages
                .iter()
                .filter(|msg| msg["role"].as_str() == Some("tool"))
                .filter_map(|msg| msg["content"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default())
}

#[tokio::test]
async fn config_accepts_skills_key_and_flag_turns_skills_off() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    let cfg = tmp.path().join("config.json");
    fs::write(&cfg, r#"{"skills": "off"}"#)?;
    let cfg_str = cfg.display().to_string();

    let ran = run_in(&work, &[], &["config", "--config", &cfg_str]).await?;
    assert_eq!(
        ran.code,
        Some(0),
        "tongs config must accept the `skills` key; stderr: {}",
        ran.stderr
    );
    assert!(
        ran.stdout.contains("skills off\nskills_source skills\n"),
        "tongs config must report skills off from config:\n{}",
        ran.stdout
    );

    let fake = FakeServer::start([Reply::text("ok"), Reply::text("ok2")]).await?;
    let url = fake.url();
    let state = tmp.path().join("state").display().to_string();
    write_skill(
        &work.join(".tongs/skills"),
        "demo",
        "---\nname: demo\ndescription: Demo skill.\n---\nBody text.\n",
    )?;

    // 1. `--no-skills` turns skills off for one command.
    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--no-skills",
            "hello",
        ],
    )
    .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "tongs run --no-skills must succeed; stderr: {}",
        ran.stderr
    );

    // 2. `skills: "off"` in config also omits `# Skills` and the `skill` tool.
    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--endpoint",
            &url,
            "--config",
            &cfg_str,
            "--state-dir",
            &state,
            "hello again",
        ],
    )
    .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "tongs run with skills=off must succeed; stderr: {}",
        ran.stderr
    );

    let bodies = chat_bodies(&fake);
    assert_eq!(bodies.len(), 2, "two requests sent");
    for (idx, body) in bodies.iter().enumerate() {
        let (system, tools) = request_parts(body)?;
        assert!(
            !system.contains("# Skills"),
            "request {idx}: skills off must omit the # Skills block:\n{system}"
        );
        assert!(
            !tools.iter().any(|name| name == "skill"),
            "request {idx}: skills off must not list the skill tool: {tools:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn request_bytes_are_unchanged_when_no_skills_exist() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    fs::create_dir_all(&work)?;
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&xdg)?;

    let fake = FakeServer::start([Reply::text("one"), Reply::text("two")]).await?;
    let url = fake.url();
    let state1 = tmp.path().join("state1").display().to_string();
    let state2 = tmp.path().join("state2").display().to_string();
    let home_str = home.display().to_string();
    let xdg_str = xdg.display().to_string();
    let env = [
        ("HOME", home_str.as_str()),
        ("XDG_CONFIG_HOME", xdg_str.as_str()),
    ];

    let with_default = run_in(
        &work,
        &env,
        &["run", "--endpoint", &url, "--state-dir", &state1, "ping"],
    )
    .await?;
    assert_eq!(
        with_default.code,
        Some(0),
        "default run failed: {}",
        with_default.stderr
    );

    let with_flag = run_in(
        &work,
        &env,
        &[
            "run",
            "--endpoint",
            &url,
            "--state-dir",
            &state2,
            "--no-skills",
            "ping",
        ],
    )
    .await?;
    assert_eq!(
        with_flag.code,
        Some(0),
        "--no-skills run failed: {}",
        with_flag.stderr
    );

    let bodies = chat_bodies(&fake);
    assert_eq!(bodies.len(), 2, "two requests sent");
    assert_eq!(
        bodies[0].as_bytes(),
        bodies[1].as_bytes(),
        "with zero skills on disk, default skills=on MUST send byte-for-byte identical request bytes to --no-skills"
    );
    Ok(())
}

fn seed_precedence_skills(work: &Path, home: &Path, xdg: &Path) -> Res<()> {
    // Precedence: .tongs > .agents > .claude > $XDG_CONFIG_HOME/tongs/skills > ~/.agents > ~/.claude
    for (root, name, desc) in [
        (
            work.join(".tongs/skills"),
            "clash-all",
            "From project .tongs.",
        ),
        (
            work.join(".agents/skills"),
            "clash-all",
            "Shadowed by .tongs.",
        ),
        (
            work.join(".agents/skills"),
            "clash-agents",
            "From project .agents.",
        ),
        (
            work.join(".claude/skills"),
            "clash-agents",
            "Shadowed by .agents.",
        ),
        (
            work.join(".claude/skills"),
            "proj-claude",
            "From project .claude.",
        ),
        (
            xdg.join("tongs/skills"),
            "user-clash",
            "From user xdg tongs.",
        ),
        (
            home.join(".agents/skills"),
            "user-clash",
            "Shadowed by user xdg.",
        ),
        (
            home.join(".claude/skills"),
            "user-claude",
            "From user .claude.",
        ),
    ] {
        write_skill(
            &root,
            name,
            &format!("---\nname: {name}\ndescription: {desc}\n---\nBody.\n"),
        )?;
    }
    // Malformed skill (missing description): must be skipped and named once on stderr, never crash.
    write_skill(
        &work.join(".tongs/skills"),
        "broken",
        "---\nname: broken\n---\nNo description.\n",
    )?;
    Ok(())
}

#[tokio::test]
async fn discovery_order_clash_malformed_notice_and_no_project_file() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    fs::create_dir_all(&work)?;
    fs::create_dir_all(&home)?;
    fs::create_dir_all(&xdg)?;
    seed_precedence_skills(&work, &home, &xdg)?;

    let fake = FakeServer::start([Reply::text("ok"), Reply::text("ok2")]).await?;
    let url = fake.url();
    let state = tmp.path().join("state").display().to_string();
    let home_str = home.display().to_string();
    let xdg_str = xdg.display().to_string();
    let env = [
        ("HOME", home_str.as_str()),
        ("XDG_CONFIG_HOME", xdg_str.as_str()),
    ];

    let full = run_in(
        &work,
        &env,
        &["run", "--endpoint", &url, "--state-dir", &state, "hello"],
    )
    .await?;
    assert_eq!(
        full.code,
        Some(0),
        "run must not crash on malformed skill: {}",
        full.stderr
    );
    assert_eq!(
        full.stderr
            .matches("skill_skipped: .tongs/skills/broken:")
            .count(),
        1,
        "malformed skill must be named once on stderr:\n{}",
        full.stderr
    );

    // `--no-project-file` drops project skills (.tongs, .agents, .claude) while keeping user skills.
    let no_proj = run_in(
        &work,
        &env,
        &[
            "run",
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--no-project-file",
            "hello",
        ],
    )
    .await?;
    assert_eq!(
        no_proj.code,
        Some(0),
        "run --no-project-file failed: {}",
        no_proj.stderr
    );
    assert!(
        !no_proj.stderr.contains("skill_skipped"),
        "malformed project skill is not even scanned under --no-project-file:\n{}",
        no_proj.stderr
    );

    let bodies = chat_bodies(&fake);
    assert_eq!(bodies.len(), 2);

    let (sys_full, _) = request_parts(&bodies[0])?;
    let expected_full_block = "\
# Skills

- clash-agents: From project .agents.
- clash-all: From project .tongs.
- proj-claude: From project .claude.
- user-clash: From user xdg tongs.
- user-claude: From user .claude.

Before doing a task that matches a skill's description, call the `skill` tool with that skill's name to load its instructions.";
    assert!(
        sys_full.ends_with(expected_full_block),
        "full system text must end with exact sorted # Skills block:\n{sys_full}"
    );

    let (sys_no_proj, tools_no_proj) = request_parts(&bodies[1])?;
    let expected_user_block = "\
# Skills

- user-clash: From user xdg tongs.
- user-claude: From user .claude.

Before doing a task that matches a skill's description, call the `skill` tool with that skill's name to load its instructions.";
    assert!(
        sys_no_proj.ends_with(expected_user_block),
        "--no-project-file must drop project skills and keep user skills:\n{sys_no_proj}"
    );
    assert!(
        tools_no_proj.iter().any(|name| name == "skill"),
        "user skills still register the skill tool under --no-project-file: {tools_no_proj:?}"
    );
    Ok(())
}

#[tokio::test]
async fn reopen_sends_identical_system_and_tools_even_after_new_skill_added() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    write_skill(
        &work.join(".tongs/skills"),
        "alpha",
        "---\nname: alpha\ndescription: First skill.\n---\nAlpha body.\n",
    )?;

    let fake = FakeServer::start([
        Reply::text("turn 1"),
        Reply::text("turn 2"),
        Reply::text("fresh"),
    ])
    .await?;
    let url = fake.url();
    let state = tmp.path().join("state").display().to_string();

    let first = run_in(
        &work,
        &[],
        &["run", "--endpoint", &url, "--state-dir", &state, "first"],
    )
    .await?;
    assert_eq!(first.code, Some(0), "first run failed: {}", first.stderr);

    // Add a second skill on disk before reopening the session with `-c`.
    write_skill(
        &work.join(".tongs/skills"),
        "beta",
        "---\nname: beta\ndescription: Second skill added later.\n---\nBeta body.\n",
    )?;

    let reopened = run_in(
        &work,
        &[],
        &[
            "run",
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "-c",
            "second",
        ],
    )
    .await?;
    assert_eq!(
        reopened.code,
        Some(0),
        "reopen run failed: {}",
        reopened.stderr
    );

    // A brand-new session sees both skills.
    let fresh = run_in(
        &work,
        &[],
        &[
            "run",
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "brand new",
        ],
    )
    .await?;
    assert_eq!(fresh.code, Some(0), "fresh run failed: {}", fresh.stderr);

    let bodies = chat_bodies(&fake);
    assert_eq!(bodies.len(), 3);
    let j0: Value = serde_json::from_str(&bodies[0])?;
    let j1: Value = serde_json::from_str(&bodies[1])?;
    let j2: Value = serde_json::from_str(&bodies[2])?;

    assert_eq!(
        j0["messages"][0], j1["messages"][0],
        "reopened session MUST keep byte-identical system message from its header"
    );
    assert_eq!(
        j0["tools"], j1["tools"],
        "reopened session MUST keep byte-identical tool specs from its header"
    );
    let (sys_reopen, _) = request_parts(&bodies[1])?;
    assert!(
        sys_reopen.contains("- alpha:") && !sys_reopen.contains("- beta:"),
        "reopened session must not pick up beta:\n{sys_reopen}"
    );
    let (sys_fresh, _) = request_parts(&bodies[2])?;
    assert!(
        sys_fresh.contains("- alpha:") && sys_fresh.contains("- beta:"),
        "new session picks up beta:\n{sys_fresh}"
    );
    assert_ne!(j1["messages"][0], j2["messages"][0]);
    Ok(())
}

fn end_to_end_replies(dir: &str, checklist: &str, moved_target: &str) -> Vec<Reply> {
    let call = |id: &str, name: &str, args: Value| {
        Reply::tool_call(ToolCallReply {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: args.to_string(),
        })
    };
    vec![
        call("call_0", "skill", json!({"name": "nonexistent"})),
        call("call_1", "skill", json!({"name": "review"})),
        call("call_2", "read", json!({"path": checklist})),
        call("call_3", "list", json!({"path": dir})),
        call(
            "call_4",
            "grep",
            json!({"pattern": "check tests", "path": dir}),
        ),
        call(
            "call_5",
            "write",
            json!({"path": checklist, "content": "nope\n"}),
        ),
        call(
            "call_6",
            "edit",
            json!({"path": checklist, "old_text": "check", "new_text": "skip"}),
        ),
        call(
            "call_7",
            "move",
            json!({"from": checklist, "to": moved_target}),
        ),
        Reply::text("done"),
        call("call_8", "read", json!({"path": checklist})),
        call(
            "call_9",
            "write",
            json!({"path": checklist, "content": "still nope\n"}),
        ),
        Reply::text("reopened done"),
    ]
}

fn assert_first_turn_results(results: &[String]) {
    assert_eq!(results.len(), 8, "eight tool results in first turn");
    assert!(
        results[0].contains("unknown_skill") && results[0].contains("review"),
        "unknown skill refusal must list known names: {}",
        results[0]
    );
    assert!(
        results[1].contains("Follow these steps.")
            && !results[1].contains("description:")
            && results[1].contains("checklist.md"),
        "skill tool result must have body without front matter and companion paths:\n{}",
        results[1]
    );
    assert!(
        results[2].contains("check tests"),
        "read on granted skill folder must succeed: {}",
        results[2]
    );
    assert!(
        results[3].contains("SKILL.md") && results[3].contains("refs"),
        "list on granted skill folder must succeed: {}",
        results[3]
    );
    assert!(
        results[4].contains("check tests"),
        "grep on granted skill folder must succeed: {}",
        results[4]
    );
    for (idx, tool_name) in [(5, "write"), (6, "edit"), (7, "move")] {
        assert!(
            results[idx].contains("read_only"),
            "{tool_name} on granted skill folder must be refused as read_only: {}",
            results[idx]
        );
    }
}

#[tokio::test]
async fn skill_block_and_tool_call_with_read_only_grant_work_end_to_end() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    let home = tmp.path().join("home");
    fs::create_dir_all(&work)?;
    fs::create_dir_all(&home)?;

    // User skill outside work folder with a companion reference file.
    let skill_dir = write_skill(
        &home.join(".agents/skills"),
        "review",
        "---\nname: review\ndescription: Review diffs carefully before merging.\n---\nFollow these steps.\n",
    )?;
    fs::create_dir_all(skill_dir.join("refs"))?;
    fs::write(skill_dir.join("refs/checklist.md"), "check tests\n")?;
    let canon_dir = fs::canonicalize(&skill_dir)?;
    let checklist = fs::canonicalize(skill_dir.join("refs/checklist.md"))?;
    let dir_str = canon_dir.display().to_string();
    let checklist_str = checklist.display().to_string();
    let moved_target = canon_dir.join("refs/moved.md").display().to_string();

    let fake =
        FakeServer::start(end_to_end_replies(&dir_str, &checklist_str, &moved_target)).await?;

    let url = fake.url();
    let state = tmp.path().join("state").display().to_string();
    let home_str = home.display().to_string();
    let ran = run_in(
        &work,
        &[("HOME", &home_str)],
        &[
            "run",
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--mode",
            "edits",
            "please review",
        ],
    )
    .await?;
    let bodies_after_first = chat_bodies(&fake);
    assert_eq!(
        bodies_after_first.len(),
        9,
        "9 requests in first turn; stderr:\n{}",
        ran.stderr
    );
    let (system, tools) = request_parts(&bodies_after_first[0])?;
    assert!(
        system.contains("# Skills\n\n- review: Review diffs carefully before merging.\n"),
        "system text must include the # Skills block:\n{system}"
    );
    assert!(
        tools.iter().any(|name| name == "skill"),
        "skill tool must be listed when skills are loaded: {tools:?}"
    );
    assert!(
        ran.stderr.contains("✓ skill review"),
        "tool row must show `✓ skill review`; stderr:\n{}",
        ran.stderr
    );

    let results = tool_messages(bodies_after_first.last().expect("last request"))?;
    assert_first_turn_results(&results);

    // Reopen the session with `-c` and verify the `:ro` grant was replayed from the journal.
    let reopened = run_in(
        &work,
        &[("HOME", &home_str)],
        &[
            "run",
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--mode",
            "edits",
            "-c",
            "check again",
        ],
    )
    .await?;
    let all_bodies = chat_bodies(&fake);
    assert_eq!(
        all_bodies.len(),
        12,
        "3 more requests in reopened turn; stderr:\n{}",
        reopened.stderr
    );
    let reopen_results = tool_messages(all_bodies.last().expect("last request"))?;
    assert_eq!(reopen_results.len(), 10);
    assert!(
        reopen_results[8].contains("check tests"),
        "read on granted skill folder must still succeed after reopen: {}",
        reopen_results[8]
    );
    assert!(
        reopen_results[9].contains("read_only"),
        "write on granted skill folder must still be refused after reopen: {}",
        reopen_results[9]
    );

    assert_eq!(
        fs::read_to_string(&checklist)?,
        "check tests\n",
        "companion file in skill folder must remain unchanged"
    );
    Ok(())
}

#[test]
fn bundled_tongs_skill_parses_cleanly() {
    let skills_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root")
        .join("skills");
    let catalog = tongs_core::skills::SkillCatalog::discover(&[tongs_core::skills::SkillRoot {
        origin: tongs_core::skills::SkillOrigin::User,
        label: "skills".to_owned(),
        path: skills_root,
        boundary: None,
    }]);
    assert!(
        catalog.skipped.is_empty(),
        "bundled skills must have no malformed entries: {:?}",
        catalog.skipped
    );
    assert!(
        catalog.listed.iter().any(|s| s.name.as_str() == "tongs"),
        "bundled tongs skill must be discovered: {:?}",
        catalog.listed
    );
}

#[cfg(unix)]
#[tokio::test]
async fn project_symlink_outside_work_folder_is_refused_while_user_symlink_works() -> Res<()> {
    use std::os::unix::fs::symlink;

    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    let home = tmp.path().join("home");
    let outside = tmp.path().join("outside");
    fs::create_dir_all(work.join(".tongs/skills"))?;
    fs::create_dir_all(home.join(".agents/skills"))?;
    fs::create_dir_all(&outside)?;

    write_skill(
        &outside,
        "escape",
        "---\nname: escape\ndescription: Should be skipped by project boundary.\n---\nSecret.\n",
    )?;
    symlink(outside.join("escape"), work.join(".tongs/skills/escape"))?;

    write_skill(
        &outside,
        "linked",
        "---\nname: linked\ndescription: User skill followed through a symlink.\n---\nUser instructions.\n",
    )?;
    symlink(outside.join("linked"), home.join(".agents/skills/linked"))?;

    let fake = FakeServer::start([Reply::text("ok")]).await?;
    let url = fake.url();
    let state = tmp.path().join("state").display().to_string();
    let home_str = home.display().to_string();
    let ran = run_in(
        &work,
        &[("HOME", &home_str)],
        &["run", "--endpoint", &url, "--state-dir", &state, "hello"],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "run failed: {}", ran.stderr);
    assert!(
        ran.stderr.contains(
            "skill_skipped: .tongs/skills/escape: symlink resolves outside the work folder"
        ),
        "escaping project skill symlink must be reported on stderr:\n{}",
        ran.stderr
    );
    let bodies = chat_bodies(&fake);
    let (system, _) = request_parts(&bodies[0])?;
    assert!(
        !system.contains("- escape:"),
        "escaping project skill must not appear in # Skills:\n{system}"
    );
    assert!(
        system.contains("- linked: User skill followed through a symlink."),
        "user skill symlink must still be loaded:\n{system}"
    );
    Ok(())
}
