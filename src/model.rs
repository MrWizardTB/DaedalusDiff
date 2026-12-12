//! Diff and merge logic, without UI: word-level changes inside a line,
//! unified diff text, folder comparison and three-way merge (diff3) with
//! per-hunk resolutions. Line diffs come from the IDE's
//! `daedalus_core::diff` (Myers).

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use daedalus_core::diff::{self, Op};

// ---- words -----------------------------------------------------------------------

/// Words, runs of spaces, and single punctuation characters, as byte ranges.
pub fn tokens(line: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut it = line.char_indices().peekable();
    while let Some((start, c)) = it.next() {
        let class = |c: char| {
            if c.is_alphanumeric() || c == '_' {
                0
            } else if c.is_whitespace() {
                1
            } else {
                2
            }
        };
        let k = class(c);
        let mut end = start + c.len_utf8();
        if k != 2 {
            while let Some(&(i, d)) = it.peek() {
                if class(d) != k {
                    break;
                }
                end = i + d.len_utf8();
                it.next();
            }
        }
        out.push(start..end);
    }
    out
}

/// Byte ranges that changed in `old` and in `new` (word granularity),
/// adjacent ranges merged.
pub fn word_diff(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (ta, tb) = (tokens(old), tokens(new));
    let a: Vec<&str> = ta.iter().map(|r| &old[r.clone()]).collect();
    let b: Vec<&str> = tb.iter().map(|r| &new[r.clone()]).collect();
    let mut left = Vec::new();
    let mut right = Vec::new();
    for op in diff::diff_lines(&a, &b) {
        match op {
            Op::Delete { old } => push_merged(&mut left, ta[old].clone()),
            Op::Insert { new } => push_merged(&mut right, tb[new].clone()),
            Op::Equal { .. } => {}
        }
    }
    (left, right)
}

fn push_merged(v: &mut Vec<Range<usize>>, r: Range<usize>) {
    match v.last_mut() {
        Some(last) if last.end == r.start => last.end = r.end,
        _ => v.push(r),
    }
}

// ---- unified -------------------------------------------------------------------------

/// `diff -u` style text with `context` lines around each change.
pub fn unified(old: &str, new: &str, old_name: &str, new_name: &str, context: usize) -> String {
    let a = diff::split_keep(old);
    let b = diff::split_keep(new);
    let ops = diff::diff_lines(&a, &b);
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter(|(_, o)| !matches!(o, Op::Equal { .. }))
        .map(|(i, _)| i)
        .collect();
    if changed.is_empty() {
        return String::new();
    }
    // Group changes whose context overlaps.
    let mut groups: Vec<Range<usize>> = Vec::new();
    for &i in &changed {
        let lo = i.saturating_sub(context);
        let hi = (i + context + 1).min(ops.len());
        match groups.last_mut() {
            Some(g) if lo <= g.end => g.end = hi,
            _ => groups.push(lo..hi),
        }
    }
    let mut out = format!("--- {old_name}\n+++ {new_name}\n");
    for g in groups {
        let slice = &ops[g];
        let old_start = slice.iter().find_map(|o| match o {
            Op::Equal { old, .. } | Op::Delete { old } => Some(*old),
            _ => None,
        });
        let new_start = slice.iter().find_map(|o| match o {
            Op::Equal { new, .. } | Op::Insert { new } => Some(*new),
            _ => None,
        });
        let old_len = slice
            .iter()
            .filter(|o| !matches!(o, Op::Insert { .. }))
            .count();
        let new_len = slice
            .iter()
            .filter(|o| !matches!(o, Op::Delete { .. }))
            .count();
        // Empty ranges start one line earlier, as diff -u writes them.
        let pos = |s: Option<usize>, len: usize| match (s, len) {
            (_, 0) => s.unwrap_or(0),
            (Some(s), _) => s + 1,
            (None, _) => 0,
        };
        out.push_str(&format!(
            "@@ -{},{old_len} +{},{new_len} @@\n",
            pos(old_start, old_len),
            pos(new_start, new_len)
        ));
        for o in slice {
            let (mark, line) = match *o {
                Op::Equal { old, .. } => (' ', a[old]),
                Op::Delete { old } => ('-', a[old]),
                Op::Insert { new } => ('+', b[new]),
            };
            out.push(mark);
            out.push_str(line);
            if !line.ends_with('\n') {
                out.push_str("\n\\ No newline at end of file\n");
            }
        }
    }
    out
}

