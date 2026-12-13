#![cfg(test)]
//! What a session records of the folder it was started in (design §3.1): the first header holds it, written once with
//! the session; a journal from before the field reads as unrecorded and opens as it did; a reopen rewrites nothing;
//! and how a recorded folder stands to the folder a host works in is one function, compared as text.

use tongs_core::engine::CancellationToken;
use tongs_core::entry::{Folder, FolderPath, Standing};
use tongs_core::ids::SessionId;
use tongs_core::journal::Journal;
use tongs_core::run::{SessionSpec, UserInput};
use tongs_core::store::Store;
use tongs_core::tree::SessionCard;
use tongs_core::workfolder::WorkFolder;

use super::support::{Step, TempDir, rig};

/// The text of session `id`'s journal in `store`.
async fn journal(store: &dyn Store, id: &SessionId) -> String {
    String::from_utf8(store.read(id).await.unwrap()).unwrap()
}

/// The path `dir` is written as in a journal.
fn text_of(dir: &TempDir) -> String {
    dir.path().to_str().unwrap().to_owned()
}

#[tokio::test]
async fn a_new_session_records_the_folder_it_was_started_in_in_its_first_header_and_a_reopen_rewrites_nothing()
 {
    let (here, elsewhere) = (
        TempDir::new("folder-here"),
        TempDir::new("folder-elsewhere"),
    );
    let rig = rig().build(vec![Step::reply(&["One."]), Step::reply(&["Two."])]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().work(WorkFolder::new([here.path()]).unwrap()))
        .await
        .unwrap();
    let id = session.id();
    let header = journal(rig.store.as_ref(), &id)
        .await
        .lines()
        .next()
        .unwrap()
        .to_owned();
    assert!(
        header.contains(&format!(
            r#""why":"start","folder":{}"#,
            serde_json::to_string(&text_of(&here)).unwrap()
        )),
        "the first header holds the folder, after its `why`, as the work folder renders it: {header}"
    );
    session
        .prompt(UserInput::typed("q1"), CancellationToken::new())
        .await
        .unwrap();
    let recorded = Folder::At(FolderPath::new(text_of(&here)).unwrap());
    assert_eq!(
        session.tree().await.unwrap().card().folder,
        recorded,
        "the resume card reads the folder off the first header"
    );
    drop(session);

    // The session is reopened in another folder and goes on: its journal grows by appends only, so the header's bytes
    // and the folder they hold stay what the session was made with.
    let session = rig
        .harness
        .open_session_with(&id, WorkFolder::new([elsewhere.path()]).unwrap())
        .await
        .unwrap();
    session
        .prompt(UserInput::typed("q2"), CancellationToken::new())
        .await
        .unwrap();
    let after = journal(rig.store.as_ref(), &id).await;
    assert_eq!(
        after.lines().next(),
        Some(header.as_str()),
        "a reopen does not rewrite the header"
    );
    assert_eq!(
        after.matches(r#""folder""#).count(),
        1,
        "no later entry repeats the folder"
    );
    assert_eq!(
        session.tree().await.unwrap().card().folder,
        recorded,
        "the folder a session is reopened in does not move the recorded one"
    );
}

#[tokio::test]
async fn a_session_made_with_no_work_folder_records_none_rather_than_an_empty_one() {
    let rig = rig().build(vec![Step::reply(&["One."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let written = journal(rig.store.as_ref(), &session.id()).await;
    assert!(
        !written.contains("folder"),
        "no folder granted, no `folder` key: {written}"
    );
    assert_eq!(
        session.tree().await.unwrap().card().folder,
        Folder::Unrecorded,
        "the card says so in a type, not in an empty text"
    );
}

/// A journal as this build's first release wrote it: the header and one question, with no `folder` key anywhere.
const OLD_JOURNAL: &str = concat!(
    r#"{"v":1,"id":"00000000000000000000000000000001","parent":null,"at":1765000000000,"kind":"header","system":"You are terse.","wire":{"version":1,"reasoning":"send"},"why":"start"}"#,
    "\n",
    r#"{"v":1,"id":"00000000000000000000000000000002","parent":"00000000000000000000000000000001","at":1765000000001,"kind":"user","text":"Name a colour.","origin":"typed"}"#,
    "\n",
);

#[tokio::test]
async fn a_journal_written_before_the_folder_was_recorded_opens_reads_as_unrecorded_and_is_left_as_it_was()
 {
    let rig = rig().build(vec![Step::reply(&["Red."])]);
    let id = SessionId::from_bytes(7_u128.to_be_bytes());
    rig.store.create(&id, OLD_JOURNAL.as_bytes()).await.unwrap();

    let (tree, pending) = Journal::peek(rig.store.as_ref(), id).await.unwrap();
    let card = SessionCard::read(id, &tree, pending);
    assert_eq!(
        card.folder,
        Folder::Unrecorded,
        "an old journal records no folder, and says so"
    );
    assert_eq!(card.title, "Name a colour.", "and it reads as it did");

    let session = rig
        .harness
        .open_session_with(
            &id,
            WorkFolder::new([TempDir::new("folder-old").path()]).unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        session.tree().await.unwrap().card().folder,
        Folder::Unrecorded,
        "an open session of it reads the same"
    );
    drop(session);
    assert_eq!(
        journal(rig.store.as_ref(), &id).await,
        OLD_JOURNAL,
        "opening it wrote nothing: no folder is guessed into its header"
    );
}

#[test]
fn a_recorded_folder_is_compared_as_text_with_the_first_root_of_the_work_folder() {
    let here = TempDir::new("folder-standing");
    let work = WorkFolder::new([here.path()]).unwrap();
    let recorded = Folder::started_in(&work);
    assert_eq!(
        recorded.standing(&work),
        Standing::Here,
        "a session is of the folder it was started in"
    );

    let other = FolderPath::new("/work/another/place").unwrap();
    assert_eq!(
        Folder::At(other.clone()).standing(&work),
        Standing::Elsewhere(&other),
        "a recorded folder that is not this one is elsewhere, and a folder that does not exist on this disk is simply \
         another one: nothing reads the disk"
    );
    assert_eq!(
        Folder::Unrecorded.standing(&work),
        Standing::Unrecorded,
        "no record is not a match and not a mismatch"
    );
    assert_eq!(
        Folder::At(other.clone()).standing(&WorkFolder::none()),
        Standing::Elsewhere(&other),
        "with no folder granted, nothing is of this folder"
    );
    assert_eq!(
        Folder::started_in(&WorkFolder::none()),
        Folder::Unrecorded,
        "a session made with no folder granted records none"
    );
}

#[cfg(unix)]
#[test]
fn a_link_a_trailing_slash_and_a_dot_name_the_folder_their_target_does_and_a_sibling_is_elsewhere()
{
    let dir = TempDir::new("folder-links");
    let (real, sibling) = (dir.join("real"), dir.join("real2"));
    std::fs::create_dir(&real).unwrap();
    std::os::unix::fs::symlink(&real, dir.join("link")).unwrap();
    let granted = |path: &std::path::Path| WorkFolder::new([path]).unwrap();
    let recorded = Folder::started_in(&granted(&real));

    for (what, typed) in [
        ("the folder itself", real.clone()),
        ("a link to it", dir.join("link")),
        ("it with a trailing slash", real.join("")),
        (
            "a link to it with a trailing slash",
            dir.join("link").join(""),
        ),
        ("it through a dot", real.join(".")),
    ] {
        assert_eq!(
            recorded.standing(&granted(&typed)),
            Standing::Here,
            "{what}: the work folder follows links and drops the slash, so both sides are one text"
        );
    }

    // A session started through the link records the target, so it is found from the target too.
    let through_link = Folder::started_in(&granted(&dir.join("link")));
    assert_eq!(
        through_link.standing(&granted(&real)),
        Standing::Here,
        "what a link recorded is its target"
    );

    // A folder that is another folder, here a sibling, is elsewhere.
    std::fs::create_dir(&sibling).unwrap();
    assert!(
        matches!(
            recorded.standing(&granted(&sibling)),
            Standing::Elsewhere(_)
        ),
        "a different folder is elsewhere, whatever its name resembles"
    );
}
