use std::collections::HashMap;

const MAX_MYERS_HALF_D: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineOp {
    Equal(usize, usize),
    Delete(usize),
    Insert(usize),
}

enum MiddleStep {
    Forward {
        prev_x: usize,
        prev_y: usize,
        x0: usize,
        y0: usize,
        x: usize,
        y: usize,
    },
    Reverse {
        x: usize,
        y: usize,
        x_end: usize,
        y_end: usize,
        next_x: usize,
        next_y: usize,
    },
}

// The two search fronts can close a gap of at most two edits per depth.
fn can_search(old: &[&str], new: &[&str]) -> bool {
    !old.is_empty() && !new.is_empty() && old.len().abs_diff(new.len()) <= 2 * MAX_MYERS_HALF_D
}

const INSERTED: usize = usize::MAX;
const REMOVED: usize = usize::MAX - 1;

/// If the shared lines form the same sequence on each side, every shortest
/// edit script must match all of them, including every repeated occurrence.
/// Tagging old-only lines leaves cross-side equality unchanged on fallback.
fn aligned_pairs(a: &mut [usize], b: &[usize], distinct: usize) -> Option<usize> {
    let mut present = vec![false; distinct];
    for &id in b {
        if id != INSERTED {
            present[id] = true;
        }
    }
    let mut common = b.iter().copied().filter(|&id| id != INSERTED);
    let mut pairs = 0;
    for id in a {
        if !present[*id] {
            *id = REMOVED;
        } else if common.next() == Some(*id) {
            pairs += 1;
        } else {
            return None;
        }
    }
    common.next().is_none().then_some(pairs)
}

struct SearchInput {
    old: Vec<usize>,
    new: Vec<usize>,
    aligned: Option<usize>,
}

/// Return None when all lines can be emitted as removals followed by additions.
/// The edit limit applies even when matching every shared line is possible.
fn search_input(old: &[&str], new: &[&str]) -> Option<SearchInput> {
    if !can_search(old, new) {
        return None;
    }
    let mut ids = HashMap::with_capacity(old.len());
    let mut a: Vec<_> = old
        .iter()
        .map(|&line| {
            let next = ids.len();
            *ids.entry(line).or_insert(next)
        })
        .collect();
    let mut shared = 0;
    let b: Vec<_> = new
        .iter()
        .map(|&line| match ids.get(line) {
            Some(&id) => {
                shared += 1;
                id
            }
            None => INSERTED,
        })
        .collect();
    // At most this many pairs can align, even if we ignore their order.
    let pairs = old.len().min(shared);
    if pairs == 0 || old.len() + new.len() - 2 * pairs > 2 * MAX_MYERS_HALF_D {
        return None;
    }
    let aligned = if shared >= a.len() {
        // An alignment would consume all old lines, so no tags are needed.
        a.iter()
            .copied()
            .eq(b.iter().copied().filter(|&id| id != INSERTED))
            .then_some(shared)
    } else {
        aligned_pairs(&mut a, &b, ids.len())
    };
    Some(SearchInput {
        old: a,
        new: b,
        aligned,
    })
}

