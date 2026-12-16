use super::*;
use crate::engine::{Call, CallId, ModelName, ToolName};
use crate::wire::BudgetField;

const BUDGET: u32 = 4096;

fn answer(thought_bytes: usize, call_bytes: usize) -> Answer {
    Answer {
        text: String::new(),
        reasoning: "t".repeat(thought_bytes),
        calls: vec![Call {
            id: CallId::new("c1"),
            name: ToolName::new("shell"),
            arguments: "a".repeat(call_bytes),
        }],
        finish: Some("tool_calls".to_owned()),
    }
}

fn cut(reasoned: u64) -> Thought {
    Thought::Cut {
        budget: Tokens::new(u64::from(BUDGET)),
        reasoned: Tokens::new(reasoned),
    }
}

fn after(sent: Option<ReasoningBudget>, answer: &Answer, completion: u64) -> Thought {
    Thought::Capped.after_calls(sent, answer, Some(Tokens::new(completion)))
}

const ASKED: Option<ReasoningBudget> = Some(ReasoningBudget::Tokens(BUDGET));

#[test]
fn a_thought_of_the_budget_that_ends_in_a_small_call_is_cut_and_says_how_long_it_read() {
    let small_call = answer(16_384, 17);
    assert_eq!(
        after(ASKED, &small_call, 4_130),
        cut(4_124),
        "4,130 completion tokens, 16,384 of the 16,406 bytes reasoning: 4,124 of them are the thought"
    );
}

#[test]
fn the_thought_counts_as_cut_from_a_sixteenth_under_the_budget() {
    for (reasoned, thought) in [(3_840, cut(3_840)), (3_839, Thought::Capped)] {
        assert_eq!(
            cut_by(BUDGET, Some(Tokens::new(reasoned))),
            thought,
            "{reasoned} tokens of a {BUDGET} budget"
        );
    }
    assert_eq!(
        cut_by(1_024, Some(Tokens::new(960))),
        Thought::Cut {
            budget: Tokens::new(1_024),
            reasoned: Tokens::new(960)
        },
        "the margin is a sixteenth of whichever budget was sent"
    );
    assert_eq!(
        cut_by(1_024, Some(Tokens::new(959))),
        Thought::Capped,
        "a token under a sixteenth of 1,024 is not cut"
    );
}

#[test]
fn a_long_call_after_a_short_thought_is_not_a_cut_thought() {
    let a_page = answer(400, 20_000);
    assert_eq!(
        after(ASKED, &a_page, 5_000),
        Thought::Capped,
        "5,000 completion tokens over a thought of 400 bytes and a call of 20,000 are about 98 of thought"
    );
}

#[test]
fn a_reply_with_no_thought_or_no_completion_count_has_no_cut_to_read() {
    assert_eq!(
        after(ASKED, &answer(0, 40), 9_000),
        Thought::Capped,
        "no reasoning bytes, no share of the completion"
    );
    assert_eq!(
        Thought::Capped.after_calls(ASKED, &answer(16_384, 17), None),
        Thought::Capped,
        "a server that reports no completion tokens leaves the cap where it was"
    );
}

#[test]
fn only_a_request_that_carried_a_count_of_tokens_has_a_budget_to_reach() {
    let thought = answer(16_384, 17);
    for sent in [
        None,
        Some(ReasoningBudget::Unbounded),
        Some(ReasoningBudget::Tokens(0)),
    ] {
        assert_eq!(
            after(sent, &thought, 4_130),
            Thought::Capped,
            "{sent:?} is no budget a thought can reach"
        );
    }
}

#[test]
fn the_request_after_the_one_with_no_cap_has_its_budget_again_whatever_that_one_answered() {
    let long = answer(65_536, 17);
    for sent in [Some(ReasoningBudget::Unbounded), ASKED, None] {
        assert_eq!(
            cut(4_124).after_calls(sent, &long, Some(Tokens::new(16_400))),
            Thought::Capped,
            "{sent:?}"
        );
    }
}

#[test]
fn the_counts_of_a_huge_reply_do_not_overflow() {
    let share = u128::from(u64::MAX) * 16_384 / 16_406;
    assert_eq!(
        reasoned(&answer(16_384, 17), Some(Tokens::new(u64::MAX))),
        Some(Tokens::new(u64::try_from(share).unwrap())),
        "the share is taken in 128 bits"
    );
}

fn fields(budget: Option<ReasoningBudget>) -> RequestFields {
    let mut fields = RequestFields::model(ModelName::new("m"));
    fields.reasoning_budget = budget;
    fields
}

#[test]
fn a_cut_thought_lifts_a_token_budget_of_the_next_request_and_leaves_every_other_field_alone() {
    let named = BudgetField::new("reasoning_budget_tokens").unwrap();
    let mut capped = fields(ASKED);
    capped.budget_field = Some(named);
    let lifted = cut(4_124).fields(capped.clone());
    assert_eq!(
        lifted,
        RequestFields {
            reasoning_budget: Some(ReasoningBudget::Unbounded),
            ..capped.clone()
        },
        "only the budget changes, in the field the engine's entry names"
    );
    assert_eq!(
        Thought::Capped.fields(capped.clone()),
        capped,
        "a thought that was not cut changes nothing"
    );
}

#[test]
fn a_request_with_no_budget_or_none_to_lift_is_sent_as_it_was() {
    for budget in [None, Some(ReasoningBudget::Unbounded)] {
        let sent = fields(budget);
        assert_eq!(
            cut(4_124).fields(sent.clone()),
            sent,
            "{budget:?}: a named level (an effort field) has no budget, and a lifted one no cap to lift"
        );
    }
}

#[test]
fn the_uncapped_request_names_the_turn_the_budget_and_the_thought_that_met_it() {
    assert_eq!(
        cut(4_124).lifted(3),
        Some(Event::BudgetLifted {
            turn: 3,
            cap: Tokens::new(4_096),
            thought: Tokens::new(4_124),
        }),
        "the event of the request that goes out with no cap"
    );
    assert_eq!(
        Thought::Capped.lifted(3),
        None,
        "a capped request says nothing"
    );
}
