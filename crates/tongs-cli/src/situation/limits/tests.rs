use tongs_core::units::Bytes;

use super::limits::Shown;
use super::*;

fn files(given: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<String> {
    move |asked| {
        given
            .iter()
            .find(|(name, _)| *name == asked)
            .map(|(_, text)| (*text).to_owned())
    }
}

fn said(given: &'static [(&'static str, &'static str)]) -> Option<String> {
    Limits::read_with(files(given)).clause()
}

const BOTH: &str = "a cgroup limits tongs and its commands to 2 CPUs and 4 GB of memory, whatever `nproc` or `free` say";

#[test]
fn a_cgroup_v2_quota_and_memory_limit_are_said_as_cpus_and_gigabytes() {
    assert_eq!(
        said(&[
            ("cpu.max", "200000 100000\n"),
            ("memory.max", "4294967296\n")
        ])
        .as_deref(),
        Some(BOTH)
    );
}

#[test]
fn a_cgroup_v1_quota_and_memory_limit_are_read_when_the_v2_files_are_absent() {
    assert_eq!(
        said(&[
            ("cpu/cpu.cfs_quota_us", "200000\n"),
            ("cpu/cpu.cfs_period_us", "100000\n"),
            ("memory/memory.limit_in_bytes", "4294967296\n"),
        ])
        .as_deref(),
        Some(BOTH)
    );
}

#[test]
fn with_one_limit_the_clause_says_only_that_one() {
    assert_eq!(
        said(&[("cpu.max", "100000 100000\n"), ("memory.max", "max\n")]).as_deref(),
        Some("a cgroup limits tongs and its commands to 1 CPU, whatever `nproc` says")
    );
    assert_eq!(
        said(&[("cpu.max", "max 100000\n"), ("memory.max", "536870912\n")]).as_deref(),
        Some("a cgroup limits tongs and its commands to 512 MB of memory, whatever `free` says")
    );
}

#[test]
fn no_limit_in_either_version_s_words_says_nothing() {
    assert_eq!(
        said(&[("cpu.max", "max 100000\n"), ("memory.max", "max\n")]),
        None
    );
    assert_eq!(
        said(&[
            ("cpu/cpu.cfs_quota_us", "-1\n"),
            ("cpu/cpu.cfs_period_us", "100000\n"),
            ("memory/memory.limit_in_bytes", "9223372036854771712\n"),
        ]),
        None
    );
}

#[test]
fn missing_files_and_text_that_is_no_number_are_not_known_and_say_nothing() {
    assert_eq!(said(&[]), None);
    for garbage in [
        "",
        "\n",
        "lots",
        "200000",
        "200000 0",
        "0 100000",
        "-5 100000",
        "2e5 1e5",
    ] {
        assert_eq!(
            Limits::read_with(|file| (file == "cpu.max").then(|| garbage.to_owned())),
            Limits::default(),
            "cpu.max {garbage:?}"
        );
    }
    for garbage in [
        "",
        "0",
        "-1",
        "4G",
        "4294967296 bytes",
        "18446744073709551616",
    ] {
        assert_eq!(
            Limits::read_with(|file| (file == "memory.max").then(|| garbage.to_owned())),
            Limits::default(),
            "memory.max {garbage:?}"
        );
    }
    assert_eq!(
        said(&[("cpu/cpu.cfs_quota_us", "200000\n")]),
        None,
        "a v1 quota with no period"
    );
}

#[test]
fn a_v2_file_that_cannot_be_parsed_is_not_answered_from_a_v1_file() {
    assert_eq!(
        said(&[
            ("cpu.max", "lots\n"),
            ("cpu/cpu.cfs_quota_us", "200000\n"),
            ("cpu/cpu.cfs_period_us", "100000\n"),
        ]),
        None
    );
}

#[test]
fn cpus_have_at_most_one_decimal_and_no_trailing_zero() {
    for (max, want) in [
        ("50000 100000", "0.5 CPUs"),
        ("100000 100000", "1 CPU"),
        ("150000 100000", "1.5 CPUs"),
        ("400000 100000", "4 CPUs"),
        ("125000 100000", "1.2 CPUs"),
        ("1 100000", "0.1 CPUs"),
        ("6400000 100000", "64 CPUs"),
        ("18446744073709551615 18446744073709551615", "1 CPU"),
    ] {
        let limits = Limits::read_with(|file| (file == "cpu.max").then(|| max.to_owned()));
        assert_eq!(
            limits.clause(),
            Some(format!(
                "a cgroup limits tongs and its commands to {want}, whatever `nproc` says"
            )),
            "cpu.max {max:?}"
        );
    }
}

#[test]
fn a_quota_too_large_to_count_in_tenths_is_not_known() {
    assert_eq!(said(&[("cpu.max", "18446744073709551615 1")]), None);
}

#[test]
fn memory_is_gigabytes_with_at_most_one_decimal_and_megabytes_under_one() {
    for (bytes, want) in [
        ("1", "1 MB"),
        ("104857600", "100 MB"),
        ("1073741823", "1023 MB"),
        ("1073741824", "1 GB"),
        ("1610612736", "1.5 GB"),
        ("2147483648", "2 GB"),
        ("8589934592", "8 GB"),
        ("238370684928", "222 GB"),
        ("1717986917", "1.5 GB"),
        ("1152921504606846975", "1073741823.9 GB"),
    ] {
        let limits = Limits::read_with(|file| (file == "memory.max").then(|| bytes.to_owned()));
        assert_eq!(
            limits.clause(),
            Some(format!(
                "a cgroup limits tongs and its commands to {want} of memory, whatever `free` says"
            )),
            "memory.max {bytes:?}"
        );
    }
    assert_eq!(
        said(&[("memory.max", "1152921504606846976")]),
        None,
        "2^60 bytes and more is how cgroup v1 writes no limit"
    );
}

const MACHINE: &[(&str, &str)] = &[
    (
        "/proc/self/status",
        "Name:\tcat\nCpus_allowed:\tffff\nCpus_allowed_list:\t0-3,8,10-12\n",
    ),
    (
        "/proc/meminfo",
        "MemTotal:       16777216 kB\nMemFree:        1048576 kB\n",
    ),
];

#[test]
fn the_machine_s_own_figures_are_the_allowed_cpus_and_the_total_memory() {
    assert_eq!(
        Shown::read_with(files(MACHINE)),
        Shown {
            cpus: Some(8),
            memory: Some(Bytes::new(16 << 30)),
        }
    );
    for status in [
        "",
        "Cpus_allowed_list:\t\n",
        "Cpus_allowed_list:\t3-0\n",
        "Cpus_allowed_list:\t0-18446744073709551615\n",
        "Cpus_allowed_list:\t0-3,\n",
    ] {
        assert_eq!(
            Shown::read_with(|file| (file == "/proc/self/status").then(|| status.to_owned())),
            Shown::default(),
            "status {status:?}"
        );
    }
    for meminfo in [
        "",
        "MemTotal: 16 MB\n",
        "MemTotal: kB\n",
        "MemTotal: 18446744073709551615 kB\n",
    ] {
        assert_eq!(
            Shown::read_with(|file| (file == "/proc/meminfo").then(|| meminfo.to_owned())),
            Shown::default(),
            "meminfo {meminfo:?}"
        );
    }
}

#[test]
fn a_limit_is_said_only_when_it_is_under_what_the_machine_shows() {
    let said = |cpu: &'static str, memory: &'static str, shown: Shown| {
        Limits::read_with(|file| match file {
            "cpu.max" => Some(cpu.to_owned()),
            "memory.max" => Some(memory.to_owned()),
            _ => None,
        })
        .below(shown)
        .clause()
    };
    let machine = Shown::read_with(files(MACHINE));
    assert_eq!(
        said("200000 100000", "4294967296", machine).as_deref(),
        Some(BOTH)
    );
    assert_eq!(
        said("790000 100000", "max", machine).as_deref(),
        Some("a cgroup limits tongs and its commands to 7.9 CPUs, whatever `nproc` says")
    );
    assert_eq!(
        said("800000 100000", "17179869184", machine),
        None,
        "as much as the machine has is no limit"
    );
    assert_eq!(said("6400000 100000", "68719476736", machine), None);
    assert_eq!(
        said("6400000 100000", "4294967296", machine).as_deref(),
        Some("a cgroup limits tongs and its commands to 4 GB of memory, whatever `free` says")
    );
    assert_eq!(
        said("200000 100000", "4294967296", Shown::default()),
        None,
        "a machine whose figures are not known gets no word"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn on_linux_the_machine_s_figures_are_read_from_the_kernel_s_own_files() {
    let shown = Shown::read_with(|file| std::fs::read_to_string(file).ok());
    let usable = u64::try_from(std::thread::available_parallelism().unwrap().get()).unwrap();
    assert!(
        shown.cpus.is_some_and(|cpus| cpus >= usable),
        "the allowed CPUs before a quota are no fewer than the ones after it: {shown:?}, {usable}"
    );
    assert!(
        shown
            .memory
            .is_some_and(|total| total > Bytes::new(1 << 26))
    );
}
