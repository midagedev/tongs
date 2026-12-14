use std::time::Duration;

use serde_json::{Value, json};
use tongs_fake::{
    Answer, CountsMode, Echo, Grid, PastReasoning, Profile, Reply, ReuseModel, Tokens,
    ToolCallReply,
};

use crate::support::{
    Live, Res, assistant, chat, cost, count, echoed, request, start, start_as, streaming, system,
    unit, usage, usages, user,
};

fn tokens(count: usize) -> Tokens {
    Tokens::new(count)
}

// RE-PIN(2026-12-09): the first fake held the last prompt only, so an extension was cached up to the prompt; §15.1
// holds "the last prompt and its answer's unit", so the answer's tokens are cached too. Derived: the extension's
// cached count is the sum of the hand-rendered units of the prompt and of the answer.
#[tokio::test]
async fn a_request_extending_the_last_holds_its_prompt_and_its_answer() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let sys = system("You keep notes.");
    let first = vec![sys.clone(), user("one")];
    let second = vec![sys.clone(), user("one"), assistant("a"), user("two")];
    let third = vec![
        sys,
        user("one"),
        assistant("a"),
        user("two"),
        assistant("b"),
        user("three"),
    ];
    let seen = usages(&server, &[first, second, third]).await?;

    let (s, one, a, two, b, three) = (
        cost(&unit("system", "You keep notes.")),
        cost(&unit("user", "one")),
        cost(&unit("assistant", "a")),
        cost(&unit("user", "two")),
        cost(&unit("assistant", "b")),
        cost(&unit("user", "three")),
    );
    assert_eq!(
        seen,
        [
            (s + one, 0),
            (s + one + a + two, s + one + a),
            (s + one + a + two + b + three, s + one + a + two + b),
        ],
        "the first holds nothing; each next holds the whole last prompt and its answer"
    );
    Ok(server.shutdown().await?)
}