fn matching_ends(old: &[&str], new: &[&str]) -> (usize, usize) {
    let mut prefix = 0;
    while prefix < old.len() && prefix < new.len() && old[prefix] == new[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < old.len() - prefix
        && suffix < new.len() - prefix
        && old[old.len() - 1 - suffix] == new[new.len() - 1 - suffix]
    {
        suffix += 1;
    }

    (prefix, suffix)
}

pub(crate) fn diff_line_ops(old: &[&str], new: &[&str]) -> Vec<LineOp> {
    let (prefix, suffix) = matching_ends(old, new);
    let old_mid = &old[prefix..old.len() - suffix];
    let new_mid = &new[prefix..new.len() - suffix];
    let input = search_input(old_mid, new_mid);
    let paired = input.as_ref().and_then(|input| input.aligned).unwrap_or(0);
    let mut ops = Vec::with_capacity(old.len() + new_mid.len() - paired);
    for i in 0..prefix {
        ops.push(LineOp::Equal(i, i));
    }

    match input {
        None => {
            ops.extend((prefix..old.len() - suffix).map(LineOp::Delete));
            ops.extend((prefix..new.len() - suffix).map(LineOp::Insert));
        }
        Some(input) if input.aligned.is_some() => {
            push_aligned(&mut ops, &input.old, &input.new, prefix);
        }
        Some(input) => {
            myers_rec(
                &input.old,
                &input.new,
                prefix,
                prefix,
                &mut Vec::new(),
                &mut Vec::new(),
                &mut ops,
            );
            normalize_line_ops(&mut ops[prefix..]);
        }
    }

    let old_suf = old.len() - suffix;
    let new_suf = new.len() - suffix;
    for k in 0..suffix {
        ops.push(LineOp::Equal(old_suf + k, new_suf + k));
    }
    ops
}

/// Emit removals before additions within each changed block, as in normalize_line_ops.
fn push_aligned(ops: &mut Vec<LineOp>, a: &[usize], b: &[usize], prefix: usize) {
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if a.get(i) == Some(&REMOVED) {
            ops.push(LineOp::Delete(prefix + i));
            i += 1;
        } else if b.get(j) == Some(&INSERTED) {
            ops.push(LineOp::Insert(prefix + j));
            j += 1;
        } else {
            ops.push(LineOp::Equal(prefix + i, prefix + j));
            i += 1;
            j += 1;
        }
    }
}

fn myers_rec(
    a: &[usize],
    b: &[usize],
    a_off: usize,
    b_off: usize,
    vf: &mut Vec<isize>,
    vb: &mut Vec<isize>,
    ops: &mut Vec<LineOp>,
) {
    let mut prefix = 0;
    while prefix < a.len() && prefix < b.len() && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < a.len() - prefix
        && suffix < b.len() - prefix
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }
    for i in 0..prefix {
        ops.push(LineOp::Equal(a_off + i, b_off + i));
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let a_mid_off = a_off + prefix;
    let b_mid_off = b_off + prefix;

    if a_mid.is_empty() {
        for j in 0..b_mid.len() {
            ops.push(LineOp::Insert(b_mid_off + j));
        }
    } else if b_mid.is_empty() {
        for i in 0..a_mid.len() {
            ops.push(LineOp::Delete(a_mid_off + i));
        }
    } else if let Some((_, step)) = find_middle_snake(a_mid, b_mid, MAX_MYERS_HALF_D, vf, vb) {
        match step {
            MiddleStep::Forward {
                prev_x,
                prev_y,
                x0,
                y0,
                x,
                y,
            } => {
                myers_rec(
                    &a_mid[..prev_x],
                    &b_mid[..prev_y],
                    a_mid_off,
                    b_mid_off,
                    vf,
                    vb,
                    ops,
                );
                if x0 > prev_x {
                    ops.push(LineOp::Delete(a_mid_off + prev_x));
                } else {
                    ops.push(LineOp::Insert(b_mid_off + prev_y));
                }
                for k in 0..(x - x0) {
                    ops.push(LineOp::Equal(a_mid_off + x0 + k, b_mid_off + y0 + k));
                }
                myers_rec(
                    &a_mid[x..],
                    &b_mid[y..],
                    a_mid_off + x,
                    b_mid_off + y,
                    vf,
                    vb,
                    ops,
                );
            }
            MiddleStep::Reverse {
                x,
                y,
                x_end,
                y_end,
                next_x,
                next_y,
            } => {
                myers_rec(&a_mid[..x], &b_mid[..y], a_mid_off, b_mid_off, vf, vb, ops);
                for k in 0..(x_end - x) {
                    ops.push(LineOp::Equal(a_mid_off + x + k, b_mid_off + y + k));
                }
                if next_x > x_end {
                    ops.push(LineOp::Delete(a_mid_off + x_end));
                } else {
                    ops.push(LineOp::Insert(b_mid_off + y_end));
                }
                myers_rec(
                    &a_mid[next_x..],
                    &b_mid[next_y..],
                    a_mid_off + next_x,
                    b_mid_off + next_y,
                    vf,
                    vb,
                    ops,
                );
            }
        }
    } else {
        for i in 0..a_mid.len() {
            ops.push(LineOp::Delete(a_mid_off + i));
        }
        for j in 0..b_mid.len() {
            ops.push(LineOp::Insert(b_mid_off + j));
        }
    }

    let a_suf = a_off + a.len() - suffix;
    let b_suf = b_off + b.len() - suffix;
    for k in 0..suffix {
        ops.push(LineOp::Equal(a_suf + k, b_suf + k));
    }
}

