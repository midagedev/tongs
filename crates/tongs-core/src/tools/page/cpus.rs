//! How many CPUs the browser runs on. A browser with no GPU draws every WebGL frame in software (`SwiftShader`), inside its
//! GPU process, with one worker thread for each CPU it can see. The workers spin while the frame's serial work is under
//! way, so on a many-CPU machine a look costs several times the CPU time of the same look on a few CPUs, for the same
//! frames and the same findings. The browser is started on a few of the CPUs this process may use, chosen by the thread
//! that starts it (a child keeps the CPU set of the thread that made it, across `exec`), so no helper it starts is left
//! out and no program has to be on the machine.

use std::fmt;

/// How many CPUs the browser is started on, when the process may use more.
// PIN(2026-12-13): [m: one 20-CPU aarch64 machine without a GPU (software rendering), Chrome 160's headless shell, three
// saved Three.js pages, 3 looks each, the same look on 1 to 20 CPUs] the CPU time of a look fell from 74, 82 and 187
// CPU-s on 20 CPUs to 24, 26 and 50 on 4, with the same findings, the same title and text, and the window's frames within
// one; on 2 and 3 CPUs the heaviest page's picture did not come in its 8 s (0 of 3 each), on 4 it did (3 of 3), so the
// verdict changes below 4. Above 4 the frames did not rise (5, 4 and 1 at 4 CPUs; 6, 3 and 1 on 20) and the CPU time did.
pub(crate) const BROWSER_CPUS: usize = 4;

/// What the browser was held to, as the look found out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cpus {
    /// Not held: the process may use no more CPUs than the limit, or the system has no call for it here.
    Free,
    /// Started on `on` of the `of` CPUs this process may use.
    Held {
        /// The CPUs the browser may run on.
        on: u32,
        /// The CPUs this process may run on.
        of: u32,
    },
    /// The system refused the call: the browser ran on every CPU the process may use.
    Refused,
}

impl fmt::Display for Cpus {
    /// The words a report says it in.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Free => f.write_str("not held"),
            Self::Held { on, of } => write!(f, "held to {on} of {of}"),
            Self::Refused => f.write_str("not held: the system refused the call"),
        }
    }
}

/// One CPU the process may use, as the system describes it.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Cpu {
    /// Its number.
    pub(super) id: usize,
    /// Its speed: its top frequency in kHz, else the `cpu_capacity` the system gives it (ARM); 0 when the system says
    /// neither, which is every CPU of a machine whose CPUs are alike.
    pub(super) speed: u64,
    /// Whether it is the first thread of its core: two threads of one core are not two CPUs.
    pub(super) first_thread: bool,
}

/// The share of the fastest CPU's speed, in percent, a CPU needs to be as fast as it for a row of the browser's.
// PIN(2026-12-13): [m: one 20-CPU aarch64 machine, 10 cores at 3.9 GHz (`cpu_capacity` 997 to 1024) and 10 at 2.8 GHz
// (718 to 731), another job running on it] a one-thread loop ran at 52.8 million steps in 2 s on a fast core and 26.9 on a
// slow one, so a slow core is half a fast one; the fast cores differ among themselves by a few percent (a part's preferred
// cores), so the class is the CPUs within 15 % of the fastest, not the ones equal to it.
#[cfg(any(target_os = "linux", test))]
const AS_FAST_PERCENT: u64 = 85;

/// The CPUs a row is taken from: the cores (a core's first thread; all the CPUs where the cores are fewer than `count`)
/// that are as fast as the fastest, or, where those are fewer than `count`, the `count` fastest. Numbers, in order.
#[cfg(any(target_os = "linux", test))]
pub(super) fn pool(cpus: &[Cpu], count: usize) -> Vec<usize> {
    let count = count.max(1);
    let firsts: Vec<&Cpu> = cpus.iter().filter(|cpu| cpu.first_thread).collect();
    let mut cores: Vec<&Cpu> = if firsts.len() >= count {
        firsts
    } else {
        cpus.iter().collect()
    };
    crate::sort::by(&mut cores, |a, b| {
        (std::cmp::Reverse(a.speed), a.id).cmp(&(std::cmp::Reverse(b.speed), b.id))
    });
    let top = cores.first().map_or(0, |cpu| cpu.speed);
    let fast = cores
        .iter()
        .take_while(|cpu| cpu.speed.saturating_mul(100) >= top.saturating_mul(AS_FAST_PERCENT))
        .count();
    let mut ids: Vec<usize> = cores
        .iter()
        .take(fast.max(count))
        .map(|cpu| cpu.id)
        .collect();
    crate::sort::ord(&mut ids);
    ids
}