// RE-PIN(2026-12-09): the first fake kept every earlier prompt and the longest match won; §15.1 holds one sequence.
// Derived: the third request replaces the sequence, so the fourth, an exact copy of the second, finds nothing.
#[tokio::test]
async fn only_the_last_prompt_is_held_not_every_earlier_one() -> Res<()> {
    let server = start([
        Reply::text("a"),
        Reply::text("b"),
        Reply::text("c"),
        Reply::text("d"),
        Reply::text("e"),
    ])
    .await?;
    let sys = system("You keep notes.");
    let long = vec![sys.clone(), user("one"), assistant("a"), user("two")];
    let other = vec![system("Another system."), user("x")];
    let seen = usages(
        &server,
        &[
            vec![sys.clone(), user("one")],
            long.clone(),
            other,
            long.clone(),
            {
                let mut next = long;
                next.extend([assistant("d"), user("three")]);
                next
            },
        ],
    )
    .await?;

    let cached: Vec<usize> = seen.iter().map(|(_, cached)| *cached).collect();
    let (s, one, a, two, d) = (
        cost(&unit("system", "You keep notes.")),
        cost(&unit("user", "one")),
        cost(&unit("assistant", "a")),
        cost(&unit("user", "two")),
        cost(&unit("assistant", "d")),
    );
    assert_eq!(
        cached,
        [0, s + one + a, 0, 0, s + one + a + two + d],
        "the unrelated third request replaces the held sequence, so the fourth finds nothing; the fifth extends the fourth"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_changed_tool_list_is_a_changed_header_and_holds_nothing() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let tool = |name: &str| json!([{"type": "function", "function": {"name": name, "parameters": {"type": "object"}}}]);
    let with_tools = |tools: Value, messages: &[Value]| json!({"model": "m1", "messages": messages, "tools": tools});
    let one = [user("one")];
    let two = [user("one"), assistant("a"), user("two")];
    let mut answers = Vec::new();
    for body in [
        with_tools(tool("read"), &one),
        with_tools(tool("read"), &two),
        with_tools(tool("write"), &two),
    ] {
        answers.push(usage(&chat(server.addr(), &body).await?.json()?)?);
    }

    let header = cost(
        r#"{"tools":[{"function":{"name":"read","parameters":{"type":"object"}},"type":"function"}]}"#,
    );
    let (one, a) = (cost(&unit("user", "one")), cost(&unit("assistant", "a")));
    let cached: Vec<usize> = answers.iter().map(|(_, cached)| *cached).collect();
    assert_eq!(
        cached,
        [0, header + one + a, 0],
        "the same tools and an extended list hold the header too; other tool specs change the header, which a template writes first, so no prefix is shared"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_changed_template_setting_is_a_changed_header_too() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let tools = json!([{"type": "function", "function": {"name": "read", "parameters": {"type": "object"}}}]);
    let body = |thinking: bool, messages: &[Value]| {
        json!({
            "model": "m1",
            "messages": messages,
            "tools": tools,
            "chat_template_kwargs": {"enable_thinking": thinking},
        })
    };
    let one = [user("one")];
    let two = [user("one"), assistant("a"), user("two")];
    let mut cached = Vec::new();
    for sent in [body(true, &one), body(true, &two), body(false, &two)] {
        cached.push(usage(&chat(server.addr(), &sent).await?.json()?)?.1);
    }

    let header = cost(
        r#"{"chat_template_kwargs":{"enable_thinking":true},"tools":[{"function":{"name":"read","parameters":{"type":"object"}},"type":"function"}]}"#,
    );
    let (one, a) = (cost(&unit("user", "one")), cost(&unit("assistant", "a")));
    assert_eq!(
        cached,
        [0, header + one + a, 0],
        "the same settings extend the held sequence; a flipped setting changes the header and holds nothing"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn key_order_and_whitespace_do_not_change_a_prefix() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b")]).await?;
    let tools_a = r#"[{"type":"function","function":{"name":"read","parameters":{"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}}}}}]"#;
    let tools_b = r#"[ { "function" : { "parameters" : { "properties" : { "b" : {"type":"string"}, "a" : {"type":"string"} }, "type":"object" }, "name":"read" }, "type":"function" } ]"#;
    let first = format!(
        r#"{{"model":"m1","tools":{tools_a},"messages":[{{"role":"user","content":"hi"}}]}}"#
    );
    let second = format!(
        r#"{{ "messages" : [ {{"content": "hi", "role": "user"}},
        {{"role":"assistant", "content":"a"}}, {{"role":"user","content":"more"}} ], "tools" : {tools_b}, "model":"m1" }}"#
    );
    let sent = crate::support::call(server.addr(), "POST", "/v1/chat/completions", &first).await?;
    let answered =
        crate::support::call(server.addr(), "POST", "/v1/chat/completions", &second).await?;

    let header = cost(
        r#"{"tools":[{"function":{"name":"read","parameters":{"properties":{"a":{"type":"string"},"b":{"type":"string"}},"type":"object"}},"type":"function"}]}"#,
    );
    assert_eq!(
        usage(&sent.json()?)?.0,
        header + cost(&unit("user", "hi")),
        "the first request is the header and one message"
    );
    assert_eq!(
        usage(&answered.json()?)?.1,
        header + cost(&unit("user", "hi")) + cost(&unit("assistant", "a")),
        "messages and nested tool schemas written with other key order and spacing are the same units: the render is canonical"
    );
    Ok(server.shutdown().await?)
}

async fn second_cached(model: Option<ReuseModel>, second: Vec<Value>, echo: Echo) -> Res<usize> {
    let server = start_as(
        Profile::Slot,
        |builder| {
            let builder = builder.echo(echo);
            match model {
                Some(model) => builder.reuse(model),
                None => builder.no_reuse(),
            }
        },
        [Reply::text("a"), Reply::text("b")],
    )
    .await?;
    let seen = usages(&server, &[vec![user("hi")], second]).await?;
    server.shutdown().await?;
    let (_, cached) = seen.get(1).ok_or("no second answer")?;
    Ok(*cached)
}

