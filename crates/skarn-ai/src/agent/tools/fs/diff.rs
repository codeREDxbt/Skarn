use std::collections::HashMap;

// -----------------------------------------------------------------------------
// Unified diff (the §17.1/§17.4 diff card body)
// -----------------------------------------------------------------------------

/// Cap on the diff body rendered into a diff card (UI_SPEC.md §4.2: the
/// card scrolls; a full-file monster diff is truncated with a notice).
pub(super) const MAX_DIFF_LINES: usize = 4_000;

/// The unified-diff context (lines of unchanged context around each hunk).
const DIFF_CONTEXT: usize = 3;

/// Build a unified diff (headers, `@@` hunks, 3 context lines) between
/// `old` and `new`. `old` empty → a create, shown as all additions
/// (§17.1) with `--- /dev/null`.
pub(crate) fn unified_diff(rel: &str, old: &str, new: &str) -> String {
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let ops = patience_ops(&old_lines, &new_lines);

    // Tag every line with its diff role and its old/new line number.
    #[derive(Clone, Copy)]
    struct Tagged {
        tag: u8, // b' ', b'-', b'+'
        old_no: usize,
        new_no: usize,
    }
    let mut tagged: Vec<Tagged> = Vec::new();
    let (mut o, mut n) = (0usize, 0usize);
    for op in &ops {
        match op {
            Op::Keep(_) => {
                tagged.push(Tagged {
                    tag: b' ',
                    old_no: o + 1,
                    new_no: n + 1,
                });
                o += 1;
                n += 1;
            }
            Op::Del(_) => {
                tagged.push(Tagged {
                    tag: b'-',
                    old_no: o + 1,
                    new_no: n + 1,
                });
                o += 1;
            }
            Op::Add(_) => {
                tagged.push(Tagged {
                    tag: b'+',
                    old_no: o + 1,
                    new_no: n + 1,
                });
                n += 1;
            }
        }
    }

    let mut out = String::new();
    if old.is_empty() {
        out.push_str("--- /dev/null\n");
    } else {
        out.push_str(&format!("--- a/{rel}\n"));
    }
    out.push_str(&format!("+++ b/{rel}\n"));

    // A tagged index is in a hunk when a change is within DIFF_CONTEXT of
    // it; consecutive in-hunk runs form hunks (changes separated by more
    // than 2*DIFF_CONTEXT context lines split).
    let changed = |i: usize| tagged[i].tag != b' ';
    let in_hunk = |i: usize| {
        let lo = i.saturating_sub(DIFF_CONTEXT);
        let hi = (i + DIFF_CONTEXT + 1).min(tagged.len());
        (lo..hi).any(changed)
    };

    let mut i = 0;
    let mut lines_emitted = 0usize;
    while i < tagged.len() {
        if !in_hunk(i) {
            i += 1;
            continue;
        }
        let start = i;
        let mut end = i;
        while end < tagged.len() && in_hunk(end) {
            end += 1;
        }
        i = end;

        // Count and start lines for the @@ header.
        let old_count = tagged[start..end].iter().filter(|t| t.tag != b'+').count();
        let new_count = tagged[start..end].iter().filter(|t| t.tag != b'-').count();
        // 1-based start; an empty side anchors to the line before the hunk
        // (git's `@@ -x,0 +y,n @@` convention).
        let old_start = if old_count == 0 {
            tagged[start].old_no.saturating_sub(1)
        } else {
            tagged[start..end]
                .iter()
                .find(|t| t.tag != b'+')
                .map(|t| t.old_no)
                .unwrap_or(0)
        };
        let new_start = if new_count == 0 {
            tagged[start].new_no.saturating_sub(1)
        } else {
            tagged[start..end]
                .iter()
                .find(|t| t.tag != b'-')
                .map(|t| t.new_no)
                .unwrap_or(0)
        };
        out.push_str(&format!(
            "@@ -{old_start},{old_count} +{new_start},{new_count} @@\n"
        ));
        for t in &tagged[start..end] {
            let text = match t.tag {
                b'-' => old_lines[t.old_no - 1],
                b'+' => new_lines[t.new_no - 1],
                _ => {
                    if t.old_no >= 1 && t.old_no <= old_lines.len() {
                        old_lines[t.old_no - 1]
                    } else {
                        new_lines[t.new_no - 1]
                    }
                }
            };
            out.push(t.tag as char);
            out.push_str(text);
            out.push('\n');
            lines_emitted += 1;
            if lines_emitted >= MAX_DIFF_LINES {
                out.push_str(&format!("… (diff truncated at {MAX_DIFF_LINES} lines)\n"));
                return out;
            }
        }
    }
    out
}

/// One patience-diff step over line indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Keep(usize), // index into old
    Del(usize),  // index into old
    Add(usize),  // index into new
}