#[cfg(test)]
thread_local! {
    static SEARCH_DEPTHS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Returns the edit distance and middle step of the linear-space Myers search.
/// Caller trims common prefix/suffix, so `a[0] != b[0]`
/// and `a[n - 1] != b[m - 1]`. Every stored diagonal coordinate stays within `[0..=n] x [0..=m]`.
fn find_middle_snake<T: Eq>(
    a: &[T],
    b: &[T],
    limit: usize,
    vf: &mut Vec<isize>,
    vb: &mut Vec<isize>,
) -> Option<(usize, MiddleStep)> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let delta = n - m;
    let odd = (delta & 1) != 0;
    let max_d = a.len().saturating_add(b.len()).div_ceil(2).min(limit) as isize;
    let off = max_d + 1;
    let needed = (2 * max_d + 3) as usize;
    if vf.len() < needed {
        vf.resize(needed, -1);
    }
    if vb.len() < needed {
        vb.resize(needed, n + 1);
    }

    vf[off as usize] = 0;
    vb[off as usize] = n;

    for d in 1..=max_d {
        #[cfg(test)]
        SEARCH_DEPTHS.set(SEARCH_DEPTHS.get() + 1);
        let mut k = -d;
        while k <= d {
            let down = (k < d)
                .then(|| vf[(k + 1 + off) as usize])
                .filter(|&px| px >= 0 && px - k <= m);
            let right = (k > -d)
                .then(|| vf[(k - 1 + off) as usize])
                .filter(|&px| px >= 0 && px < n);
            let (prev_x, x0) = match (right, down) {
                (Some(rx), Some(dx)) => {
                    if rx + 1 >= dx {
                        (rx, rx + 1)
                    } else {
                        (dx, dx)
                    }
                }
                (Some(rx), None) => (rx, rx + 1),
                (None, Some(dx)) => (dx, dx),
                (None, None) => {
                    vf[(k + off) as usize] = -1;
                    k += 2;
                    continue;
                }
            };
            let y0 = x0 - k;
            let prev_y = if x0 == prev_x { y0 - 1 } else { y0 };
            let mut x = x0;
            let mut y = y0;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            vf[(k + off) as usize] = x;

            if odd {
                let c = k - delta;
                if c >= -(d - 1) && c <= d - 1 {
                    let xr = vb[(c + off) as usize];
                    if xr <= n && x >= xr {
                        return Some((
                            2 * d as usize - 1,
                            MiddleStep::Forward {
                                prev_x: prev_x as usize,
                                prev_y: prev_y as usize,
                                x0: x0 as usize,
                                y0: y0 as usize,
                                x: x as usize,
                                y: y as usize,
                            },
                        ));
                    }
                }
            }
            k += 2;
        }

        let mut c = -d;
        while c <= d {
            let k = delta + c;
            let left = (c < d)
                .then(|| vb[(c + 1 + off) as usize])
                .filter(|&nx| nx <= n && nx > 0);
            let up = (c > -d)
                .then(|| vb[(c - 1 + off) as usize])
                .filter(|&nx| nx <= n && nx - k >= 0);
            let (next_x, x_end) = match (left, up) {
                (Some(lx), Some(ux)) => {
                    if lx - 1 <= ux {
                        (lx, lx - 1)
                    } else {
                        (ux, ux)
                    }
                }
                (Some(lx), None) => (lx, lx - 1),
                (None, Some(ux)) => (ux, ux),
                (None, None) => {
                    vb[(c + off) as usize] = n + 1;
                    c += 2;
                    continue;
                }
            };
            let y_end = x_end - k;
            let next_y = if x_end == next_x { y_end + 1 } else { y_end };
            let mut x = x_end;
            let mut y = y_end;
            while x > 0 && y > 0 && a[(x - 1) as usize] == b[(y - 1) as usize] {
                x -= 1;
                y -= 1;
            }
            vb[(c + off) as usize] = x;

            if !odd && k >= -d && k <= d {
                let xf = vf[(k + off) as usize];
                if xf >= 0 && xf >= x {
                    return Some((
                        2 * d as usize,
                        MiddleStep::Reverse {
                            x: x as usize,
                            y: y as usize,
                            x_end: x_end as usize,
                            y_end: y_end as usize,
                            next_x: next_x as usize,
                            next_y: next_y as usize,
                        },
                    ));
                }
            }
            c += 2;
        }
    }
    None
}