// ---- folders ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Status {
    Changed,
    OnlyLeft,
    OnlyRight,
    Same,
}

impl Status {
    pub fn label(self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::OnlyLeft => "only left",
            Self::OnlyRight => "only right",
            Self::Same => "same",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Path relative to both roots, `/`-separated.
    pub rel: String,
    pub status: Status,
    pub binary: bool,
}

/// Folders never compared.
const SKIP: &[&str] = &[".git", ".hg", ".svn"];
const MAX_FILES: usize = 20_000;

fn walk(root: &Path) -> BTreeMap<String, PathBuf> {
    let mut out = BTreeMap::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if depth < 32 && !SKIP.contains(&name.as_str()) {
                    stack.push((p, depth + 1));
                }
            } else if ft.is_file() && out.len() < MAX_FILES {
                let rel = p
                    .strip_prefix(root)
                    .unwrap_or(&p)
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.insert(rel, p);
            }
        }
    }
    out
}

/// Whether bytes look binary (a NUL in the first 8 KB).
pub fn is_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}

/// Compare two folders file by file: changed first, then one-sided, then
/// identical, each sorted by path.
pub fn compare_dirs(left: &Path, right: &Path) -> Vec<Entry> {
    let (a, b) = (walk(left), walk(right));
    let mut out = Vec::new();
    for (rel, pa) in &a {
        match b.get(rel) {
            None => out.push(Entry {
                rel: rel.clone(),
                status: Status::OnlyLeft,
                binary: false,
            }),
            Some(pb) => {
                let same_len = std::fs::metadata(pa).map(|m| m.len()).ok()
                    == std::fs::metadata(pb).map(|m| m.len()).ok();
                let (x, y) = (
                    std::fs::read(pa).unwrap_or_default(),
                    std::fs::read(pb).unwrap_or_default(),
                );
                out.push(Entry {
                    rel: rel.clone(),
                    status: if same_len && x == y {
                        Status::Same
                    } else {
                        Status::Changed
                    },
                    binary: is_binary(&x) || is_binary(&y),
                });
            }
        }
    }
    for rel in b.keys().filter(|k| !a.contains_key(*k)) {
        out.push(Entry {
            rel: rel.clone(),
            status: Status::OnlyRight,
            binary: false,
        });
    }
    out.sort_by(|x, y| x.status.cmp(&y.status).then(x.rel.cmp(&y.rel)));
    out
}

// ---- three-way merge ----------------------------------------------------------------------

/// A stretch of the merge: the same in all three, or a hunk where one or
/// both sides changed the base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Chunk {
    Stable(Vec<String>),
    Hunk {
        base: Vec<String>,
        left: Vec<String>,
        right: Vec<String>,
    },
}

impl Chunk {
    /// Both sides changed the base differently.
    pub fn is_conflict(&self) -> bool {
        match self {
            Self::Stable(_) => false,
            Self::Hunk { base, left, right } => left != base && right != base && left != right,
        }
    }

