//! The Linux carrier: a `memfd` written whole, then sealed so that nothing can change, grow or shrink it.

use std::os::fd::{AsFd as _, OwnedFd};

use rustix::fs::{
    FileType, MemfdFlags, SealFlags, fcntl_add_seals, fcntl_get_seals, fstat, memfd_create,
};
use rustix::io::{Errno, FdFlags, fcntl_setfd, write};

use super::super::LaunchError;
use super::failed;

/// Every seal this carrier puts on: no more seals, no write, no growing and no shrinking.
const SEALED: SealFlags = SealFlags::SEAL
    .union(SealFlags::WRITE)
    .union(SealFlags::GROW)
    .union(SealFlags::SHRINK);

/// A memory file that holds `payload`, sealed, and whose descriptor survives `exec`.
///
/// # Errors
///
/// [`LaunchError::Handover`] naming the step the system refused.
pub(in crate::launch) fn make(payload: &[u8]) -> Result<OwnedFd, LaunchError> {
    let file = memfd_create("tongs", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)
        .map_err(failed("make the memory file"))?;
    let mut rest = payload;
    while !rest.is_empty() {
        match write(&file, rest) {
            // A memory file takes every byte or says why not: a write of none would never end.
            Ok(0) => return Err(failed("write the environment")(Errno::IO)),
            Ok(written) => rest = rest.get(written..).unwrap_or_default(),
            Err(Errno::INTR) => {}
            Err(error) => return Err(failed("write the environment")(error)),
        }
    }
    fcntl_add_seals(&file, SEALED).map_err(failed("seal the memory file"))?;
    fcntl_setfd(&file, FdFlags::empty()).map_err(failed("keep the descriptor across exec"))?;
    Ok(file)
}

/// Whether `descriptor` is what [`make`] makes: a regular file that is sealed against any change.
pub(in crate::launch) fn is_one(descriptor: &OwnedFd) -> bool {
    let regular = fstat(descriptor)
        .is_ok_and(|stat| FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile);
    regular && fcntl_get_seals(descriptor.as_fd()).is_ok_and(|seals| seals.contains(SEALED))
}
