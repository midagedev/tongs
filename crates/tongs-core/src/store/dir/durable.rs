use std::fs::File;
use std::io;
use std::path::Path;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Durable(());

pub(crate) fn sync_dir(path: &Path) -> io::Result<Durable> {
    // WHY: Windows has no directory handle to sync; there a rename is durable once `MoveFileEx` returns.
    if cfg!(unix) {
        File::open(path)?.sync_all()?;
    }
    Ok(Durable(()))
}

pub(crate) fn let_go(lock: &File) {
    // WHY: a lock that cannot be let go here goes with the file's last copy.
    lock.unlock().ok();
}

#[cfg(unix)]
pub(crate) fn sync_held(dir: &File) -> io::Result<Durable> {
    dir.sync_all()?;
    Ok(Durable(()))
}
