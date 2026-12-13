//! The images on a path, for the meter and the policy: what the next request carries, and of that what no answer has
//! counted yet. Built from entries alone: no session, no engine.

use std::sync::Arc;

use tongs_core::clock::Clock;
use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{Answer, Call, CallId, EngineId, ModelName, ToolName};
use tongs_core::entry::{
    AssistantEntry, Compaction, Entry, EntryBody, Folder, HeaderEntry, Kind, NoteEntry, NoteKind,
    Origin, Sent, ToolEntry, ToolResult, UserEntry, Why,
};
use tongs_core::ids::{EntryId, Ids, SeqIds};
use tongs_core::image::{BlobHash, CheckedImage, ImageMedia, ImageRef, ToolImage};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::speed::Speed;
use tongs_core::tree::{Tree, TreeView};
use tongs_core::units::{Bytes, Tokens, UnixMillis};
use tongs_core::wire::{RequestFields, WireProfile};

use crate::chat::tree::{PathImages, path_images, resume_card};

/// A path under construction: each entry's parent is the one before.
pub(super) struct Path {
    ids: SeqIds,
    entries: Vec<Arc<Entry>>,
}

impl Path {
    pub(super) fn new() -> Self {
        let mut path = Self {
            ids: SeqIds::new(),
            entries: Vec::new(),
        };
        path.push(header(Why::Start));
        path
    }

    pub(super) fn push(&mut self, body: EntryBody) -> EntryId {
        let id = self.ids.entry();
        let parent = self.entries.last().map(|entry| entry.id);
        self.entries.push(Arc::new(Entry {
            id,
            parent,
            at: UnixMillis::new(1_765_000_000_000),
            body,
        }));
        id
    }

    pub(super) fn user(&mut self) -> EntryId {
        self.push(EntryBody::User(UserEntry {
            text: "Hello.".into(),
            origin: Origin::Typed,
            image: None,
        }))
    }

    /// An answer whose request the engine counted (`reported`) or did not.
    pub(super) fn answer(&mut self, reported: bool) {
        self.answer_counting(reported, None);
    }

    /// An answer that carries the `speed` its request measured, or none (an entry written before speed was kept).
    pub(super) fn answer_speed(&mut self, speed: Option<Speed>) {
        self.answer_counting(true, Some(Tokens::new(10)));
        if let Some(entry) = self.entries.pop()
            && let Some(mut entry) = Arc::into_inner(entry)
        {
            if let EntryBody::Assistant(answer) = &mut entry.body {
                answer.speed = speed;
            }
            self.entries.push(Arc::new(entry));
        }
    }

    /// The entries so far, in order.
    pub(super) fn entries(&self) -> &[Arc<Entry>] {
        &self.entries
    }

    /// [`Path::answer`] that also reports `completion` tokens.
    fn answer_counting(&mut self, reported: bool, completion: Option<Tokens>) {
        self.push(EntryBody::Assistant(AssistantEntry {
            answer: Answer {
                text: "Ok.".into(),
                reasoning: String::new(),
                calls: Vec::new(),
                finish: Some("stop".into()),
            },
            request: Sent {
                digest: PrefixDigest::from_bytes([7; 32]),
                messages: 2,
                engine: EngineId {
                    backend: "fake".into(),
                    served_model: ModelName::new("m"),
                    fingerprint: "unknown".into(),
                },
                fields: RequestFields::model(ModelName::new("m")),
            },
            usage: Usage {
                reused: if reported {
                    Reused::Reported {
                        prompt: Tokens::new(100),
                        cached: Tokens::new(0),
                    }
                } else {
                    Reused::NotReported
                },
                completion,
            },
            speed: None,
            verdict: Verdict::NoFloor,
            model: None,
        }));
    }

    /// A tool entry that returned `images` pictures.
    fn tool(&mut self, images: usize) {
        let image = |n: usize| {
            ToolImage::new(
                format!("Image {n}"),
                ImageRef {
                    sha256: BlobHash::of(&n.to_be_bytes()),
                    media: ImageMedia::Png,
                    bytes: Bytes::new(74),
                    width: 8,
                    height: 6,
                },
            )
        };
        self.push(EntryBody::Tool(ToolEntry {
            call: CallId::new("c"),
            result: ToolResult::Output {
                check: None,
                text: "ok".into(),
                exit: None,
                images: (0..images).map(image).collect(),
            },
        }));
    }

