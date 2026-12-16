use std::path::Path;

const CGROUP: &str = "/sys/fs/cgroup";

// WHY: cgroup v1 writes "no limit" as 2^63 rounded down to a page, and no machine holds 2^60 bytes.
const NO_MEMORY_LIMIT_FROM: u64 = 1 << 60;

const MIB: u128 = 1 << 20;
const GIB: u128 = 1 << 30;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Limits {
    cpu_tenths: Option<u64>,
    memory_bytes: Option<u64>,
}

impl Limits {
    pub(crate) fn here() -> Self {
        if cfg!(target_os = "linux") {
            Self::read_with(|file| std::fs::read_to_string(Path::new(CGROUP).join(file)).ok())
        } else {
            Self::default()
        }
    }

    pub(crate) fn read_with(read: impl Fn(&str) -> Option<String>) -> Self {
        let cpu_tenths = match read("cpu.max") {
            Some(max) => {
                let mut fields = max.split_whitespace();
                tenths_of_a_cpu(fields.next(), fields.next())
            }
            None => tenths_of_a_cpu(
                read("cpu/cpu.cfs_quota_us").as_deref(),
                read("cpu/cpu.cfs_period_us").as_deref(),
            ),
        };
        let memory_bytes = read("memory.max")
            .or_else(|| read("memory/memory.limit_in_bytes"))
            .and_then(|bytes| bytes.trim().parse::<u64>().ok())
            .filter(|bytes| (1..NO_MEMORY_LIMIT_FROM).contains(bytes));
        Self {
            cpu_tenths,
            memory_bytes,
        }
    }

    pub(crate) fn clause(self) -> Option<String> {
        let cpus = self.cpu_tenths.map(cpus_said);
        let memory = self.memory_bytes.map(memory_said);
        // PIN(2026-12-17): the words of the limit clause. In a container allowed 1 to 4 CPUs and 2 to 8 GB on a host of
        // 64 cores and 222 GB, `nproc` and `free -m` showed the host's figures and the model sized its work for them:
        // one run started 64 threads and met the shell's time limit after 590 s, another was killed for memory three
        // times [m: trial journals, tongs fb595149, Qwen4-35B-A3B, Terminal-Bench 2.1, 2026-12-16].
        match (cpus, memory) {
            (Some(cpus), Some(memory)) => Some(format!(
                "a cgroup limits tongs and its commands to {cpus} and {memory} of memory, whatever `nproc` or `free` say"
            )),
            (Some(cpus), None) => Some(format!(
                "a cgroup limits tongs and its commands to {cpus}, whatever `nproc` says"
            )),
            (None, Some(memory)) => Some(format!(
                "a cgroup limits tongs and its commands to {memory} of memory, whatever `free` says"
            )),
            (None, None) => None,
        }
    }
}

fn tenths_of_a_cpu(quota: Option<&str>, period: Option<&str>) -> Option<u64> {
    let quota = quota?.trim().parse::<u64>().ok().filter(|&us| us > 0)?;
    let period = period?.trim().parse::<u64>().ok().filter(|&us| us > 0)?;
    let tenths = (u128::from(quota) * 10 + u128::from(period) / 2) / u128::from(period);
    u64::try_from(tenths.max(1)).ok()
}

fn one_decimal(tenths: u128) -> String {
    match (tenths / 10, tenths % 10) {
        (whole, 0) => whole.to_string(),
        (whole, tenth) => format!("{whole}.{tenth}"),
    }
}

fn cpus_said(tenths: u64) -> String {
    if tenths == 10 {
        "1 CPU".to_owned()
    } else {
        format!("{} CPUs", one_decimal(u128::from(tenths)))
    }
}

fn memory_said(bytes: u64) -> String {
    let bytes = u128::from(bytes);
    let mib = (bytes + MIB / 2) / MIB;
    if mib < 1024 {
        format!("{} MB", mib.max(1))
    } else {
        format!("{} GB", one_decimal((bytes * 10 + GIB / 2) / GIB))
    }
}

#[cfg(test)]
mod tests;
