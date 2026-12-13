use std::fs;
use std::path::{Path, PathBuf};

use super::*;

/// A directory of its own under the system's temporary one, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("tongs-workspace-{name}-{}", std::process::id()));
        // R4 reason: a directory left by an earlier run of this test is replaced.
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("a scratch directory");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    /// A repository's `.git` folder with `head` as its `HEAD`.
    fn repository(&self, head: &str) {
        let git = self.0.join(".git");
        fs::create_dir_all(&git).expect("a .git folder");
        fs::write(git.join("HEAD"), head).expect("a HEAD");
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        // R4 reason: a leftover directory in the temp directory is harmless.
        fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn parse_git_head_reads_branches_and_detached_shas() {
    assert_eq!(
        parse_git_head("ref: refs/heads/main\n"),
        Some("main".to_owned())
    );
    assert_eq!(
        parse_git_head("ref: refs/heads/feat/tui-polish\n"),
        Some("feat/tui-polish".to_owned())
    );
    assert_eq!(
        parse_git_head("0123456789abcdef0123456789abcdef01234567\n"),
        Some("@0123456".to_owned())
    );
    assert_eq!(parse_git_head(""), None);
    assert_eq!(parse_git_head("not-a-sha"), None);
}

// The branch was read once at start and then kept: a checkout made during the chat left the status line on the old name.
#[tokio::test]
async fn the_branch_read_again_is_the_one_the_head_names_now() {
    let repo = Dir::new("checkout");
    repo.repository("ref: refs/heads/main\n");
    assert_eq!(
        Branch::read(repo.path()).await,
        Branch::At("main".to_owned())
    );
    repo.repository("ref: refs/heads/feat/x\n");
    assert_eq!(
        Branch::read(repo.path()).await,
        Branch::At("feat/x".to_owned()),
        "a head that moved is the new name at the next read"
    );
    repo.repository("0123456789abcdef0123456789abcdef01234567\n");
    assert_eq!(
        Branch::read(repo.path()).await,
        Branch::At("@0123456".to_owned()),
        "and a detached head is its short sha"
    );
}

#[tokio::test]
async fn a_folder_inside_a_repository_reads_its_head_up_to_the_walks_depth_and_none_beyond() {
    let repo = Dir::new("inside");
    repo.repository("ref: refs/heads/main\n");
    let mut inner = repo.path().to_path_buf();
    for level in 1..=GIT_WALK_MAX_DEPTH {
        inner.push(format!("d{level}"));
        fs::create_dir_all(&inner).expect("a folder in the repository");
        let read = Branch::read(&inner).await;
        if level < GIT_WALK_MAX_DEPTH {
            assert_eq!(read, Branch::At("main".to_owned()), "{level} folders down");
        } else {
            assert_eq!(
                read,
                Branch::NoRepository,
                "{level} folders down is past the walk: its `.git` is {GIT_WALK_MAX_DEPTH} folders up from the start's own"
            );
        }
    }
}

#[tokio::test]
async fn a_linked_worktree_whose_git_is_a_file_reads_the_head_it_names() {
    let main = Dir::new("worktree-main");
    let head_dir = main.path().join("gitdir");
    fs::create_dir_all(&head_dir).expect("the head's folder");
    fs::write(head_dir.join("HEAD"), "ref: refs/heads/side\n").expect("a HEAD");
    let tree = Dir::new("worktree-tree");
    fs::write(
        tree.path().join(".git"),
        format!("gitdir: {}\n", head_dir.display()),
    )
    .expect("a .git file");
    assert_eq!(
        Branch::read(tree.path()).await,
        Branch::At("side".to_owned())
    );
}

// A head that is there and cannot be used is told apart from no repository: the read error was swallowed into `None`.
#[tokio::test]
async fn a_head_that_cannot_be_used_is_unreadable_and_no_repository_is_not() {
    let junk = Dir::new("junk");
    junk.repository("this is not a head\n");
    assert_eq!(
        Branch::read(junk.path()).await,
        Branch::Unreadable(Unread::NotAHead)
    );

    let missing = Dir::new("missing-head");
    fs::create_dir_all(missing.path().join(".git")).expect("a .git folder with no HEAD");
    assert_eq!(
        Branch::read(missing.path()).await,
        Branch::Unreadable(Unread::Disk(io::ErrorKind::NotFound)),
        "a repository whose head is missing is a read that failed, by its error kind"
    );

    let gitfile = Dir::new("junk-gitfile");
    fs::write(gitfile.path().join(".git"), "nothing useful\n").expect("a .git file");
    assert_eq!(
        Branch::read(gitfile.path()).await,
        Branch::Unreadable(Unread::NotAHead)
    );
}

#[tokio::test]
async fn the_project_file_is_the_first_of_the_two_names_and_none_when_the_session_reads_none() {
    let folder = Dir::new("project");
    assert_eq!(
        ProjectName::read(folder.path(), ProjectFile::Read).await,
        ProjectName::Absent
    );
    fs::write(folder.path().join("CLAUDE.md"), "x").expect("a file");
    assert_eq!(
        ProjectName::read(folder.path(), ProjectFile::Read).await,
        ProjectName::Found("CLAUDE.md")
    );
    fs::write(folder.path().join("AGENTS.md"), "x").expect("a file");
    assert_eq!(
        ProjectName::read(folder.path(), ProjectFile::Read).await,
        ProjectName::Found("AGENTS.md"),
        "AGENTS.md first"
    );
    assert_eq!(
        ProjectName::read(folder.path(), ProjectFile::Skip).await,
        ProjectName::NotRead,
        "a session that reads none looked for none"
    );
}

#[test]
fn the_ui_is_told_names_only_where_there_are_some_and_the_rows_say_what_could_not_be_read() {
    let read = Workspace {
        branch: Branch::At("main".to_owned()),
        project: ProjectName::Found("AGENTS.md"),
    };
    assert_eq!(
        read.names(),
        Names {
            branch: Some("main".to_owned()),
            project_file: Some("AGENTS.md".to_owned())
        }
    );
    assert!(read.notes().is_empty(), "what was read needs no row");

    let failed = Workspace {
        branch: Branch::Unreadable(Unread::Disk(io::ErrorKind::PermissionDenied)),
        project: ProjectName::Unreadable(Unread::Disk(io::ErrorKind::PermissionDenied)),
    };
    assert_eq!(failed.names(), Names::default());
    let notes = failed.notes();
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert!(
        notes[0].starts_with("git_head_unreadable: ") && notes[0].contains("permission denied"),
        "{notes:?}"
    );
    assert!(
        notes[1].starts_with("project_file_unlooked: ") && notes[1].contains(" — check "),
        "{notes:?}"
    );

    let absent = Workspace {
        branch: Branch::NoRepository,
        project: ProjectName::Absent,
    };
    assert_eq!(absent.names(), Names::default());
    assert!(
        absent.notes().is_empty(),
        "a folder with no repository and no project file is nothing to say"
    );
}