    /// An answer that calls `read` as `c1`, with no counts.
    pub(super) fn call(&mut self) {
        self.push(EntryBody::Assistant(AssistantEntry {
            answer: Answer {
                text: String::new(),
                reasoning: String::new(),
                calls: vec![Call {
                    id: CallId::new("c1"),
                    name: ToolName::new("read"),
                    arguments: r#"{"path":"red.png"}"#.into(),
                }],
                finish: Some("tool_calls".into()),
            },
            request: Sent {
                digest: PrefixDigest::from_bytes([6; 32]),
                messages: 2,
                engine: EngineId {
                    backend: "fake".into(),
                    served_model: ModelName::new("m"),
                    fingerprint: "unknown".into(),
                },
                fields: RequestFields::model(ModelName::new("m")),
            },
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
            speed: None,
            verdict: Verdict::NoFloor,
            model: None,
        }));
    }

    /// The tool entry of call `c1` holding `image`.
    fn tool_of(&mut self, image: &CheckedImage) {
        self.push(EntryBody::Tool(ToolEntry {
            call: CallId::new("c1"),
            result: ToolResult::Output {
                check: None,
                text: "red.png: png image".into(),
                exit: None,
                images: vec![ToolImage::new(
                    "Image returned by read red.png",
                    image.image_ref(),
                )],
            },
        }));
    }

    /// The tool entry that answers call `c1` with text only.
    pub(super) fn reply(&mut self) {
        self.push(EntryBody::Tool(ToolEntry {
            call: CallId::new("c1"),
            result: ToolResult::Output {
                check: None,
                text: "ok".into(),
                exit: None,
                images: Vec::new(),
            },
        }));
    }

    /// A context note of `kind`, written as the host writes one.
    pub(super) fn note(&mut self, kind: NoteKind) -> EntryId {
        self.push(EntryBody::Note(NoteEntry::of(kind, format!("note {kind}"))))
    }

    /// The tree of the entries so far, as the journal's tree holds them, and the view the overlay reads.
    pub(super) fn view(&self) -> TreeView {
        let mut entries = self.entries.iter();
        let root = entries.next().expect("a path has its header");
        let mut tree = Tree::new(Arc::clone(root)).unwrap();
        for entry in entries {
            tree.push(Arc::clone(entry)).unwrap();
        }
        TreeView::new(self.ids.session(), tree, Bytes::new(0)).unwrap()
    }

    fn images(&self) -> PathImages {
        path_images(&self.entries)
    }
}

fn header(why: Why) -> EntryBody {
    EntryBody::Header(HeaderEntry {
        system: "S".into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why,
        folder: Folder::Unrecorded,
    })
}

#[test]
fn a_path_with_no_image_has_none_sent_and_none_uncounted() {
    let mut path = Path::new();
    path.user();
    path.answer(true);
    assert_eq!(path.images(), PathImages::default());
}

#[test]
fn the_images_after_the_last_counted_answer_are_the_ones_no_count_holds() {
    let mut path = Path::new();
    path.user();
    path.tool(2);
    assert_eq!(
        path.images(),
        PathImages {
            sent: 2,
            uncounted: 2
        },
        "no answer has counted a request that carried them"
    );
    path.answer(true);
    assert_eq!(
        path.images(),
        PathImages {
            sent: 2,
            uncounted: 0
        },
        "an answer that reported a count held every image before it"
    );
    path.user();
    path.tool(1);
    assert_eq!(
        path.images(),
        PathImages {
            sent: 3,
            uncounted: 1
        },
        "the next request carries all three, and the count covers two"
    );
    path.answer(false);
    assert_eq!(
        path.images(),
        PathImages {
            sent: 3,
            uncounted: 1
        },
        "an answer with no count counts nothing: the new image stays uncounted"
    );
}

