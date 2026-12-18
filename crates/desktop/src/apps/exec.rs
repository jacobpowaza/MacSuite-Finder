//! `Exec` key parsing and field-code expansion (Desktop Entry Specification, "The Exec key").

use std::path::Path;

use crate::error::{Error, ErrorKind, Result};

/// Split an `Exec` value (already key-file unescaped) into arguments.
///
/// Implements the specification's quoting rules — double-quoted arguments in which `"`, `` ` ``,
/// `$` and `\` are backslash-escaped — and, like GLib, also accepts single quotes and backslash
/// escapes outside quotes, which many real-world files use.
pub fn parse_exec(exec: &str) -> Result<Vec<String>> {
    let err = |m: &str| Error::new(ErrorKind::Parse, "The application’s command line is invalid.").with_detail(format!("{m}: {exec}"));
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_arg = false;
    let mut it = exec.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            ' ' | '\t' | '\n' => {
                if in_arg {
                    args.push(std::mem::take(&mut cur));
                    in_arg = false;
                }
            }
            '"' => {
                in_arg = true;
                loop {
                    match it.next() {
                        None => return Err(err("unterminated double quote")),
                        Some('"') => break,
                        Some('\\') => match it.next() {
                            Some(e @ ('"' | '`' | '$' | '\\')) => cur.push(e),
                            Some(o) => {
                                cur.push('\\');
                                cur.push(o);
                            }
                            None => return Err(err("unterminated escape")),
                        },
                        Some(o) => cur.push(o),
                    }
                }
            }
            '\'' => {
                in_arg = true;
                loop {
                    match it.next() {
                        None => return Err(err("unterminated single quote")),
                        Some('\'') => break,
                        Some(o) => cur.push(o),
                    }
                }
            }
            '\\' => {
                in_arg = true;
                match it.next() {
                    Some(o) => cur.push(o),
                    None => return Err(err("trailing backslash")),
                }
            }
            o => {
                in_arg = true;
                cur.push(o);
            }
        }
    }
    if in_arg {
        args.push(cur);
    }
    if args.is_empty() {
        return Err(err("empty command"));
    }
    Ok(args)
}

/// Values substituted for `%i`, `%c` and `%k`.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExpandContext<'a> {
    /// `Icon` key (for `%i`).
    pub icon: Option<&'a str>,
    /// Localized `Name` (for `%c`).
    pub name: &'a str,
    /// Location of the desktop file (for `%k`).
    pub desktop_file: Option<&'a Path>,
}

fn has_code(args: &[String], codes: &[char]) -> bool {
    args.iter().any(|a| {
        let mut it = a.chars();
        while let Some(c) = it.next() {
            if c == '%' {
                match it.next() {
                    Some(n) if codes.contains(&n) => return true,
                    _ => {}
                }
            }
        }
        false
    })
}

/// Expand field codes for a list of target URIs, returning one argument vector per process to
/// start.
///
/// * `%F`/`%U` (anywhere): one process receiving every target.
/// * only `%f`/`%u`: one process per target.
/// * no file codes: one process; the targets are not passed (as GLib does).
///
/// `%f`/`%F` receive local paths; non-`file:` URIs are skipped for them. If that leaves nothing
/// to open while targets were given, an error is returned. `%i` expands to `--icon <Icon>`
/// (two arguments) when it stands alone, `%c` to the name, `%k` to the desktop file path, `%%`
/// to `%`; deprecated codes (`%d %D %n %N %v %m`) are removed.
pub fn expand(args: &[String], targets: &[String], ctx: &ExpandContext<'_>) -> Result<Vec<Vec<String>>> {
    let multi = has_code(args, &['F', 'U']);
    let single = has_code(args, &['f', 'u']);
    let wants_paths = has_code(args, &['f', 'F']) && !has_code(args, &['u', 'U']);
    let usable: Vec<&String> = if wants_paths { targets.iter().filter(|t| crate::uri::uri_to_path(t).is_some()).collect() } else { targets.iter().collect() };
    if !targets.is_empty() && (multi || single) && usable.is_empty() {
        return Err(Error::new(ErrorKind::Launch, format!("“{}” can’t open items that aren’t on this computer.", ctx.name)));
    }
    let groups: Vec<Vec<&String>> = if multi {
        vec![usable]
    } else if single && !usable.is_empty() {
        usable.into_iter().map(|t| vec![t]).collect()
    } else {
        vec![Vec::new()]
    };
    Ok(groups.into_iter().map(|g| expand_one(args, &g, ctx)).collect())
}

fn as_path(uri: &str) -> String {
    crate::uri::uri_to_path(uri).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| uri.to_string())
}

