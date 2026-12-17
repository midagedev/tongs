use crate::units::Bytes;

pub const ROOT: &str = "/sys/fs/cgroup";

pub const MEMINFO: &str = "/proc/meminfo";

// WHY: cgroup v1 writes "no limit" as 2^63 rounded down to a page, and no machine holds 2^60 bytes.
const NO_LIMIT_FROM: u64 = 1 << 60;

pub fn memory_limit(read: impl Fn(&str) -> Option<String>) -> Option<Bytes> {
    read("memory.max")
        .or_else(|| read("memory/memory.limit_in_bytes"))?
        .trim()
        .parse()
        .ok()
        .filter(|bytes| (1..NO_LIMIT_FROM).contains(bytes))
        .map(Bytes::new)
}

// WHY: the kernel writes `kB` here and means 1024 bytes.
pub fn machine_memory(read: impl Fn(&str) -> Option<String>) -> Option<Bytes> {
    let meminfo = read(MEMINFO)?;
    let total = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?;
    let kib: u64 = total.trim().strip_suffix("kB")?.trim().parse().ok()?;
    kib.checked_mul(1024).map(Bytes::new)
}

// WHY: a limit at or over the machine's memory is none a command can meet, and then `free` is right. A machine whose
// memory is not known gets no word either.
#[must_use]
pub fn under_the_machine(limit: Option<Bytes>, machine: Option<Bytes>) -> Option<Bytes> {
    limit.filter(|limit| machine.is_some_and(|machine| *limit < machine))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_is_read_from_either_version_of_cgroups_and_no_limit_is_none() {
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
            ("memory.max", "1152921504606846976\n", None),
            (
                "memory/memory.limit_in_bytes",
                "9223372036854771712\n",
                None,
            ),
        ] {
            assert_eq!(
                memory_limit(|asked| (asked == file).then(|| text.to_owned())),
                want.map(Bytes::new),
                "{file} {text:?}"
            );
        }
        assert_eq!(
            memory_limit(|file| Some(
                if file == "memory.max" { "lots" } else { "4096" }.to_owned()
            )),
            None,
            "a v2 file that cannot be parsed is not answered from a v1 file"
        );
    }

    #[test]
    fn the_machines_memory_is_the_mem_total_line() {
        let read = |text: &'static str| {
            machine_memory(move |file| (file == "/proc/meminfo").then(|| text.to_owned()))
        };
        assert_eq!(
            read("MemTotal:       16777216 kB\nMemFree:  1 kB\n"),
            Some(Bytes::new(16 << 30))
        );
        for text in [
            "",
            "MemTotal: lots kB\n",
            "MemTotal: 16 MB\n",
            "MemTotal: 18446744073709551615 kB\n",
        ] {
            assert_eq!(read(text), None, "{text:?}");
        }
    }

    #[test]
    fn a_limit_counts_only_under_a_machines_memory_that_is_known() {
        let bytes = |count| Some(Bytes::new(count));
        assert_eq!(under_the_machine(bytes(7), bytes(8)), bytes(7));
        assert_eq!(under_the_machine(bytes(8), bytes(8)), None);
        assert_eq!(under_the_machine(bytes(7), None), None);
        assert_eq!(under_the_machine(None, bytes(8)), None);
    }
}