    /// What a hunk becomes without a choice: the side that changed (or
    /// either, when both made the same change); `None` for a conflict.
    pub fn automatic(&self) -> Option<Resolution> {
        match self {
            Self::Stable(_) => Some(Resolution::Left),
            Self::Hunk { base, left, .. } if left == base => Some(Resolution::Right),
            Self::Hunk { .. } if self.is_conflict() => None,
            Self::Hunk { .. } => Some(Resolution::Left),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    Left,
    Right,
    /// Left's lines, then right's.
    Both,
    /// Base, as it was.
    Base,
}

fn owned(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}

/// Base line → line in `other` it is equal to.
fn matches(base: &[&str], other: &[&str]) -> Vec<Option<usize>> {
    let mut m = vec![None; base.len()];
    for op in diff::diff_lines(base, other) {
        if let Op::Equal { old, new } = op {
            m[old] = Some(new);
        }
    }
    m
}

/// diff3: split the three texts into stable runs and hunks.
pub fn merge3(base: &str, left: &str, right: &str) -> Vec<Chunk> {
    let (b, l, r) = (
        diff::split_keep(base),
        diff::split_keep(left),
        diff::split_keep(right),
    );
    let (ml, mr) = (matches(&b, &l), matches(&b, &r));
    let (mut i, mut li, mut ri) = (0, 0, 0);
    let mut out: Vec<Chunk> = Vec::new();
    let mut stable: Vec<&str> = Vec::new();
    while i < b.len() || li < l.len() || ri < r.len() {
        if i < b.len() && ml[i] == Some(li) && mr[i] == Some(ri) {
            stable.push(b[i]);
            i += 1;
            li += 1;
            ri += 1;
            continue;
        }
        // Next base line both sides still have, past the cursors.
        let (j, lj, rj) = (i..b.len())
            .find_map(|j| match (ml[j], mr[j]) {
                (Some(x), Some(y)) if x >= li && y >= ri => Some((j, x, y)),
                _ => None,
            })
            .unwrap_or((b.len(), l.len(), r.len()));
        if !stable.is_empty() {
            out.push(Chunk::Stable(owned(&std::mem::take(&mut stable))));
        }
        out.push(Chunk::Hunk {
            base: owned(&b[i..j]),
            left: owned(&l[li..lj]),
            right: owned(&r[ri..rj]),
        });
        (i, li, ri) = (j, lj, rj);
    }
    if !stable.is_empty() {
        out.push(Chunk::Stable(owned(&stable)));
    }
    out
}

/// A merge in progress: the chunks and a choice per chunk (`None` =
/// unresolved conflict).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merge {
    pub chunks: Vec<Chunk>,
    pub choices: Vec<Option<Resolution>>,
}

impl Merge {
    pub fn new(base: &str, left: &str, right: &str) -> Self {
        let chunks = merge3(base, left, right);
        let choices = chunks.iter().map(Chunk::automatic).collect();
        Self { chunks, choices }
    }

    pub fn conflicts(&self) -> usize {
        self.chunks.iter().filter(|c| c.is_conflict()).count()
    }

    pub fn unresolved(&self) -> usize {
        self.choices.iter().filter(|c| c.is_none()).count()
    }

    pub fn hunks(&self) -> impl Iterator<Item = usize> + '_ {
        self.chunks
            .iter()
            .enumerate()
            .filter(|(_, c)| !matches!(c, Chunk::Stable(_)))
            .map(|(i, _)| i)
    }

    pub fn choose(&mut self, chunk: usize, r: Option<Resolution>) {
        if let Some(c) = self.choices.get_mut(chunk)
            && !matches!(self.chunks[chunk], Chunk::Stable(_))
        {
            *c = r;
        }
    }

    /// Lines chunk `i` contributes (conflict markers when unresolved).
    pub fn lines(&self, i: usize) -> Vec<String> {
        match (&self.chunks[i], self.choices[i]) {
            (Chunk::Stable(v), _) => v.clone(),
            (Chunk::Hunk { left, .. }, Some(Resolution::Left)) => left.clone(),
            (Chunk::Hunk { right, .. }, Some(Resolution::Right)) => right.clone(),
            (Chunk::Hunk { base, .. }, Some(Resolution::Base)) => base.clone(),
            (Chunk::Hunk { left, right, .. }, Some(Resolution::Both)) => {
                let mut v = with_newline(left);
                v.extend(right.iter().cloned());
                v
            }
            (Chunk::Hunk { base, left, right }, None) => {
                let mut v = vec!["<<<<<<< LOCAL\n".to_owned()];
                v.extend(with_newline(left));
                v.push("||||||| BASE\n".into());
                v.extend(with_newline(base));
                v.push("=======\n".into());
                v.extend(with_newline(right));
                v.push(">>>>>>> REMOTE\n".into());
                v
            }
        }
    }

    /// The merged text.
    pub fn render(&self) -> String {
        (0..self.chunks.len()).flat_map(|i| self.lines(i)).collect()
    }
}