/// Patience diff (unique-common anchors + LIS, prefix/suffix trim).
/// O(n log n) time, O(n) space — no quadratic blow-up on large files, and
/// it produces the "right" hunks for code edits (matching unique lines
/// like signatures or braces).
fn patience_ops(old: &[&str], new: &[&str]) -> Vec<Op> {
    let mut ops = Vec::new();
    let span = Span::new(old.len(), new.len());
    diff_range(old, new, span, &mut ops, 0);
    ops
}

/// Half-open index ranges `[os, oe)` into `old` and `[ns, ne)` into `new`
/// that one `diff_range` step covers.
#[derive(Clone, Copy)]
struct Span {
    os: usize,
    oe: usize,
    ns: usize,
    ne: usize,
}

impl Span {
    fn new(old_len: usize, new_len: usize) -> Self {
        Self {
            os: 0,
            oe: old_len,
            ns: 0,
            ne: new_len,
        }
    }

    fn from(po: usize, oe: usize, pn: usize, ne: usize) -> Self {
        Self {
            os: po,
            oe,
            ns: pn,
            ne,
        }
    }
}

fn diff_range(old: &[&str], new: &[&str], span: Span, ops: &mut Vec<Op>, depth: usize) {
    let Span {
        mut os,
        mut oe,
        mut ns,
        mut ne,
    } = span;

    // Hard bound on recursion (anchors strictly split the ranges, so this
    // should never trigger — kept as a safety net regardless).
    if depth > 64 {
        ops.extend((os..oe).map(Op::Del));
        ops.extend((ns..ne).map(Op::Add));
        return;
    }
    if os >= oe && ns >= ne {
        return;
    }

    // Trim the common head.
    while os < oe && ns < ne && old[os] == new[ns] {
        ops.push(Op::Keep(os));
        os += 1;
        ns += 1;
    }
    // Trim the common tail (reversed, appended after the recursion).
    let mut tail: Vec<Op> = Vec::new();
    while oe > os && ne > ns && old[oe - 1] == new[ne - 1] {
        oe -= 1;
        ne -= 1;
        tail.push(Op::Keep(oe));
    }

    if os == oe {
        ops.extend((ns..ne).map(Op::Add));
    } else if ns == ne {
        ops.extend((os..oe).map(Op::Del));
    } else {
        // Anchors: lines that are unique on both sides and equal.
        let mut old_count: HashMap<&str, u32> = HashMap::new();
        let mut new_count: HashMap<&str, u32> = HashMap::new();
        for line in &old[os..oe] {
            *old_count.entry(line).or_insert(0) += 1;
        }
        for line in &new[ns..ne] {
            *new_count.entry(line).or_insert(0) += 1;
        }
        let mut pairs: Vec<(usize, usize)> = Vec::new(); // (old_idx, new_idx)
        for (i, line) in old.iter().enumerate().take(oe).skip(os) {
            if old_count.get(line) == Some(&1) && new_count.get(line) == Some(&1) {
                // unique on both sides — the matching new index exists
                let j = new[ns..ne]
                    .iter()
                    .position(|l| *l == *line)
                    .expect("unique match")
                    + ns;
                pairs.push((i, j));
            }
        }
        // LIS over new indices (pairs are already ordered by old index).
        let anchors = longest_increasing(&pairs);
        if anchors.is_empty() {
            ops.extend((os..oe).map(Op::Del));
            ops.extend((ns..ne).map(Op::Add));
        } else {
            let (mut po, mut pn) = (os, ns);
            for (i, j) in anchors {
                diff_range(old, new, Span::from(po, i, pn, j), ops, depth + 1);
                ops.push(Op::Keep(i));
                po = i + 1;
                pn = j + 1;
            }
            diff_range(old, new, Span::from(po, oe, pn, ne), ops, depth + 1);
        }
    }
    ops.extend(tail.into_iter().rev());
}

/// Longest strictly-increasing subsequence over the pairs' new indices;
/// returns the chosen pairs in order. O(k log k).
fn longest_increasing(pairs: &[(usize, usize)]) -> Vec<(usize, usize)> {
    // `tails[k]` = index into `pairs` of the smallest-ended chain of length k+1
    let mut tails: Vec<usize> = Vec::new();
    let mut prev: Vec<Option<usize>> = vec![None; pairs.len()];
    for (idx, &(_, n)) in pairs.iter().enumerate() {
        // binary search for the first tail whose new-index is >= n
        let mut lo = 0;
        let mut hi = tails.len();
        while lo < hi {
            let mid = (lo + hi) / 2;
            if pairs[tails[mid]].1 < n {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo > 0 {
            prev[idx] = Some(tails[lo - 1]);
        }
        if lo == tails.len() {
            tails.push(idx);
        } else {
            tails[lo] = idx;
        }
    }
    let mut result = Vec::new();
    let mut cur = tails.last().copied();
    while let Some(idx) = cur {
        result.push(pairs[idx]);
        cur = prev[idx];
    }
    result.reverse();
    result
}