fn expand_one(args: &[String], targets: &[&String], ctx: &ExpandContext<'_>) -> Vec<String> {
    let mut out = Vec::new();
    for (idx, a) in args.iter().enumerate() {
        // Standalone codes that expand to several (or zero) arguments.
        match a.as_str() {
            "%F" => {
                out.extend(targets.iter().map(|t| as_path(t)));
                continue;
            }
            "%U" => {
                out.extend(targets.iter().map(|t| t.to_string()));
                continue;
            }
            "%f" | "%u" if targets.is_empty() => continue,
            "%i" => {
                if let Some(icon) = ctx.icon.filter(|i| !i.is_empty()) {
                    out.push("--icon".into());
                    out.push(icon.into());
                }
                continue;
            }
            "%k" if ctx.desktop_file.is_none() => continue,
            "%d" | "%D" | "%n" | "%N" | "%v" | "%m" if idx > 0 => continue,
            _ => {}
        }
        let mut s = String::with_capacity(a.len());
        let mut it = a.chars();
        while let Some(c) = it.next() {
            if c != '%' {
                s.push(c);
                continue;
            }
            match it.next() {
                Some('%') => s.push('%'),
                Some('f') => s.push_str(&targets.first().map(|t| as_path(t)).unwrap_or_default()),
                Some('u') => s.push_str(targets.first().map(|t| t.as_str()).unwrap_or_default()),
                Some('F') => s.push_str(&targets.iter().map(|t| as_path(t)).collect::<Vec<_>>().join(" ")),
                Some('U') => s.push_str(&targets.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(" ")),
                Some('i') => s.push_str(ctx.icon.unwrap_or_default()),
                Some('c') => s.push_str(ctx.name),
                Some('k') => s.push_str(&ctx.desktop_file.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()),
                // Deprecated and unknown codes are dropped.
                Some(_) | None => {}
            }
        }
        out.push(s);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn quoting() {
        assert_eq!(parse_exec("foo bar  baz").unwrap(), v(&["foo", "bar", "baz"]));
        assert_eq!(parse_exec(r#""/opt/My App/bin" --x "a \"q\" \$HOME \\ \`""#).unwrap(), v(&["/opt/My App/bin", "--x", r#"a "q" $HOME \ `"#]));
        assert_eq!(parse_exec("sh -c 'echo hi; ls' %f").unwrap(), v(&["sh", "-c", "echo hi; ls", "%f"]));
        assert_eq!(parse_exec(r"a\ b c").unwrap(), v(&["a b", "c"]));
        assert_eq!(parse_exec(r#"x """#).unwrap(), v(&["x", ""]));
        assert!(parse_exec("\"unterminated").is_err());
        assert!(parse_exec("   ").is_err());
    }

    #[test]
    fn field_codes() {
        let ctx = ExpandContext { icon: Some("gimp"), name: "GIMP", desktop_file: Some(Path::new("/usr/share/applications/gimp.desktop")) };
        let files = v(&["file:///tmp/a%20b.png", "file:///tmp/c.png"]);

        let r = expand(&v(&["gimp", "%i", "--name=%c", "%U"]), &files, &ctx).unwrap();
        assert_eq!(r, vec![v(&["gimp", "--icon", "gimp", "--name=GIMP", "file:///tmp/a%20b.png", "file:///tmp/c.png"])]);

        let r = expand(&v(&["gimp", "%F"]), &files, &ctx).unwrap();
        assert_eq!(r, vec![v(&["gimp", "/tmp/a b.png", "/tmp/c.png"])]);

        // %f with several files: one process each.
        let r = expand(&v(&["viewer", "--file=%f"]), &files, &ctx).unwrap();
        assert_eq!(r, vec![v(&["viewer", "--file=/tmp/a b.png"]), v(&["viewer", "--file=/tmp/c.png"])]);
        let r = expand(&v(&["viewer", "%u"]), &files, &ctx).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[1], v(&["viewer", "file:///tmp/c.png"]));

        // No files: standalone codes vanish.
        let r = expand(&v(&["app", "%f", "%k", "100%%", "%d", "%m"]), &[], &ctx).unwrap();
        assert_eq!(r, vec![v(&["app", "/usr/share/applications/gimp.desktop", "100%"])]);

        // No codes: targets not passed.
        let r = expand(&v(&["app", "--new"]), &files, &ctx).unwrap();
        assert_eq!(r, vec![v(&["app", "--new"])]);

        // Remote URIs are skipped for %f, kept for %u.
        let mixed = v(&["sftp://host/x", "file:///tmp/y"]);
        assert_eq!(expand(&v(&["a", "%F"]), &mixed, &ctx).unwrap(), vec![v(&["a", "/tmp/y"])]);
        assert_eq!(expand(&v(&["a", "%U"]), &mixed, &ctx).unwrap(), vec![v(&["a", "sftp://host/x", "file:///tmp/y"])]);
        assert!(expand(&v(&["a", "%f"]), &v(&["sftp://host/x"]), &ctx).is_err());

        // %i without an icon disappears.
        let no_icon = ExpandContext { icon: None, ..ctx };
        assert_eq!(expand(&v(&["a", "%i"]), &[], &no_icon).unwrap(), vec![v(&["a"])]);
    }
}