#[tokio::test]
async fn each_reuse_model_counts_an_exact_repeat_and_an_extension() -> Res<()> {
    let live = |slack| ReuseModel::LiveAppend {
        slack: tokens(slack),
    };
    let doubling = |first| ReuseModel::Checkpoints {
        grid: Grid::Doubling {
            first: tokens(first),
        },
    };
    let granular = |min, step| ReuseModel::Granular {
        min: tokens(min),
        step: tokens(step),
    };
    let starts = ReuseModel::Checkpoints {
        grid: Grid::MessageStarts,
    };
    let table: [(Option<ReuseModel>, usize, usize); 12] = [
        (None, 0, 0),
        (Some(live(1)), 7, 17),
        (Some(live(3)), 5, 17),
        (Some(live(8)), 0, 17),
        (Some(live(9)), 0, 16),
        (Some(starts), 7, 17),
        (Some(doubling(2)), 4, 16),
        (Some(doubling(8)), 0, 16),
        (Some(ReuseModel::Whole), 0, 17),
        (Some(granular(4, 3)), 7, 16),
        (Some(granular(9, 3)), 0, 15),
        (Some(granular(17, 5)), 0, 17),
    ];
    let extension = vec![user("hi"), assistant("a"), user("more")];
    for (model, repeat, extended) in table {
        assert_eq!(
            second_cached(model, vec![user("hi")], Echo::default()).await?,
            repeat,
            "{model:?}: an exact repeat of the last prompt"
        );
        assert_eq!(
            second_cached(model, extension.clone(), Echo::default()).await?,
            extended,
            "{model:?}: an extension by the answer and a new message"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_request_that_diverges_inside_the_held_sequence_reuses_only_what_it_shares() -> Res<()> {
    let other_answer = vec![user("hi"), assistant("z"), user("more")];
    assert_eq!(
        second_cached(
            Some(ReuseModel::LiveAppend { slack: tokens(1) }),
            other_answer.clone(),
            Echo::default()
        )
        .await?,
        cost(&unit("user", "hi")),
        "a slot reuses the 8 tokens of the prompt and re-reads the answer it did not give"
    );
    assert_eq!(
        second_cached(Some(ReuseModel::Whole), other_answer, Echo::default()).await?,
        0,
        "a whole cache holds the sequence or nothing"
    );
    Ok(())
}

#[tokio::test]
async fn each_profile_counts_as_the_engine_it_imitates() -> Res<()> {
    let plain = start_as(
        Profile::Plain,
        |builder| builder,
        [Reply::text("a"), Reply::text("b")],
    )
    .await?;
    chat(plain.addr(), &request(&[user("hi")])).await?;
    let repeat = chat(plain.addr(), &request(&[user("hi")])).await?.json()?;
    assert_eq!(
        usage(&repeat)?,
        (8, 0),
        "plain reuses nothing, even an exact repeat"
    );
    assert!(
        repeat.get("timings").is_none(),
        "plain reports no timings: {repeat}"
    );
    plain.shutdown().await?;

    // RE-PIN(2026-12-09): both used to re-read 1 token of an exact repeat. The captures say `llama-server` re-reads 4
    // (steps 12, 21, 31: 66 of 70, 192 of 196, 34 of 38 cached) and bloomery 1 (steps 12, 31: 69 of 70, 37 of 38). The
    // prompt here is 8 tokens, so the repeat caches 4 and 7.
    for (profile, cached) in [(Profile::Slot, 4), (Profile::Bloomery, 7)] {
        let slot = start_as(
            profile,
            |builder| builder,
            [Reply::text("a"), Reply::text("b")],
        )
        .await?;
        chat(slot.addr(), &request(&[user("hi")])).await?;
        let repeat = chat(slot.addr(), &request(&[user("hi")])).await?.json()?;
        assert_eq!(
            usage(&repeat)?,
            (8, cached),
            "{profile:?} re-reads {} tokens of an exact repeat",
            8 - cached
        );
        assert_eq!(
            (
                count(&repeat, "/timings/prompt_n")?,
                count(&repeat, "/timings/cache_n")?
            ),
            (8 - cached, cached),
            "{profile:?} reports timings too"
        );
        slot.shutdown().await?;
    }

    let hosted = start_as(
        Profile::Hosted,
        |builder| builder,
        [Reply::text("a"), Reply::text("b"), Reply::text("c")],
    )
    .await?;
    let big = "x".repeat(5000);
    chat(hosted.addr(), &request(&[user(&big)])).await?;
    let repeat = chat(hosted.addr(), &request(&[user(&big)])).await?.json()?;
    assert_eq!(
        usage(&repeat)?,
        (1257, 1152),
        "hosted caches in whole steps above 1,024 tokens"
    );
    assert!(
        repeat.get("timings").is_none(),
        "hosted reports usage only: {repeat}"
    );
    let small = chat(hosted.addr(), &request(&[user("hi")])).await?.json()?;
    assert_eq!(
        usage(&small)?.1,
        0,
        "hosted caches nothing under 1,024 tokens"
    );
    Ok(hosted.shutdown().await?)
}

#[tokio::test]
async fn a_client_that_leaves_a_stalled_stream_leaves_the_prompt_and_the_deltas_sent() -> Res<()> {
    let text = "0123456789abcdefghij";
    let server = start([Reply::stall(text), Reply::text("next")]).await?;
    let mut live = Live::open(server.addr(), &streaming(&[user("hi")], true)).await?;
    let events = live.events(4).await?;
    let mut sent = String::new();
    for event in &events {
        let chunk: Value = serde_json::from_str(event)?;
        if let Some(piece) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            sent.push_str(piece);
        }
    }
    assert_eq!(
        sent, text,
        "the role event and three deltas carry the whole text"
    );
    assert!(
        live.silent_for(Duration::from_millis(200)).await?,
        "after its pieces the stream sends no finish chunk, no usage and no [DONE], and stays open"
    );
    drop(live);

    let held = cost(&unit("user", "hi")) + cost(&unit("assistant", text));
    let second = chat(
        server.addr(),
        &request(&[user("hi"), assistant(text), user("more")]),
    )
    .await?
    .json()?;
    assert_eq!(
        usage(&second)?,
        (held + cost(&unit("user", "more")), held),
        "a request that echoes the deltas sent finds the prompt and those deltas held"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_repeat_after_a_cancel_follows_the_model_and_does_not_hold_the_partial_answer() -> Res<()>
{
    for (model, expected) in [
        (ReuseModel::LiveAppend { slack: tokens(1) }, 7),
        (ReuseModel::Whole, 0),
    ] {
        let server = start_as(
            Profile::Bloomery,
            |builder| builder.reuse(model),
            [Reply::stall("0123456789abcdefghij"), Reply::text("done")],
        )
        .await?;
        let mut live = Live::open(server.addr(), &streaming(&[user("hi")], true)).await?;
        live.events(4).await?;
        drop(live);
        let resume = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
        assert_eq!(
            usage(&resume)?,
            (8, expected),
            "{model:?}: the repeat of a cancelled list holds the prompt less one token, or nothing when the cache is whole"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_finished_empty_answer_is_held_and_a_stalled_empty_one_is_not() -> Res<()> {
    let server = start_as(
        Profile::Bloomery,
        |builder| builder.reuse(ReuseModel::Whole),
        [Reply::stall(""), Reply::text(""), Reply::text("")],
    )
    .await?;
    let mut live = Live::open(server.addr(), &streaming(&[user("hi")], true)).await?;
    live.events(1).await?;
    let repeat = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    // RE-PIN(2026-12-09): 8 of 8 before. A `Whole` cache serves a request that holds everything, and every request
    // re-reads its last token (design §4.3 step 1), so the exact repeat caches 7.
    assert_eq!(
        usage(&repeat)?.1,
        7,
        "only the prompt is held, and the repeat holds all of it less the token every request re-reads"
    );
    drop(live);

    let again = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(
        usage(&again.json()?)?.1,
        0,
        "the finished empty answer is part of the held sequence, so a repeat that lacks it holds nothing"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn displace_drops_what_is_held_and_the_next_request_holds_again() -> Res<()> {
    let server = start([
        Reply::text("a"),
        Reply::text("b"),
        Reply::text("c"),
        Reply::text("d"),
    ])
    .await?;
    let first = vec![user("hi")];
    let second = vec![user("hi"), assistant("a"), user("more")];
    let mut third = second.clone();
    third.extend([assistant("b"), user("x")]);
    let mut fourth = third.clone();
    fourth.extend([assistant("c"), user("y")]);

    chat(server.addr(), &request(&first)).await?;
    let held = chat(server.addr(), &request(&second)).await?.json()?;
    assert!(
        usage(&held)?.1 > 0,
        "before the displacement the extension is held"
    );

    server.displace();
    let displaced = chat(server.addr(), &request(&third)).await?.json()?;
    assert_eq!(
        usage(&displaced)?.1,
        0,
        "another client took the slot: an extension of the displaced request finds nothing"
    );
    let after = chat(server.addr(), &request(&fourth)).await?.json()?;
    assert!(
        usage(&after)?.1 > 0,
        "the request after it holds again: displacement is not a mode"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn short_by_takes_tokens_off_a_shared_answer_and_never_off_the_prompt() -> Res<()> {
    let extension = vec![user("hi"), assistant("a"), user("more")];
    let short = |tokens_short| Echo {
        short_by: tokens(tokens_short),
        past_reasoning: PastReasoning::Rendered,
    };
    let slot = Some(ReuseModel::LiveAppend { slack: tokens(1) });
    assert_eq!(
        second_cached(slot, extension.clone(), short(2)).await?,
        17 - 2,
        "the answer renders back two tokens short: 8 + 9 - 2 shared"
    );
    assert_eq!(
        second_cached(slot, vec![user("hi")], short(2)).await?,
        7,
        "a repeat does not share the answer, so the echo costs it nothing: 8 - 1"
    );
    assert_eq!(
        second_cached(slot, extension.clone(), short(100)).await?,
        8,
        "a short_by past the answer's 9 tokens stops at the prompt's 8: it never eats into the prompt"
    );
    assert_eq!(
        second_cached(Some(ReuseModel::Whole), extension, short(1)).await?,
        0,
        "a whole cache needs an exact echo (design §4.3: short_by is 0)"
    );
    Ok(())
}

#[tokio::test]
async fn dropped_past_reasoning_stops_reuse_at_the_first_reasoning_message_of_an_earlier_run()
-> Res<()> {
    let call = ToolCallReply::new("c1", "read", "{}");
    let thinking = Answer::tool_call(call).with_reasoning("think");
    let go = cost(&unit("user", "go"));
    let with_reasoning = cost(
        r#"{"content":null,"reasoning_content":"think","role":"assistant","tool_calls":[{"function":{"arguments":"{}","name":"read"},"id":"c1","type":"function"}]}"#,
    );
    let without_reasoning = cost(
        r#"{"content":null,"role":"assistant","tool_calls":[{"function":{"arguments":"{}","name":"read"},"id":"c1","type":"function"}]}"#,
    );
    let tool = cost(r#"{"content":"ok","role":"tool","tool_call_id":"c1"}"#);
    let (done, next) = (
        cost(&unit("assistant", "done")),
        cost(&unit("user", "next")),
    );

    for (past, second, third) in [
        (
            PastReasoning::Rendered,
            (go + with_reasoning, go + with_reasoning + tool),
            (
                go + with_reasoning + tool + done,
                go + with_reasoning + tool + done + next,
            ),
        ),
        (
            PastReasoning::Dropped,
            (go + with_reasoning, go + with_reasoning + tool),
            (go, go + without_reasoning + tool + done + next),
        ),
    ] {
        let server = start_as(
            Profile::Slot,
            |builder| {
                builder.echo(Echo {
                    short_by: Tokens::default(),
                    past_reasoning: past,
                })
            },
            [
                Reply::Answer(thinking.clone()),
                Reply::text("done"),
                Reply::text("ok"),
            ],
        )
        .await?;
        let streamed = chat(server.addr(), &streaming(&[user("go")], true)).await?;
        let message = echoed(&streamed.chunks()?)?;
        let tool_message = json!({"role": "tool", "tool_call_id": "c1", "content": "ok"});
        let run = vec![user("go"), message, tool_message];
        let second_answer = chat(server.addr(), &request(&run)).await?.json()?;
        let mut later = run;
        later.extend([assistant("done"), user("next")]);
        let third_answer = chat(server.addr(), &request(&later)).await?.json()?;

        assert_eq!(
            usage(&second_answer)?,
            (second.1, second.0),
            "{past:?}: a tool loop inside one run holds everything the server sent"
        );
        assert_eq!(
            usage(&third_answer)?,
            (third.1, third.0),
            "{past:?}: a new user turn"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_m0_script_walks_as_the_design_says() -> Res<()> {
    let sys = system("You are terse. Answer in one sentence.");
    let colour = user("Name one primary colour.");
    let second = user("Name a second one.");
    let sea = user("Describe the sea in three sentences.");
    let first_list = vec![sys.clone(), colour.clone()];
    let second_list = vec![
        sys.clone(),
        colour.clone(),
        assistant("Red."),
        second.clone(),
    ];
    let third_list = vec![
        sys,
        colour,
        assistant("Red."),
        second,
        assistant("Blue."),
        sea,
    ];
    let mut fourth_list = third_list.clone();
    fourth_list.extend([assistant("The sea is deep."), user("Thank you.")]);

    let s = cost(&unit("system", "You are terse. Answer in one sentence."));
    let u1 = cost(&unit("user", "Name one primary colour."));
    let a1 = cost(&unit("assistant", "Red."));
    let u2 = cost(&unit("user", "Name a second one."));
    let a2 = cost(&unit("assistant", "Blue."));
    let u3 = cost(&unit("user", "Describe the sea in three sentences."));
    let a3 = cost(&unit("assistant", "The sea is deep."));
    let u4 = cost(&unit("user", "Thank you."));
    let p3 = s + u1 + a1 + u2 + a2 + u3;

    let slot = ReuseModel::LiveAppend { slack: tokens(1) };
    let rows = [
        (
            slot,
            false,
            [0, s + u1 + a1, s + u1 + a1 + u2 + a2, p3 - 1, p3 + a3],
        ),
        (
            ReuseModel::Whole,
            false,
            [0, s + u1 + a1, s + u1 + a1 + u2 + a2, 0, p3 + a3],
        ),
        (
            slot,
            true,
            [0, s + u1 + a1, s + u1 + a1 + u2 + a2, 0, p3 + a3],
        ),
    ];
    for (model, displace, expected) in rows {
        let server = start_as(
            Profile::Bloomery,
            |builder| builder.reuse(model).counts(CountsMode::Unreported),
            [
                Reply::text("Red."),
                Reply::text("Blue."),
                Reply::stall("The sea is wide and blue."),
                Reply::text("The sea is deep."),
                Reply::text("You are welcome."),
            ],
        )
        .await?;
        chat(server.addr(), &request(&first_list)).await?;
        chat(server.addr(), &request(&second_list)).await?;
        let mut live = Live::open(server.addr(), &streaming(&third_list, true)).await?;
        live.events(1).await?;
        drop(live);
        if displace {
            server.displace();
        }
        chat(server.addr(), &request(&third_list)).await?;
        chat(server.addr(), &request(&fourth_list)).await?;

        let recorded = server.requests();
        let cached: Vec<usize> = recorded
            .iter()
            .filter_map(|entry| entry.cached_tokens.map(Tokens::get))
            .collect();
        let prompts: Vec<usize> = recorded
            .iter()
            .filter_map(|entry| entry.prompt_tokens.map(Tokens::get))
            .collect();
        assert_eq!(
            cached, expected,
            "{model:?}, displaced {displace}: the cached tokens of the five requests; the cancelled third holds the second's whole answer"
        );
        assert_eq!(
            prompts.get(2),
            Some(&p3),
            "{model:?}: the cancelled request's prompt is counted"
        );
        assert_eq!(
            prompts.get(3),
            Some(&p3),
            "{model:?}: the resume is an exact repeat: the same prompt"
        );
        assert_eq!(
            prompts.last(),
            Some(&(p3 + a3 + u4)),
            "{model:?}: the fourth request is the third's prompt, its answer and one message"
        );
        server.shutdown().await?;
    }
    Ok(())
}