/// `count` of the CPUs in `pool`, in a row from the one at `start` (wrapping at the end of the list), or all of them when
/// there are no more than `count`. The start moves from look to look, so the looks of two sessions on one machine are not
/// all on the same CPUs.
#[cfg(any(target_os = "linux", test))]
pub(super) fn pick(pool: &[usize], count: usize, start: usize) -> Vec<usize> {
    if pool.len() <= count {
        return pool.to_vec();
    }
    pool.iter()
        .cycle()
        .skip(start % pool.len())
        .take(count)
        .copied()
        .collect()
}

/// The first number of a CPU list as the system writes it (`0-9`, `10,12`, `7`).
#[cfg(target_os = "linux")]
fn first_of(list: &str) -> Option<usize> {
    list.trim()
        .split([',', '-'])
        .next()
        .and_then(|first| first.parse().ok())
}

/// What the system says of `cpu`: its speed and whether it is its core's first thread.
#[cfg(target_os = "linux")]
fn describe(cpu: usize) -> Cpu {
    let read = |file: &str| {
        // R4 reason: a machine whose CPUs are alike says none of these (no `cpu_capacity` on x86, no sibling list in some
        // containers); a file that is not there is a CPU like the rest, and the hold is the same.
        std::fs::read_to_string(format!("/sys/devices/system/cpu/cpu{cpu}/{file}")).ok()
    };
    let number = |text: String| text.trim().parse::<u64>().ok();
    let speed = read("cpufreq/cpuinfo_max_freq")
        .and_then(number)
        .or_else(|| read("cpu_capacity").and_then(number))
        .unwrap_or(0);
    let first_thread = read("topology/thread_siblings_list")
        .and_then(|list| first_of(&list))
        .is_none_or(|first| first == cpu);
    Cpu {
        id: cpu,
        speed,
        first_thread,
    }
}

/// Holds the calling thread, and so every process it starts, to `count` of the CPUs it may run on: the fastest cores, one
/// thread of each, a row of them from the one `start` picks. Called on the thread that starts the browser.
#[cfg(target_os = "linux")]
pub(super) fn hold_this_thread(count: usize, start: usize) -> Cpus {
    use nix::sched::{CpuSet, sched_getaffinity, sched_setaffinity};
    use nix::unistd::Pid;
    // A limit of none would hold the browser to no CPU: at least one.
    let count = count.max(1);
    let me = Pid::from_raw(0);
    let Ok(mask) = sched_getaffinity(me) else {
        return Cpus::Refused;
    };
    let allowed: Vec<Cpu> = (0..CpuSet::count())
        .filter(|cpu| mask.is_set(*cpu).is_ok_and(|is| is))
        .map(describe)
        .collect();
    if allowed.len() <= count {
        return Cpus::Free;
    }
    let mut set = CpuSet::new();
    let row = pick(&pool(&allowed, count), count, start);
    if row.is_empty() {
        return Cpus::Refused;
    }
    for cpu in row {
        if set.set(cpu).is_err() {
            return Cpus::Refused;
        }
    }
    match sched_setaffinity(me, &set) {
        Ok(()) => Cpus::Held {
            on: u32::try_from(count).unwrap_or(u32::MAX),
            of: u32::try_from(allowed.len()).unwrap_or(u32::MAX),
        },
        Err(_) => Cpus::Refused,
    }
}

#[cfg(test)]
mod tests;
