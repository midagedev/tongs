use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::tools::seam::Bytes;
use crate::tools::support::blocking;

// WHY: cgroup v1 writes "no limit" as 2^63 rounded down to a page, and no machine holds 2^60 bytes.
const NO_LIMIT_FROM: u64 = 1 << 60;

const MIB: u128 = 1 << 20;
const GIB: u128 = 1 << 30;

pub const MEMORY_KILL_NOTICE: &str =
    "the kernel killed a process for memory while this command ran";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryKill {
    pub limit: Option<Bytes>,
}

impl MemoryKill {
    // WHY: the count is the cgroup's and says neither whose process it was nor which limit was hit, so the line claims
    // neither.
    pub(super) fn note(self) -> String {
        let killed = format!(
            "note: {MEMORY_KILL_NOTICE}: one of this command's, or another in the same cgroup."
        );
        match self.limit {
            Some(limit) => format!(
                "{killed} That cgroup's memory limit is {}, whatever `free` says.",
                said(limit)
            ),
            None => killed,
        }
    }
}

#[derive(Clone, Debug)]
struct Files {
    cgroup: PathBuf,
    meminfo: PathBuf,
}

#[derive(Clone, Debug)]
pub(super) struct KillCount(Option<Files>);

impl KillCount {
    pub(super) fn of_this_machine() -> Self {
        if cfg!(target_os = "linux") {
            Self::read_from("/sys/fs/cgroup".into(), "/proc/meminfo".into())
        } else {
            Self(None)
        }
    }

    pub(super) const fn read_from(cgroup: PathBuf, meminfo: PathBuf) -> Self {
        Self(Some(Files { cgroup, meminfo }))
    }

    pub(super) async fn so_far(&self, cancel: &CancellationToken) -> Option<u64> {
        let files = self.0.clone()?;
        read(cancel, move || kills(files.in_cgroup())).await
    }

    pub(super) async fn since(
        &self,
        before: Option<u64>,
        cancel: &CancellationToken,
    ) -> Option<MemoryKill> {
        let (files, before) = (self.0.clone()?, before?);
        read(cancel, move || {
            (kills(files.in_cgroup())? > before).then(|| MemoryKill {
                limit: limit(
                    files.in_cgroup(),
                    std::fs::read_to_string(&files.meminfo).ok().as_deref(),
                ),
            })
        })
        .await
    }
}

impl Files {
    fn in_cgroup(&self) -> impl Fn(&str) -> Option<String> {
        |file| std::fs::read_to_string(self.cgroup.join(file)).ok()
    }
}

// WHY: a count that could not be read is not known, and a command's own result never fails for it.
async fn read<T: Send + 'static>(
    cancel: &CancellationToken,
    look: impl FnOnce() -> Option<T> + Send + 'static,
) -> Option<T> {
    blocking(cancel, move |_| Ok(look())).await.ok().flatten()
}

fn kills(read: impl Fn(&str) -> Option<String>) -> Option<u64> {
    read("memory.events")
        .or_else(|| read("memory/memory.oom_control"))?
        .lines()
        .find_map(|line| line.strip_prefix("oom_kill "))
        .and_then(|count| count.trim().parse().ok())
}

// WHY: a limit at or over the machine's memory is none a command can meet, and then `free` is right.
fn limit(read: impl Fn(&str) -> Option<String>, meminfo: Option<&str>) -> Option<Bytes> {
    let machine = memory_total(meminfo?)?;
    read("memory.max")
        .or_else(|| read("memory/memory.limit_in_bytes"))?
        .trim()
        .parse()
        .ok()
        .filter(|bytes| (1..NO_LIMIT_FROM.min(machine)).contains(bytes))
        .map(Bytes::new)
}

// WHY: the kernel writes `kB` here and means 1024 bytes.
fn memory_total(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?;
    let kib: u64 = line.trim().strip_suffix("kB")?.trim().parse().ok()?;
    kib.checked_mul(1024)
}

fn said(limit: Bytes) -> String {
    let bytes = u128::from(limit.get());
    let mib = bytes / MIB;
    if mib < 1024 {
        return format!("{} MB", mib.max(1));
    }
    let tenths = bytes * 10 / GIB;
    match (tenths / 10, tenths % 10) {
        (whole, 0) => format!("{whole} GB"),
        (whole, tenth) => format!("{whole}.{tenth} GB"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(given: &[(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
        move |asked| {
            given
                .iter()
                .find(|(name, _)| *name == asked)
                .map(|(_, text)| (*text).to_owned())
        }
    }

    const V2: &str = "low 0\nhigh 0\nmax 4121\noom 9\noom_kill 7\noom_group_kill 3\n";
    const V1: &str = "oom_kill_disable 0\nunder_oom 1\noom_kill 5\n";
    const MACHINE: Option<&str> = Some("MemTotal:       263000000 kB\nMemFree:  1 kB\n");

    #[test]
    fn the_count_is_the_oom_kill_line_alone_in_either_version_of_cgroups() {
        assert_eq!(kills(files(&[("memory.events", V2)])), Some(7));
        assert_eq!(kills(files(&[("memory/memory.oom_control", V1)])), Some(5));
        assert_eq!(
            kills(files(&[
                ("memory.events", "oom 1\n"),
                ("memory/memory.oom_control", V1)
            ])),
            None,
            "a v2 file without the count is not answered from a v1 file"
        );
    }

    #[test]
    fn no_file_and_a_count_that_is_no_number_are_not_known() {
        assert_eq!(kills(files(&[])), None);
        for text in [
            "",
            "oom_kill",
            "oom_kill \n",
            "oom_kill many\n",
            "oom_kill -1\n",
        ] {
            assert_eq!(kills(|_| Some(text.to_owned())), None, "{text:?}");
        }
    }

    #[test]
    fn the_limit_is_known_only_under_the_machines_own_memory() {
        for (file, text, want) in [
            ("memory.max", "8589934592\n", Some(8_589_934_592)),
            (
                "memory/memory.limit_in_bytes",
                "268435456\n",
                Some(268_435_456),
            ),
            ("memory.max", "max\n", None),
            ("memory.max", "0\n", None),
            ("memory.max", "8G\n", None),
            ("memory.max", "269312000000\n", None),
            (
                "memory/memory.limit_in_bytes",
                "9223372036854771712\n",
                None,
            ),
        ] {
            assert_eq!(
                limit(|asked| (asked == file).then(|| text.to_owned()), MACHINE),
                want.map(Bytes::new),
                "{file} {text:?}"
            );
        }
        for machine in [None, Some(""), Some("MemTotal: lots kB\n")] {
            assert_eq!(
                limit(files(&[("memory.max", "8589934592\n")]), machine),
                None,
                "a machine whose memory cannot be read: {machine:?}"
            );
        }
    }

    #[test]
    fn the_note_names_the_limit_only_when_it_is_known() {
        assert_eq!(
            MemoryKill { limit: None }.note(),
            "note: the kernel killed a process for memory while this command ran: one of this command's, or another in the same cgroup."
        );
        for (bytes, want) in [
            (1, "1 MB"),
            (268_435_456, "256 MB"),
            (1_073_741_823, "1023 MB"),
            (1_610_612_736, "1.5 GB"),
            (8_589_934_592, "8 GB"),
        ] {
            assert_eq!(
                MemoryKill {
                    limit: Some(Bytes::new(bytes))
                }
                .note(),
                format!(
                    "note: the kernel killed a process for memory while this command ran: one of this command's, or another in the same cgroup. That cgroup's memory limit is {want}, whatever `free` says."
                )
            );
        }
    }
}