#[test]
fn a_compaction_drops_what_it_summarized_and_what_the_kept_turn_carries_is_uncounted_until_an_answer()
 {
    let mut path = Path::new();
    path.user();
    path.tool(3);
    path.answer(true);
    let kept = path.user();
    path.tool(1);
    path.answer(true);
    path.push(header(Why::Compaction(Compaction {
        summary: "Summary.".into(),
        tail_start: kept,
        instruction: "Summarize.".into(),
        usage: Usage {
            reused: Reused::NotReported,
            completion: None,
        },
    })));
    assert_eq!(
        path.images(),
        PathImages {
            sent: 1,
            uncounted: 1
        },
        "the three before the kept turn are in the summary and not in the request; the kept turn's one is sent, and the engine has not counted a request that held the summary"
    );
    path.answer(true);
    assert_eq!(
        path.images(),
        PathImages {
            sent: 1,
            uncounted: 0
        },
        "and counted once an answer after the compaction reports"
    );
}

/// The review's F1: a session whose turn read a picture is priced all the way down, and the resume card, which reads
/// the price of the head's tip, says what the next request re-reads instead of "unknown". Built through the journal,
/// which holds the picture's bytes as a session does.
#[tokio::test]
async fn the_resume_card_of_a_session_that_read_a_picture_is_priced() {
    use tongs_core::clock::FixedClock;
    use tongs_core::engine::{EngineId, ModelName};
    use tongs_core::facts::EngineFacts;
    use tongs_core::image::{CheckedImage, ImageLimits};
    use tongs_core::journal::Journal;
    use tongs_core::run::{Cached, prices};
    use tongs_core::store::{BlobStore, Durability, MemStore, Store};
    use tongs_core::tree::TreeView;
    use tongs_tui::UiEvent;

    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images/px_red_8x6.png");
    let red =
        CheckedImage::check(std::fs::read(fixture).unwrap(), &ImageLimits::default()).unwrap();
    let (ids, clock) = (
        SeqIds::new(),
        FixedClock::new(UnixMillis::new(1_765_000_000_000)),
    );
    let store = Arc::new(MemStore::new());
    let root = Entry {
        id: ids.entry(),
        parent: None,
        at: clock.now(),
        body: header(Why::Start),
    };
    let session = ids.session();
    let mut journal = Journal::create(Arc::clone(&store) as Arc<dyn Store>, session, root.clone())
        .await
        .unwrap()
        .with_blobs(Some(Arc::clone(&store) as Arc<dyn BlobStore>));
    journal.put_image(&red).await.unwrap();
    let mut path = Path::new();
    // The same entries as the journal's, on the journal's own root: user, an answer with a call, the call's picture, the
    // final answer with its counts.
    path.entries = vec![Arc::new(root)];
    path.ids = ids;
    path.user();
    path.call();
    path.tool_of(&red);
    path.answer_counting(true, Some(Tokens::new(3)));
    for entry in path.entries.iter().skip(1) {
        journal
            .append(entry.as_ref().clone(), Durability::Written)
            .await
            .unwrap();
    }
    let tree = journal.tree();
    let engine = EngineId {
        backend: "fake".into(),
        served_model: ModelName::new("m"),
        fingerprint: "unknown".into(),
    };
    let facts = EngineFacts::from_flags(Some("live-append:1"), None).unwrap();
    let priced = prices(tree, &Cached::last_sent(tree, &engine), &facts);
    let kinds: Vec<_> = priced
        .iter()
        .filter_map(|(id, _)| tree.get(*id).map(|entry| entry.kind()))
        .collect();
    assert_eq!(
        kinds,
        [Kind::Header, Kind::User, Kind::Tool, Kind::Assistant],
        "every branch point is priced, the one that follows the picture and the answer after it included"
    );
    let view = TreeView::new(session, tree.clone(), Bytes::new(0)).unwrap();
    assert_eq!(
        resume_card(&view, &priced),
        UiEvent::Resumed {
            turns: 1,
            warm: Some(tongs_tui::Tokens(0)),
            will_reread: Some(tongs_tui::Tokens(103)),
            seconds: None,
        },
        "the card says what the next request re-reads (the answer's prompt and completion, 100 and 3), not that the price is unknown"
    );
}
