//! Compact, type-erased in-place heapsort (`O(n log n)` worst-case, `O(1)` space) for `tongs-tui`.

use std::cmp::Ordering;

enum Step {
    Less(usize, usize),
    Swap(usize, usize),
}

#[inline(never)]
fn heapsort_steps(len: usize, step: &mut dyn FnMut(Step) -> bool) {
    if len < 2 {
        return;
    }
    let mut start = len / 2;
    while start > 0 {
        start -= 1;
        sift_down(start, len, step);
    }
    let mut end = len;
    while end > 1 {
        end -= 1;
        step(Step::Swap(0, end));
        sift_down(0, end, step);
    }
}

fn sift_down(mut root: usize, end: usize, step: &mut dyn FnMut(Step) -> bool) {
    loop {
        let Some(child) = root.checked_mul(2).and_then(|n| n.checked_add(1)) else {
            break;
        };
        if child >= end {
            break;
        }
        let mut largest = root;
        if step(Step::Less(largest, child)) {
            largest = child;
        }
        if let Some(right) = child.checked_add(1)
            && right < end
            && step(Step::Less(largest, right))
        {
            largest = right;
        }
        if largest == root {
            break;
        }
        step(Step::Swap(root, largest));
        root = largest;
    }
}

/// Sorts `slice` in place using `cmp` (`O(n log n)` worst-case, unstable).
pub(crate) fn by<T>(slice: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    let len = slice.len();
    heapsort_steps(len, &mut |step| match step {
        Step::Less(a, b) => match (slice.get(a), slice.get(b)) {
            (Some(x), Some(y)) => cmp(x, y) == Ordering::Less,
            _ => false,
        },
        Step::Swap(a, b) => {
            slice.swap(a, b);
            false
        }
    });
}

/// Sorts `slice` in place by its [`Ord`] ordering (`O(n log n)` worst-case, unstable).
pub(crate) fn ord<T: Ord>(slice: &mut [T]) {
    by(slice, Ord::cmp);
}