/// A last line without `\n` would run into the next one.
fn with_newline(v: &[String]) -> Vec<String> {
    let mut v = v.to_vec();
    if let Some(last) = v.last_mut()
        && !last.ends_with('\n')
    {
        last.push('\n');
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_change_inside_a_line() {
        let (a, b) = word_diff("let x = foo(1, 2);", "let y = foo(1, 3);");
        let old = "let x = foo(1, 2);";
        let new = "let y = foo(1, 3);";
        let ga: Vec<&str> = a.iter().map(|r| &old[r.clone()]).collect();
        let gb: Vec<&str> = b.iter().map(|r| &new[r.clone()]).collect();
        assert_eq!(ga, ["x", "2"]);
        assert_eq!(gb, ["y", "3"]);
        assert_eq!(tokens("héllo  wörld!").len(), 4);
        let (a, b) = word_diff("same", "same");
        assert!(a.is_empty() && b.is_empty());
    }

    #[test]
    fn unified_matches_diff_u() {
        let old = "a\nb\nc\nd\ne\nf\ng\nh\n";
        let new = "a\nb\nc\nD\ne\nf\ng\nh\ni\n";
        let u = unified(old, new, "old.txt", "new.txt", 1);
        assert_eq!(
            u,
            "--- old.txt\n+++ new.txt\n@@ -3,3 +3,3 @@\n c\n-d\n+D\n e\n@@ -8,1 +8,2 @@\n h\n+i\n"
        );
        assert_eq!(unified("x\n", "x\n", "a", "b", 3), "");
        let nl = unified("x", "y", "a", "b", 3);
        assert!(
            nl.contains("-x\n\\ No newline at end of file\n+y\n"),
            "{nl}"
        );
        let add = unified("", "new\n", "a", "b", 3);
        assert!(add.contains("@@ -0,0 +1,1 @@"), "{add}");
    }

    #[test]
    fn clean_merge_takes_both_sides() {
        let base = "1\n2\n3\n4\n5\n";
        let left = "1\nTWO\n3\n4\n5\n";
        let right = "1\n2\n3\n4\nFIVE\n";
        let m = Merge::new(base, left, right);
        assert_eq!(m.conflicts(), 0);
        assert_eq!(m.unresolved(), 0);
        assert_eq!(m.render(), "1\nTWO\n3\n4\nFIVE\n");
    }

    #[test]
    fn conflicts_resolve_per_hunk() {
        let base = "a\nb\nc\n";
        let left = "a\nB-left\nc\n";
        let right = "a\nB-right\nc\nd\n";
        let mut m = Merge::new(base, left, right);
        assert_eq!(m.conflicts(), 1);
        assert_eq!(m.unresolved(), 1);
        let text = m.render();
        assert!(
            text.contains(
                "<<<<<<< LOCAL\nB-left\n||||||| BASE\nb\n=======\nB-right\n>>>>>>> REMOTE\n"
            ),
            "{text}"
        );
        let hunks: Vec<usize> = m.hunks().collect();
        let conflict = hunks
            .iter()
            .copied()
            .find(|&i| m.chunks[i].is_conflict())
            .unwrap();
        m.choose(conflict, Some(Resolution::Right));
        assert_eq!(m.render(), "a\nB-right\nc\nd\n");
        m.choose(conflict, Some(Resolution::Both));
        assert_eq!(m.render(), "a\nB-left\nB-right\nc\nd\n");
        m.choose(conflict, Some(Resolution::Left));
        assert_eq!(m.render(), "a\nB-left\nc\nd\n");
        m.choose(conflict, Some(Resolution::Base));
        assert_eq!(m.unresolved(), 0);
        assert_eq!(m.render(), "a\nb\nc\nd\n");
        // Stable chunks ignore choices.
        m.choose(0, None);
        assert_eq!(m.unresolved(), 0);
    }

    #[test]
    fn same_change_on_both_sides_is_no_conflict() {
        let m = Merge::new("x\n", "y\n", "y\n");
        assert_eq!(m.conflicts(), 0);
        assert_eq!(m.render(), "y\n");
        let m = Merge::new("", "", "");
        assert!(m.chunks.is_empty());
        assert_eq!(m.render(), "");
    }

    #[test]
    fn folders_compare_by_content() {
        let d = std::env::temp_dir().join(format!("daedalus-diff-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let (a, b) = (d.join("a"), d.join("b"));
        for (p, t) in [
            (a.join("same.txt"), "x"),
            (b.join("same.txt"), "x"),
            (a.join("sub/changed.txt"), "1"),
            (b.join("sub/changed.txt"), "2"),
            (a.join("left.txt"), "l"),
            (b.join("right.txt"), "r"),
            (a.join(".git/HEAD"), "ignored"),
        ] {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        let e = compare_dirs(&a, &b);
        let got: Vec<(&str, Status)> = e.iter().map(|e| (e.rel.as_str(), e.status)).collect();
        assert_eq!(
            got,
            [
                ("sub/changed.txt", Status::Changed),
                ("left.txt", Status::OnlyLeft),
                ("right.txt", Status::OnlyRight),
                ("same.txt", Status::Same),
            ]
        );
        assert!(is_binary(b"a\0b") && !is_binary(b"text"));
        let _ = std::fs::remove_dir_all(d);
    }
}
