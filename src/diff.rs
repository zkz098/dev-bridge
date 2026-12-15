//! Compact unified-diff generation for WebUI approval previews.

const DEFAULT_CONTEXT_LINES: usize = 3;
const MAX_LCS_CELLS: usize = 1_500_000;

/// Maximum diff payload size embedded in an approval request (16 KiB).
pub const MAX_APPROVAL_DIFF_BYTES: usize = 16 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp<'a> {
    Context(&'a str),
    Remove(&'a str),
    Add(&'a str),
}

/// Generate a unified diff between `old` and `new` for display in approval cards.
///
/// Output is capped at `max_bytes` with a trailing truncation marker when exceeded.
pub fn unified_diff(label: &str, old: &str, new: &str, max_bytes: usize) -> String {
    if old == new {
        return format!("--- a/{label}\n+++ b/{label}\n(no changes)\n");
    }

    let old_lines: Vec<&str> = split_lines(old);
    let new_lines: Vec<&str> = split_lines(new);
    let ops = compute_edit_ops(&old_lines, &new_lines);
    let hunks = build_hunks(&ops, DEFAULT_CONTEXT_LINES);

    let mut out = format!("--- a/{label}\n+++ b/{label}\n");
    for hunk in hunks {
        if out.len() + hunk.len() > max_bytes {
            let remain = max_bytes.saturating_sub(out.len());
            if remain > 64 {
                let mut cut = remain.min(hunk.len());
                while cut > 0 && !hunk.is_char_boundary(cut) {
                    cut -= 1;
                }
                out.push_str(&hunk[..cut]);
            }
            out.push_str("\n... [diff truncated]\n");
            break;
        }
        out.push_str(&hunk);
    }
    out
}

fn split_lines(text: &str) -> Vec<&str> {
    if text.is_empty() {
        Vec::new()
    } else {
        text.lines().collect()
    }
}

fn compute_edit_ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<EditOp<'a>> {
    // Strip common prefix and suffix to shrink the DP matrix dramatically.
    let prefix = old
        .iter()
        .zip(new.iter())
        .take_while(|(a, b)| a == b)
        .count();

    let old_rem = &old[prefix..];
    let new_rem = &new[prefix..];
    let suffix = old_rem
        .iter()
        .rev()
        .zip(new_rem.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let mid_old = &old_rem[..old_rem.len() - suffix];
    let mid_new = &new_rem[..new_rem.len() - suffix];

    let mut ops = Vec::with_capacity(old.len().max(new.len()) + 8);
    for line in &old[..prefix] {
        ops.push(EditOp::Context(line));
    }

    if mid_old.len().saturating_mul(mid_new.len()) <= MAX_LCS_CELLS {
        append_lcs_ops(mid_old, mid_new, &mut ops);
    } else {
        for line in mid_old {
            ops.push(EditOp::Remove(line));
        }
        for line in mid_new {
            ops.push(EditOp::Add(line));
        }
    }

    for line in &old[old.len() - suffix..] {
        ops.push(EditOp::Context(line));
    }
    ops
}

fn append_lcs_ops<'a>(old: &[&'a str], new: &[&'a str], out: &mut Vec<EditOp<'a>>) {
    let m = old.len();
    let n = new.len();
    let cols = n + 1;
    let mut dp = vec![0u32; (m + 1) * cols];

    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i * cols + j] = if old[i] == new[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }

    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if old[i] == new[j] {
            out.push(EditOp::Context(old[i]));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            out.push(EditOp::Remove(old[i]));
            i += 1;
        } else {
            out.push(EditOp::Add(new[j]));
            j += 1;
        }
    }
    while i < m {
        out.push(EditOp::Remove(old[i]));
        i += 1;
    }
    while j < n {
        out.push(EditOp::Add(new[j]));
        j += 1;
    }
}

fn build_hunks(ops: &[EditOp<'_>], ctx: usize) -> Vec<String> {
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, EditOp::Context(_))).then_some(idx))
        .collect();
    if change_indices.is_empty() {
        return Vec::new();
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(ctx);
        let end = (idx + ctx + 1).min(ops.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }

    let mut hunks = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        let (old_start, new_start) = line_numbers_at(ops, start);
        let (old_count, new_count) = count_lines(&ops[start..end]);
        let mut hunk = format!(
            "@@ -{},{} +{},{} @@\n",
            old_start, old_count, new_start, new_count
        );
        for op in &ops[start..end] {
            match op {
                EditOp::Context(line) => {
                    hunk.push(' ');
                    hunk.push_str(line);
                    hunk.push('\n');
                }
                EditOp::Remove(line) => {
                    hunk.push('-');
                    hunk.push_str(line);
                    hunk.push('\n');
                }
                EditOp::Add(line) => {
                    hunk.push('+');
                    hunk.push_str(line);
                    hunk.push('\n');
                }
            }
        }
        hunks.push(hunk);
    }
    hunks
}

fn line_numbers_at(ops: &[EditOp<'_>], upto: usize) -> (usize, usize) {
    let mut old_line = 1usize;
    let mut new_line = 1usize;
    for op in &ops[..upto] {
        match op {
            EditOp::Context(_) => {
                old_line += 1;
                new_line += 1;
            }
            EditOp::Remove(_) => old_line += 1,
            EditOp::Add(_) => new_line += 1,
        }
    }
    (old_line, new_line)
}

fn count_lines(ops: &[EditOp<'_>]) -> (usize, usize) {
    let mut old_count = 0usize;
    let mut new_count = 0usize;
    for op in ops {
        match op {
            EditOp::Context(_) => {
                old_count += 1;
                new_count += 1;
            }
            EditOp::Remove(_) => old_count += 1,
            EditOp::Add(_) => new_count += 1,
        }
    }
    (old_count, new_count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_unified_diff_with_context() {
        let old = "a\nb\nc\nd\ne\n";
        let new = "a\nb\nC\nd\ne\n";
        let diff = unified_diff("demo.txt", old, new, MAX_APPROVAL_DIFF_BYTES);
        assert!(diff.contains("--- a/demo.txt"));
        assert!(diff.contains("+++ b/demo.txt"));
        assert!(diff.contains("-c\n"));
        assert!(diff.contains("+C\n"));
    }

    #[test]
    fn truncates_large_diffs_cleanly() {
        let old = "";
        let new = "line\n".repeat(200);
        let diff = unified_diff("big.txt", old, &new, 200);
        assert!(diff.contains("... [diff truncated]"));
    }
}
