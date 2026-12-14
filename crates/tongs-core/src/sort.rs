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

pub fn by<T>(slice: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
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

pub(crate) fn ord<T: Ord>(slice: &mut [T]) {
    by(slice, Ord::cmp);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sorts_edge_cases_and_matches_std_sort() {
        let mut empty: Vec<i32> = Vec::new();
        ord(&mut empty);
        assert!(empty.is_empty(), "empty slice stays empty");

        let mut one = vec![42];
        ord(&mut one);
        assert_eq!(one, [42], "single element stays unchanged");

        let mut two = vec![9, 1];
        ord(&mut two);
        assert_eq!(two, [1, 9], "two elements swap into order");

        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        for len in [3, 7, 16, 63, 257] {
            let mut a: Vec<u64> = (0..len)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state % 37
                })
                .collect();
            let mut b = a.clone();
            ord(&mut a);
            b.sort_unstable();
            assert_eq!(a, b, "heapsort matches std sort for len={len}");
        }
    }
}
