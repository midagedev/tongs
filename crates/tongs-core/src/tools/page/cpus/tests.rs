use super::{Cpu, Cpus, pick, pool};

/// CPUs of the numbers given, each a core of its own, of one speed, in one domain.
fn alike(ids: impl IntoIterator<Item = usize>) -> Vec<Cpu> {
    ids.into_iter()
        .map(|id| Cpu {
            id,
            speed: 0,
            first_thread: true,
        })
        .collect()
}

/// The CPUs of one 20-CPU machine with two domains: in each, five slow cores and five fast ones (3.9 GHz against 2.8).
fn two_clusters() -> Vec<Cpu> {
    (0..20)
        .map(|id| Cpu {
            id,
            speed: if (5..10).contains(&id) || id >= 15 {
                3_900_000
            } else {
                2_808_000
            },
            first_thread: true,
        })
        .collect()
}

#[test]
fn a_row_of_cpus_starts_where_the_look_says_and_wraps_at_the_end_of_the_list() {
    let allowed = [0, 1, 2, 3, 4, 5, 6, 7];
    assert_eq!(pick(&allowed, 4, 0), [0, 1, 2, 3]);
    assert_eq!(pick(&allowed, 4, 2), [2, 3, 4, 5]);
    assert_eq!(
        pick(&allowed, 4, 6),
        [6, 7, 0, 1],
        "past the end: from the start"
    );
    assert_eq!(
        pick(&allowed, 4, 8),
        [0, 1, 2, 3],
        "a start past the list wraps"
    );
}

#[test]
fn the_cpus_are_the_ones_the_process_may_use_not_the_first_numbers() {
    // A process held by its parent to CPUs 4 to 9 and 12: the row is of those.
    let allowed = [4, 5, 6, 7, 8, 9, 12];
    assert_eq!(pick(&allowed, 3, 0), [4, 5, 6]);
    assert_eq!(pick(&allowed, 3, 5), [9, 12, 4]);
}

#[test]
fn a_process_with_no_more_cpus_than_the_limit_keeps_them_all() {
    assert_eq!(pick(&[2, 3], 4, 1), [2, 3]);
    assert_eq!(
        pick(&[2, 3, 4, 5], 4, 1),
        [2, 3, 4, 5],
        "equal is all of them"
    );
    assert_eq!(pick(&[], 4, 1), Vec::<usize>::new());
}

#[test]
fn what_the_browser_was_held_to_is_said_in_words() {
    assert_eq!(Cpus::Held { on: 4, of: 20 }.to_string(), "held to 4 of 20");
    assert_eq!(Cpus::Free.to_string(), "not held");
    assert_eq!(
        Cpus::Refused.to_string(),
        "not held: the system refused the call"
    );
}

#[test]
fn the_cpus_of_a_machine_that_are_alike_are_all_in_the_pool() {
    assert_eq!(pool(&alike(0..6), 4), [0, 1, 2, 3, 4, 5]);
}

#[test]
fn the_fast_cores_make_the_pool_and_their_small_differences_do_not_split_it() {
    // [m: the build machine] CPUs 5 to 9 and 15 to 19 are its fast cores (3.9 GHz, cpu_capacity 997 to 1024), the others
    // slow (2.8 GHz, 718 to 731).
    let cpus = two_clusters();
    assert_eq!(pool(&cpus, 4), [5, 6, 7, 8, 9, 15, 16, 17, 18, 19]);
    assert_eq!(pool(&cpus, 10), [5, 6, 7, 8, 9, 15, 16, 17, 18, 19]);
    assert_eq!(
        pool(&cpus, 11),
        [0, 5, 6, 7, 8, 9, 15, 16, 17, 18, 19],
        "more than the fast cores: the fastest of the slow ones make it up"
    );
    // The same machine as the system measures it: capacities that differ a little among the fast cores.
    let measured: Vec<Cpu> = (0..20)
        .map(|id| Cpu {
            id,
            speed: match id {
                5..=9 => 997,
                15..=19 => 1000 + u64::try_from(id).unwrap_or(0),
                _ => 718,
            },
            first_thread: true,
        })
        .collect();
    assert_eq!(pool(&measured, 4), [5, 6, 7, 8, 9, 15, 16, 17, 18, 19]);
}

#[test]
fn a_core_counts_once_the_second_thread_of_it_only_when_there_are_not_cores_enough() {
    // Four cores of two threads: threads 0 to 3 are first threads, 4 to 7 their siblings.
    let cpus: Vec<Cpu> = (0..8)
        .map(|id| Cpu {
            id,
            speed: 0,
            first_thread: id < 4,
        })
        .collect();
    assert_eq!(pool(&cpus, 4), [0, 1, 2, 3], "four CPUs are four cores");
    assert_eq!(pool(&cpus, 2), [0, 1, 2, 3]);
    assert_eq!(
        pool(&cpus, 6),
        (0..8).collect::<Vec<_>>(),
        "past the cores: the siblings make it up"
    );
}

#[test]
fn nothing_to_choose_from_is_an_empty_pool() {
    assert!(pool(&[], 4).is_empty());
}
