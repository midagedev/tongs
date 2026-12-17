use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::cgroup;
use crate::tools::seam::Bytes;
use crate::tools::support::blocking;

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
                limit.memory_words()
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
            Self::read_from(cgroup::ROOT.into(), cgroup::MEMINFO.into())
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
                limit: cgroup::under_the_machine(
                    cgroup::memory_limit(files.in_cgroup()),
                    cgroup::machine_memory(|_| std::fs::read_to_string(&files.meminfo).ok()),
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

    #[cfg(target_os = "linux")]
    #[test]
    fn on_linux_the_files_are_the_kernels_own() {
        let files = KillCount::of_this_machine()
            .0
            .expect("a Linux machine has files to look at, whether or not they are there");
        assert_eq!(
            (files.cgroup.to_str(), files.meminfo.to_str()),
            (Some("/sys/fs/cgroup"), Some("/proc/meminfo"))
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn on_linux_the_count_is_the_kernels_and_is_unknown_where_the_kernel_keeps_none() {
        let kept = || {
            let text = [
                "/sys/fs/cgroup/memory.events",
                "/sys/fs/cgroup/memory/memory.oom_control",
            ]
            .iter()
            .find_map(|file| std::fs::read_to_string(file).ok())?;
            let mut words = text.split_whitespace();
            words.find(|word| *word == "oom_kill")?;
            words.next()?.parse::<u64>().ok()
        };
        let before = kept();
        let count = KillCount::of_this_machine()
            .so_far(&CancellationToken::new())
            .await;
        if let (Some(before), Some(after)) = (before, kept()) {
            assert!(
                count.is_some_and(|count| (before..=after).contains(&count)),
                "{count:?} is not between the kernel's {before} and {after}"
            );
        } else {
            eprintln!(
                "no oom_kill count at the top of /sys/fs/cgroup: only 'unknown' is checked here"
            );
            assert_eq!(count, None, "a count the kernel does not keep is unknown");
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
