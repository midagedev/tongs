//! The byte bound of the images a session holds, under bounds small enough to reach with the fixtures: the private
//! `*_within` functions take the bound the public ones give as [`HELD_BYTES`], which `tests/image_blobs.rs` reaches with
//! 3.7 MB images and the count of images it stops at first.

use std::path::Path;

use super::*;
use crate::clock::{Clock, FixedClock};
use crate::engine::{EngineId, ModelName};
use crate::entry::{HeadEntry, HeadName, HeaderEntry, Origin, UserEntry, Why};
use crate::facts::{EngineFacts, Fact, ReuseModel};
use crate::ids::SeqIds;
use crate::image::{ImageLimits, ImageRef};
use crate::run::{Cached, Price, prices};
use crate::store::MemStore;
use crate::units::UnixMillis;
use crate::wire::WireProfile;

fn fixture(name: &str) -> CheckedImage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name);
    CheckedImage::check(std::fs::read(path).unwrap(), &ImageLimits::default()).unwrap()
}

/// A user entry that carries `image`, after `parent`.
fn attached(ids: &SeqIds, clock: &FixedClock, parent: &Entry, image: ImageRef) -> Entry {
    Entry {
        id: ids.entry(),
        parent: Some(parent.id),
        at: clock.now(),
        body: EntryBody::User(UserEntry {
            text: "Look.".into(),
            origin: Origin::Attachment,
            image: Some(image),
        }),
    }
}

