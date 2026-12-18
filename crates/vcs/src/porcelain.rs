//! Parser for `git status --porcelain=v2 -z --branch` output.

use crate::status::{BranchInfo, GitStatus, Head};

/// One path reported by git, relative to the work tree root (as git prints it with `-z`:
/// unquoted bytes; directories collapsed by `--untracked-files=normal` end with `/`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Entry {
    pub path: Vec<u8>,
    pub status: GitStatus,
    /// Counted in the change total (false for ignored entries and the source side of renames).
    pub counted: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Parsed {
    pub entries: Vec<Entry>,
    pub branch: BranchInfo,
}

pub(crate) fn parse(out: &[u8]) -> Result<Parsed, String> {
    let mut parsed = Parsed::default();
    let mut oid: Option<String> = None;
    let mut head_name: Option<String> = None;
    let mut records = out.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = records.next() {
        match rec[0] {
            b'#' => {
                let line = String::from_utf8_lossy(rec);
                let mut it = line.splitn(3, ' ');
                let (_, key, value) = (it.next(), it.next().unwrap_or(""), it.next().unwrap_or(""));
                match key {
                    "branch.oid" => oid = Some(value.to_string()),
                    "branch.head" => head_name = Some(value.to_string()),
                    "branch.upstream" => parsed.branch.upstream = Some(value.to_string()),
                    "branch.ab" => {
                        let mut ab = value.split(' ');
                        let a = ab
                            .next()
                            .and_then(|s| s.strip_prefix('+'))
                            .and_then(|s| s.parse().ok());
                        let b = ab
                            .next()
                            .and_then(|s| s.strip_prefix('-'))
                            .and_then(|s| s.parse().ok());
                        if let (Some(a), Some(b)) = (a, b) {
                            parsed.branch.ahead_behind = Some((a, b));
                        }
                    }
                    _ => {}
                }
            }
            b'1' => {
                let (xy, path) = fields(rec, 8)?;
                parsed.entries.push(Entry {
                    path,
                    status: classify_ordinary(xy),
                    counted: true,
                });
            }
            b'2' => {
                let (xy, path) = fields(rec, 9)?;
                let orig = records
                    .next()
                    .ok_or("rename record without its source path")?;
                let status = if xy[1] == b'D' {
                    GitStatus::Deleted
                } else if xy[0] == b'C' {
                    GitStatus::Added
                } else {
                    GitStatus::Renamed
                };
                parsed.entries.push(Entry {
                    path,
                    status,
                    counted: true,
                });
                if xy[0] == b'R' {
                    // The source path no longer exists: its folder's contents changed.
                    parsed.entries.push(Entry {
                        path: orig.to_vec(),
                        status: GitStatus::Deleted,
                        counted: false,
                    });
                }
            }
            b'u' => {
                let (_, path) = fields(rec, 10)?;
                parsed.entries.push(Entry {
                    path,
                    status: GitStatus::Conflicted,
                    counted: true,
                });
            }
            b'?' | b'!' if rec.len() > 2 && rec[1] == b' ' => {
                let ignored = rec[0] == b'!';
                parsed.entries.push(Entry {
                    path: rec[2..].to_vec(),
                    status: if ignored {
                        GitStatus::Ignored
                    } else {
                        GitStatus::Untracked
                    },
                    counted: !ignored,
                });
            }
            _ => {
                return Err(format!(
                    "unexpected status record {:?}",
                    String::from_utf8_lossy(rec)
                ));
            }
        }
    }
    parsed.branch.head = match (head_name.as_deref(), oid.as_deref()) {
        (Some("(detached)"), Some(oid)) => Some(Head::Detached(oid.chars().take(7).collect())),
        (Some(name), Some("(initial)")) => Some(Head::Unborn(name.to_string())),
        (Some(name), _) => Some(Head::Branch(name.to_string())),
        _ => None,
    };
    Ok(parsed)
}

/// Splits `n` space-separated header fields off a record; returns the XY field and the path
/// (which may itself contain spaces).
fn fields(rec: &[u8], n: usize) -> Result<([u8; 2], Vec<u8>), String> {
    let mut it = rec.splitn(n + 1, |&b| b == b' ');
    let _kind = it.next();
    let xy = it
        .next()
        .filter(|x| x.len() == 2)
        .ok_or("malformed status record")?;
    for _ in 2..n {
        it.next().ok_or("malformed status record")?;
    }
    let path = it
        .next()
        .filter(|p| !p.is_empty())
        .ok_or("status record without a path")?;
    Ok(([xy[0], xy[1]], path.to_vec()))
}

/// Ordinary changed entry (`1 XY …`). X = index vs HEAD, Y = work tree vs index.
/// A file new in the index stays "Added" even if edited again; a file gone from disk or index is
/// "Deleted"; everything else (content, mode, type, submodule commit) is "Modified".
fn classify_ordinary(xy: [u8; 2]) -> GitStatus {
    match xy {
        [b'A', y] if y != b'D' => GitStatus::Added,
        [b'D', _] | [_, b'D'] => GitStatus::Deleted,
        _ => GitStatus::Modified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_record_kinds() {
        let out = b"# branch.oid 0123456789abcdef\0# branch.head main\0# branch.upstream origin/main\0# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa aaa dir/file with space\0\
1 A. N... 000000 100644 100644 000 bbb new\nline\0\
1 D. N... 100644 000000 000000 aaa 000 gone\0\
2 R. N... 100644 100644 100644 aaa aaa R100 to/name\0from/name\0\
u UU N... 100644 100644 100644 100644 a b c conflict\0\
? un tracked/\0! ignored.log\0";
        let p = parse(out).unwrap();
        assert_eq!(p.branch.head, Some(Head::Branch("main".into())));
        assert_eq!(p.branch.upstream.as_deref(), Some("origin/main"));
        assert_eq!(p.branch.ahead_behind, Some((2, 1)));
        let got: Vec<(&[u8], GitStatus, bool)> = p
            .entries
            .iter()
            .map(|e| (e.path.as_slice(), e.status, e.counted))
            .collect();
        assert_eq!(
            got,
            vec![
                (&b"dir/file with space"[..], GitStatus::Modified, true),
                (&b"new\nline"[..], GitStatus::Added, true),
                (&b"gone"[..], GitStatus::Deleted, true),
                (&b"to/name"[..], GitStatus::Renamed, true),
                (&b"from/name"[..], GitStatus::Deleted, false),
                (&b"conflict"[..], GitStatus::Conflicted, true),
                (&b"un tracked/"[..], GitStatus::Untracked, true),
                (&b"ignored.log"[..], GitStatus::Ignored, false),
            ]
        );
    }

    #[test]
    fn detached_and_unborn_heads() {
        let p = parse(b"# branch.oid 89abcdef01234567\0# branch.head (detached)\0").unwrap();
        assert_eq!(p.branch.head, Some(Head::Detached("89abcde".into())));
        let p = parse(b"# branch.oid (initial)\0# branch.head trunk\0").unwrap();
        assert_eq!(p.branch.head, Some(Head::Unborn("trunk".into())));
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse(b"fatal: something\0").is_err());
        assert!(parse(b"2 R. N... 100644 100644 100644 a a R100 lonely\0").is_err());
    }
}