/// Keeps removals before additions inside each contiguous edit block, matching `diff -u`.
fn normalize_line_ops(ops: &mut [LineOp]) {
    let mut i = 0;
    while i < ops.len() {
        if matches!(ops[i], LineOp::Equal(_, _)) {
            i += 1;
            continue;
        }
        let start = i;
        while i < ops.len() && !matches!(ops[i], LineOp::Equal(_, _)) {
            i += 1;
        }
        ops[start..i].sort_by_key(|op| match op {
            LineOp::Delete(_) => 0u8,
            LineOp::Insert(_) => 1u8,
            LineOp::Equal(_, _) => 2u8,
        });
    }
}

/// Skip matching blocks only up to line boundaries. Remaining partial lines
/// and differences in line endings still go through the normal line comparison.
fn changed_text<'a>(old: &'a str, new: &'a str) -> (&'a str, &'a str) {
    const BLOCK: usize = 64;
    let prefix = old
        .as_bytes()
        .as_chunks::<BLOCK>()
        .0
        .iter()
        .zip(new.as_bytes().as_chunks::<BLOCK>().0)
        .take_while(|(a, b)| a == b)
        .count()
        * BLOCK;
    let start = old.as_bytes()[..prefix]
        .iter()
        .rposition(|&c| c == b'\n')
        .map_or(0, |i| i + 1);
    let (old, new) = (&old[start..], &new[start..]);
    let suffix = old
        .as_bytes()
        .as_rchunks::<BLOCK>()
        .1
        .iter()
        .rev()
        .zip(new.as_bytes().as_rchunks::<BLOCK>().1.iter().rev())
        .take_while(|(a, b)| a == b)
        .count()
        * BLOCK;
    let end = old.as_bytes()[old.len() - suffix..]
        .iter()
        .position(|&c| c == b'\n')
        .map_or(0, |i| suffix - i - 1);
    (&old[..old.len() - end], &new[..new.len() - end])
}