/// A journal with a header and blobs in the same store, and the header.
async fn journal() -> (Journal, Arc<MemStore>, SeqIds, FixedClock, Entry) {
    let store = Arc::new(MemStore::new());
    let (ids, clock) = (
        SeqIds::new(),
        FixedClock::new(UnixMillis::new(1_765_000_000_000)),
    );
    let root = Entry {
        id: ids.entry(),
        parent: None,
        at: clock.now(),
        body: EntryBody::Header(HeaderEntry {
            system: "S".into(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::Unrecorded,
        }),
    };
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let journal = Journal::create(
        Arc::clone(&store) as Arc<dyn Store>,
        ids.session(),
        root.clone(),
    )
    .await
    .unwrap()
    .with_blobs(Some(blobs));
    (journal, store, ids, clock, root)
}

#[tokio::test]
async fn an_image_past_the_byte_bound_is_refused_before_its_blob_is_written() {
    let (mut journal, store, ids, clock, root) = journal().await;
    let (red, green, jpeg) = (
        fixture("px_red_8x6.png"),
        fixture("px_green_6x8.png"),
        fixture("px_baseline_16x10.jpg"),
    );
    // 74 + 74 = 148 B fit a bound of 150; the 667 B jpeg does not.
    let mut parent = root;
    for image in [&red, &green] {
        journal
            .put_image_within(image, Bytes::new(150))
            .await
            .unwrap();
        let entry = attached(&ids, &clock, &parent, image.image_ref());
        journal
            .append(entry.clone(), Durability::Written)
            .await
            .unwrap();
        parent = entry;
    }
    let refused = journal
        .put_image_within(&jpeg, Bytes::new(150))
        .await
        .unwrap_err();
    assert!(
        matches!(
            &refused,
            JournalError::ImagesFull(ImagesFull::Bytes { carried, adding, limit })
                if carried.get() == 148 && adding.get() == 667 && limit.get() == 150
        ),
        "{refused}"
    );
    // Re-pinned 2026-12-11 (the second review of image input, item 5): the advice names what can succeed. A compaction
    // keeps the last turn whole, so right after the reads it frees nothing; `tests/vision.rs` measures the order it says
    // (`after_twenty_reads_in_one_turn_a_compaction_frees_nothing_and_after_one_more_message_it_makes_room`).
    assert_eq!(
        refused.to_string(),
        "too_many_images: the request's images are 148 B and the ones this call returned are 667 B more, past the 150 B a request carries — ask the user to send one more message and then run /compact (it keeps the last turn whole, so it frees only the images of earlier turns), or to branch back before an earlier image; then read the image again"
    );
    let mut written = store.blobs(&journal.session()).await.unwrap();
    written.sort_unstable();
    let mut expected = vec![red.sha256(), green.sha256()];
    expected.sort_unstable();
    assert_eq!(written, expected, "the refused image left no blob");
}

#[tokio::test]
async fn a_load_over_the_bound_reads_none_of_the_request_and_one_within_it_reads_all() {
    let (mut journal, _store, ids, clock, root) = journal().await;
    let images = [
        fixture("px_red_8x6.png"),
        fixture("px_green_6x8.png"),
        fixture("px_baseline_16x10.jpg"),
    ];
    let mut parent = root;
    for image in &images {
        journal.put_image(image).await.unwrap();
        let entry = attached(&ids, &clock, &parent, image.image_ref());
        journal
            .append(entry.clone(), Durability::Written)
            .await
            .unwrap();
        parent = entry;
    }
    let path = journal.tree().path();

    // 74 + 74 + 667 = 815 B of images on the path.
    *journal.tree.images_mut() = crate::image::ImageSource::new();
    journal.load_within(&path, Bytes::new(700)).await.unwrap();
    for image in &images {
        assert_eq!(
            journal
                .tree()
                .images()
                .verified(&image.image_ref())
                .map(|_| ()),
            Err(crate::image::ImageUnavailable {
                sha256: image.sha256(),
                why: Unavailability::OverBound
            }),
            "a request over the bound has none of its images held, and each says why"
        );
    }
    assert_eq!(held(&journal), 0, "nothing was read");

    journal.load_within(&path, Bytes::new(900)).await.unwrap();
    assert_eq!(
        held(&journal),
        815,
        "within a bound that holds them, the same request's images are read: an over-bound mark is not kept"
    );
    for image in &images {
        assert!(
            journal.tree().images().verified(&image.image_ref()).is_ok(),
            "{}",
            image.sha256()
        );
    }
}

/// The image bytes the journal's tree holds.
fn held(journal: &Journal) -> u64 {
    journal.tree().images().held_bytes().get()
}

/// A `head` entry that moves head `name` to `to`, hung on the active head's entry as a side entry is.
fn moving(ids: &SeqIds, clock: &FixedClock, journal: &Journal, name: &str, to: &Entry) -> Entry {
    Entry {
        id: ids.entry(),
        parent: Some(journal.tree().active_entry()),
        at: clock.now(),
        body: EntryBody::Head(HeadEntry {
            name: HeadName::new(name).unwrap(),
            to: to.id,
        }),
    }
}

/// The review's M2. An append that adds an image to the active path, or one that moves the head, lets go of the images of
/// other branches, oldest first, down to the bound, and never of the images the active path's request renders.
#[tokio::test]
async fn an_append_that_adds_an_image_or_moves_the_head_lets_go_of_other_branches_oldest_first() {
    let (mut journal, _store, ids, clock, root) = journal().await;
    let (red, green, jpeg) = (
        fixture("px_red_8x6.png"),
        fixture("px_green_6x8.png"),
        fixture("px_baseline_16x10.jpg"),
    );
    let holds =
        |journal: &Journal, image: &CheckedImage| journal.tree().images().holds(image.sha256());

    // Three branches from the root, a picture each: red, then green, then the jpeg on the head in use.
    let on_red = attached(&ids, &clock, &root, red.image_ref());
    journal.put_image(&red).await.unwrap();
    journal
        .append(on_red.clone(), Durability::Written)
        .await
        .unwrap();
    let to_green = moving(&ids, &clock, &journal, "green", &root);
    journal.append(to_green, Durability::Written).await.unwrap();
    journal.put_image(&green).await.unwrap();
    let on_green = attached(&ids, &clock, &root, green.image_ref());
    journal.append(on_green, Durability::Written).await.unwrap();
    let to_jpeg = moving(&ids, &clock, &journal, "jpeg", &root);
    journal.append(to_jpeg, Durability::Written).await.unwrap();
    journal.put_image(&jpeg).await.unwrap();
    assert_eq!(
        held(&journal),
        815,
        "all three are held until a line lets one go: 74 + 74 + 667 B"
    );

    // The jpeg is named on the head in use under a bound that holds it and one more picture: the oldest other goes.
    let bound = Bytes::new(667 + 74);
    let on_jpeg = attached(&ids, &clock, &root, jpeg.image_ref());
    journal
        .append_within(on_jpeg, Durability::Written, bound)
        .await
        .unwrap();
    assert!(
        !holds(&journal, &red),
        "red, the oldest of the other branches' pictures, is let go to bring the held bytes to the bound"
    );
    assert!(
        holds(&journal, &green) && holds(&journal, &jpeg),
        "green fits under the bound and the jpeg is the request's own"
    );
    assert_eq!(
        held(&journal),
        741,
        "the bound, no less: only what had to go went"
    );

    // The head moves to the red branch under a bound that holds one picture only: everything held is another branch's now.
    let back = moving(&ids, &clock, &journal, "main", &on_red);
    journal
        .append_within(back, Durability::Written, Bytes::new(74))
        .await
        .unwrap();
    assert_eq!(
        held(&journal),
        0,
        "a line that moves the head lets go of the pictures of the path it moved from, oldest first, down to the bound"
    );
}

/// The review's M3. The switch prices walk every entry of the tree, and a branch point's other children are walked on a
/// copy of the projection. A child that itself names a picture that is not held is priced by name
/// ([`Price::ImageUnavailable`]) and walked on, as the first child is; opened strictly, the copy refuses it and the entry
/// has no price at all. The child is an attachment here, the one entry a user can put a picture on: a session cannot
/// make a tool entry the later child of a call, since a branch at a call that waits is refused
/// (`not_a_branch_point`), so this shape comes from a journal that was written elsewhere, and the walk takes it.
#[tokio::test]
async fn a_later_child_that_names_a_picture_not_held_is_priced_by_name_and_not_dropped_from_the_walk()
 {
    let (mut journal, _store, ids, clock, root) = journal().await;
    let (red, green) = (fixture("px_red_8x6.png"), fixture("px_green_6x8.png"));

    // Two attachments hang on the header, the red one first; both pictures are held.
    let on_red = attached(&ids, &clock, &root, red.image_ref());
    journal.put_image(&red).await.unwrap();
    journal
        .append(on_red.clone(), Durability::Written)
        .await
        .unwrap();
    let to_green = moving(&ids, &clock, &journal, "green", &root);
    journal.append(to_green, Durability::Written).await.unwrap();
    journal.put_image(&green).await.unwrap();
    let on_green = attached(&ids, &clock, &root, green.image_ref());
    journal
        .append(on_green.clone(), Durability::Written)
        .await
        .unwrap();

    // The head moves back to the red branch under a bound that holds one picture: the green one is let go.
    let back = moving(&ids, &clock, &journal, "main", &on_red);
    journal
        .append_within(back, Durability::Written, Bytes::new(74))
        .await
        .unwrap();
    assert!(
        journal.tree().images().holds(red.sha256())
            && !journal.tree().images().holds(green.sha256()),
        "the picture of the head in use is held and the other branch's is not"
    );

    let engine = EngineId {
        backend: "fake".into(),
        served_model: ModelName::new("m"),
        fingerprint: "unknown".into(),
    };
    let tree = journal.hydrate_tree().await.unwrap();
    // A reuse fact, or every price is `Unknown`: the facts are asked before the images are.
    let facts = EngineFacts {
        reuse: Some(Fact::configured(ReuseModel::Whole)),
        ..EngineFacts::default()
    };
    let priced = prices(&tree, &Cached::last_sent(&tree, &engine), &facts);
    let price_of = |entry: &Entry| {
        priced
            .iter()
            .find_map(|(id, price)| (*id == entry.id).then_some(price))
    };
    assert!(
        matches!(price_of(&on_red), Some(price) if !matches!(price, Price::ImageUnavailable { .. })),
        "the first child, whose picture is held, has a price that is no refusal: {priced:?}"
    );
    assert_eq!(
        price_of(&on_green),
        Some(&Price::ImageUnavailable {
            entry: on_green.id,
            why: Unavailability::NotLoaded,
        }),
        "the later child names a picture that is not held: it is priced by name, and the walk does not drop it: {priced:?}"
    );
}