/// Counts additions and deletions between two versions of a file.
pub(crate) fn unified_diff_stats(old: &str, new: &str) -> (usize, usize) {
    if old == new {
        return (0, 0);
    }
    fn split(text: &str) -> Vec<&str> {
        let count = text.as_bytes().iter().filter(|&&b| b == b'\n').count()
            + usize::from(!text.is_empty() && !text.ends_with('\n'));
        let mut lines = Vec::with_capacity(count);
        lines.extend(text.lines());
        lines
    }
    let (old, new) = changed_text(old, new);
    let old = split(old);
    let new = split(new);
    let (prefix, suffix) = matching_ends(&old, &new);
    let old = &old[prefix..old.len() - suffix];
    let new = &new[prefix..new.len() - suffix];
    let fallback = (new.len(), old.len());
    if !can_search(old, new) {
        return fallback;
    }
    let (mut vf, mut vb) = (Vec::new(), Vec::new());
    // An aligned pair uses two lines and contributes zero edits.
    let count = |(edits, _)| (old.len() + new.len() - edits) / 2;
    // Avoid interning sparse edits of up to eight lines.
    let pairs = find_middle_snake(old, new, 4, &mut vf, &mut vb)
        .map(count)
        .or_else(|| {
            let input = search_input(old, new)?;
            input.aligned.or_else(|| {
                find_middle_snake(&input.old, &input.new, MAX_MYERS_HALF_D, &mut vf, &mut vb)
                    .map(count)
            })
        })
        .unwrap_or(0);
    (new.len() - pairs, old.len() - pairs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_skip_the_full_search() {
        let n = 1_200;
        let mut old = vec!["before"; n];
        let mut new = vec!["after"; n];
        for shared in [false, true] {
            if shared {
                old[n / 2] = "same";
                new[n / 2] = "same";
            }
            SEARCH_DEPTHS.set(0);
            let ops = diff_line_ops(&old, &new);
            assert_eq!(SEARCH_DEPTHS.get(), 0);
            assert!(
                ops.iter()
                    .copied()
                    .eq((0..n).map(LineOp::Delete).chain((0..n).map(LineOp::Insert)))
            );
            assert_eq!(unified_diff_stats(&old.join("\n"), &new.join("\n")), (n, n));
            assert!(SEARCH_DEPTHS.get() <= 4);
        }
    }

    #[test]
    fn aligned_repeated_lines_need_no_full_search() {
        use LineOp::{Delete, Equal, Insert};
        let old = ["old", "}"].repeat(500);
        let new = ["new", "}"].repeat(500);
        SEARCH_DEPTHS.set(0);
        let ops = diff_line_ops(&old, &new);
        assert_eq!(SEARCH_DEPTHS.get(), 0);
        let expected = (0..old.len())
            .step_by(2)
            .flat_map(|i| [Delete(i), Insert(i), Equal(i + 1, i + 1)]);
        assert!(ops.into_iter().eq(expected));
        assert_eq!(
            unified_diff_stats(&old.join("\n"), &new.join("\n")),
            (500, 500)
        );
        assert!(SEARCH_DEPTHS.get() <= 4);
    }

    #[test]
    fn ambiguous_matches_keep_myers_order() {
        use LineOp::{Delete, Equal, Insert};
        assert_eq!(
            diff_line_ops(&["old", "same", "same", "old"], &["new", "same", "new"]),
            [
                Delete(0),
                Insert(0),
                Equal(1, 1),
                Delete(2),
                Delete(3),
                Insert(2)
            ]
        );
        assert_eq!(
            diff_line_ops(&["old", "one", "two", "old"], &["new", "two", "one", "new"]),
            [
                Delete(0),
                Insert(0),
                Insert(1),
                Equal(1, 2),
                Delete(2),
                Delete(3),
                Insert(3)
            ]
        );
    }

    #[test]
    fn length_gap_at_the_limit_still_matches() {
        let limit = 2 * MAX_MYERS_HALF_D;
        for gap in [limit - 1, limit, limit + 1] {
            let mut new = vec!["other"; gap + 1];
            new[1] = "same";
            let text = new.join("\n");
            let stats = if gap <= limit { (gap, 0) } else { (gap + 1, 1) };
            assert_eq!(unified_diff_stats("same", &text), stats);
            assert_eq!(unified_diff_stats(&text, "same"), (stats.1, stats.0));
            let ops = diff_line_ops(&["same"], &new);
            assert_eq!(ops.contains(&LineOp::Equal(0, 1)), gap <= limit);
        }
    }

    #[test]
    fn small_edit_splits_only_a_few_lines() {
        let edge = "同じ\r\n".repeat(10_000);
        let old = format!("{edge}before\r\n{edge}");
        let new = format!("{edge}after\nextra\n{edge}");
        let (a, b) = changed_text(&old, &new);
        assert!(a.len() + b.len() < 320);
        assert_eq!(unified_diff_stats(&old, &new), (2, 1));
        assert_eq!(unified_diff_stats("x\n\r\ny\n", "x\r\n\ny"), (0, 0));
    }
}
