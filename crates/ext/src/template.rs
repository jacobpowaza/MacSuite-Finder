//! Command templates: field codes / placeholders, argv splitting, and the shell rewrite that
//! keeps file names out of shell code.
//!
//! A template is parsed once into tokens (literal characters and placeholder codes). At run time
//! it becomes one or more [`Invocation`]s:
//!
//! * **argv form** — the command line is a plain word list (no shell syntax), so it runs
//!   directly; placeholders become whole arguments (`{files}`, `%F`) or are pasted into an
//!   argument (`--out={name}.png`), which is safe because no shell parses it.
//! * **shell form** — the command uses shell syntax, so it runs as
//!   `/bin/sh -c '<script>' sh <values…>`; every placeholder in the script is replaced by a
//!   reference to a positional parameter (`"${1}"`), quoted to suit where it stands (outside
//!   quotes, in double quotes, in single quotes, inside `$(…)`/backticks). File names never
//!   become part of the script text.
//! * **nested shells** — when a placeholder sits inside the script argument of `sh -c`,
//!   `bash -c`, … (in either form), it is replaced by a reference to an exported environment
//!   variable `FINDER_ARG_<n>` instead, so the inner shell expands it without re-parsing it.

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::model::{Context, Item};

/// A placeholder, independent of the syntax it was written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Code {
    /// Every target path.
    Paths,
    /// The first target path.
    Path,
    /// The folder the window shows.
    Folder,
    /// The folder containing the first target.
    Dir,
    /// The folder containing each target.
    Dirs,
    /// The first target's file name.
    Name,
    /// Every target's file name.
    Names,
    /// The first target as a `file://` URI.
    Uri,
    /// Every target as a `file://` URI.
    Uris,
    /// Desktop `%i`: `--icon <Icon>` when the entry has an icon.
    Icon,
    /// Desktop `%c`: the translated name.
    Caption,
    /// Desktop `%k`: the desktop file's path.
    DesktopFile,
}

impl Code {
    fn is_list(self) -> bool {
        matches!(self, Code::Paths | Code::Dirs | Code::Names | Code::Uris | Code::Icon)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Tok {
    C(char),
    Code(Code),
}

use Tok::C;

/// The placeholder syntax a template was written in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    /// Desktop Entry `Exec` field codes (Dolphin): `%f %F %u %U %i %c %k %%`.
    Desktop,
    /// Thunar custom actions: `%f %F %d %D %n %N %u %U %%`.
    Thunar,
    /// Settings ▸ Actions: `%F %f %d %n %%` (`%d` is the current folder).
    Custom,
    /// Extensions: `{files} {file} {folder} {name}`.
    Braces,
}

/// The working directory of a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cwd {
    /// The folder the window shows.
    Folder,
    /// The folder containing the first target (Thunar).
    ParentOfFirst,
    /// The selected folder when exactly one folder is selected, else the window's folder
    /// (Settings ▸ Actions in a terminal).
    SingleFolderOrFolder,
}

#[derive(Clone, Debug)]
enum Form {
    Argv(Vec<Vec<Tok>>),
    Shell(Vec<Tok>),
}

/// A parsed command with placeholders.
#[derive(Clone, Debug)]
pub struct CommandTemplate {
    source: String,
    syntax: Syntax,
    form: Form,
    per_item: bool,
    pub(crate) cwd: Cwd,
    pub(crate) icon: Option<String>,
    pub(crate) caption: String,
    pub(crate) desktop_file: Option<PathBuf>,
}

/// One process to start: what [`crate::run`] executes (exposed for previews and tests).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    pub argv: Vec<OsString>,
    pub cwd: PathBuf,
    /// Extra environment variables (on top of the app's environment).
    pub env: Vec<(OsString, OsString)>,
}

/// Split `s` into literal characters and placeholder codes.
pub(crate) fn tokenize(s: &str, syntax: Syntax) -> Vec<Tok> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    'outer: while i < chars.len() {
        let c = chars[i];
        if syntax == Syntax::Braces {
            if c == '{' {
                for (pat, code) in [("{files}", Code::Paths), ("{file}", Code::Path), ("{folder}", Code::Folder), ("{name}", Code::Name)] {
                    let n = pat.len();
                    if chars.len() - i >= n && chars[i..i + n].iter().copied().eq(pat.chars()) {
                        out.push(Tok::Code(code));
                        i += n;
                        continue 'outer;
                    }
                }
            }
            out.push(C(c));
            i += 1;
            continue;
        }
        if c != '%' || i + 1 >= chars.len() {
            out.push(C(c));
            i += 1;
            continue;
        }
        enum R {
            Code(Code),
            Percent,
            Drop,
            Keep,
        }
        let n = chars[i + 1];
        let r = match (syntax, n) {
            (_, '%') => R::Percent,
            (Syntax::Desktop, 'f') => R::Code(Code::Path),
            (Syntax::Desktop, 'F') => R::Code(Code::Paths),
            (Syntax::Desktop, 'u') => R::Code(Code::Uri),
            (Syntax::Desktop, 'U') => R::Code(Code::Uris),
            (Syntax::Desktop, 'i') => R::Code(Code::Icon),
            (Syntax::Desktop, 'c') => R::Code(Code::Caption),
            (Syntax::Desktop, 'k') => R::Code(Code::DesktopFile),
            // Deprecated (%d %D %n %N %v %m) and unknown codes are removed, as the spec says.
            (Syntax::Desktop, _) => R::Drop,
            (Syntax::Thunar, 'f') => R::Code(Code::Path),
            (Syntax::Thunar, 'F') => R::Code(Code::Paths),
            (Syntax::Thunar, 'd') => R::Code(Code::Dir),
            (Syntax::Thunar, 'D') => R::Code(Code::Dirs),
            (Syntax::Thunar, 'n') => R::Code(Code::Name),
            (Syntax::Thunar, 'N') => R::Code(Code::Names),
            (Syntax::Thunar, 'u') => R::Code(Code::Uri),
            (Syntax::Thunar, 'U') => R::Code(Code::Uris),
            (Syntax::Custom, 'F') => R::Code(Code::Paths),
            (Syntax::Custom, 'f') => R::Code(Code::Path),
            (Syntax::Custom, 'd') => R::Code(Code::Folder),
            (Syntax::Custom, 'n') => R::Code(Code::Names),
            _ => R::Keep,
        };
        match r {
            R::Code(code) => {
                out.push(Tok::Code(code));
                i += 2;
            }
            R::Percent => {
                out.push(C('%'));
                i += 2;
            }
            R::Drop => i += 2,
            R::Keep => {
                out.push(C('%'));
                i += 1;
            }
        }
    }
    out
}

/// Split a command line into words with POSIX shell quoting (`'…'`, `"…"`, `\`), which is also
/// what the Desktop Entry spec's `Exec` quoting amounts to. Returns `Ok(None)` when the line uses
/// shell syntax (pipes, redirections, `$`, globs, …) and must run through a shell.
fn split_words(toks: &[Tok]) -> Result<Option<Vec<Vec<Tok>>>, String> {
    const META: &str = "|&;<>()$`*?[]{}";
    let mut words = Vec::new();
    let mut cur: Vec<Tok> = Vec::new();
    let mut in_word = false;
    let mut i = 0;
    while i < toks.len() {
        match &toks[i] {
            Tok::Code(c) => {
                cur.push(Tok::Code(*c));
                in_word = true;
            }
            C(ch) => match *ch {
                ' ' | '\t' => {
                    if in_word {
                        words.push(std::mem::take(&mut cur));
                        in_word = false;
                    }
                }
                '\n' => return Ok(None),
                '#' | '~' if !in_word => return Ok(None),
                '=' if words.is_empty() && cur.iter().all(|t| matches!(t, C(c) if c.is_ascii_alphanumeric() || *c == '_')) => return Ok(None),
                c if META.contains(c) => return Ok(None),
                '\\' => {
                    i += 1;
                    match toks.get(i) {
                        None | Some(C('\n')) => return Ok(None),
                        Some(t) => cur.push(t.clone()),
                    }
                    in_word = true;
                }
                '\'' => {
                    in_word = true;
                    i += 1;
                    loop {
                        match toks.get(i) {
                            None => return Err("A single quote (') isn’t closed.".into()),
                            Some(C('\'')) => break,
                            Some(t) => cur.push(t.clone()),
                        }
                        i += 1;
                    }
                }
                '"' => {
                    in_word = true;
                    i += 1;
                    loop {
                        match toks.get(i) {
                            None => return Err("A double quote (\") isn’t closed.".into()),
                            Some(C('"')) => break,
                            Some(C('\\')) => match toks.get(i + 1) {
                                Some(C(c2)) if "$`\"\\\n".contains(*c2) => {
                                    if *c2 != '\n' {
                                        cur.push(C(*c2));
                                    }
                                    i += 1;
                                }
                                _ => cur.push(C('\\')),
                            },
                            Some(C('$')) | Some(C('`')) => return Ok(None),
                            Some(t) => cur.push(t.clone()),
                        }
                        i += 1;
                    }
                }
                c => {
                    cur.push(C(c));
                    in_word = true;
                }
            },
        }
        i += 1;
    }
    if in_word {
        words.push(cur);
    }
    Ok(Some(words))
}

const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "ksh", "ksh93", "mksh", "ash", "yash", "posh", "busybox"];

fn plain(w: &[Tok]) -> Option<String> {
    w.iter().map(|t| if let C(c) = t { Some(*c) } else { None }).collect()
}

fn is_shell_word(w: &[Tok]) -> bool {
    plain(w).is_some_and(|s| SHELLS.contains(&s.rsplit('/').next().unwrap_or("")))
}

fn is_c_flag(w: &[Tok]) -> bool {
    plain(w).is_some_and(|s| s.len() >= 2 && s.starts_with('-') && !s.starts_with("--") && s[1..].chars().all(|c| c.is_ascii_alphabetic()) && s.contains('c'))
}

/// In a word list, the index of the script argument of `sh -c` (any known shell, any flags).
fn nested_script_index(words: &[Vec<Tok>]) -> Option<usize> {
    (2..words.len()).find(|&i| is_c_flag(&words[i - 1]) && words[..i - 1].iter().any(|w| is_shell_word(w)))
}

fn has_code(w: &[Tok]) -> bool {
    w.iter().any(|t| matches!(t, Tok::Code(_)))
}

/// Shell quoting state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Q {
    Single,
    Double,
    Subst(u32),
    Back,
}

/// Advance the quoting state over `toks[i]` (and the character it escapes); returns the next
/// index.
fn step(toks: &[Tok], i: usize, stack: &mut Vec<Q>) -> usize {
    let next_is = |c: char| matches!(toks.get(i + 1), Some(C(x)) if *x == c);
    let t = match &toks[i] {
        C(c) => *c,
        Tok::Code(_) => return i + 1,
    };
    match (stack.last().copied(), t) {
        (Some(Q::Single), '\'') => {
            stack.pop();
        }
        (Some(Q::Single), _) => {}
        (Some(Q::Double), '"') => {
            stack.pop();
        }
        (Some(Q::Back), '`') => {
            stack.pop();
        }
        (_, '\\') => return (i + 2).min(toks.len()),
        (_, '$') if next_is('(') => {
            stack.push(Q::Subst(0));
            return i + 2;
        }
        (_, '`') => stack.push(Q::Back),
        (Some(Q::Double), _) => {}
        (Some(Q::Subst(d)), ')') => {
            stack.pop();
            if d > 0 {
                stack.push(Q::Subst(d - 1));
            }
        }
        (Some(Q::Subst(d)), '(') => {
            stack.pop();
            stack.push(Q::Subst(d + 1));
        }
        (_, '\'') => stack.push(Q::Single),
        (_, '"') => stack.push(Q::Double),
        _ => {}
    }
    i + 1
}

/// `toks` of a fully single- or double-quoted word without expansions, unquoted; None otherwise.
fn simple_quoted(raw: &[Tok]) -> Option<Vec<Tok>> {
    if raw.len() < 2 {
        return None;
    }
    match (&raw[0], &raw[raw.len() - 1]) {
        (C('\''), C('\'')) => {
            let inner = &raw[1..raw.len() - 1];
            (!inner.contains(&C('\''))).then(|| inner.to_vec())
        }
        (C('"'), C('"')) => {
            let inner = &raw[1..raw.len() - 1];
            let mut out = Vec::with_capacity(inner.len());
            let mut i = 0;
            while i < inner.len() {
                match &inner[i] {
                    C('\\') => match inner.get(i + 1) {
                        Some(C(c)) if "$`\"\\".contains(*c) => {
                            out.push(C(*c));
                            i += 1;
                        }
                        Some(C('\n')) => i += 1,
                        _ => out.push(C('\\')),
                    },
                    C('"') | C('$') | C('`') => return None,
                    t => out.push(t.clone()),
                }
                i += 1;
            }
            Some(out)
        }
        _ => None,
    }
}

/// Top-level words of a shell script that are the script argument of a nested `sh -c` and
/// contain placeholders: (start, end, unquoted content).
fn nested_spans(toks: &[Tok]) -> Vec<(usize, usize, Vec<Tok>)> {
    let mut commands: Vec<Vec<(usize, usize)>> = vec![Vec::new()];
    let mut stack = Vec::new();
    let mut start: Option<usize> = None;
    let mut i = 0;
    let close = |start: &mut Option<usize>, end: usize, commands: &mut Vec<Vec<(usize, usize)>>| {
        if let Some(s) = start.take() {
            commands.last_mut().unwrap().push((s, end));
        }
    };
    while i < toks.len() {
        if stack.is_empty() {
            match toks[i] {
                C(' ') | C('\t') => close(&mut start, i, &mut commands),
                C(';') | C('&') | C('|') | C('\n') | C('(') | C(')') => {
                    close(&mut start, i, &mut commands);
                    commands.push(Vec::new());
                }
                _ => {
                    if start.is_none() {
                        start = Some(i);
                    }
                }
            }
        }
        i = step(toks, i, &mut stack);
    }
    close(&mut start, toks.len(), &mut commands);
    let mut out = Vec::new();
    for cmd in commands {
        let words: Vec<&[Tok]> = cmd.iter().map(|&(s, e)| &toks[s..e]).collect();
        let unq: Vec<Vec<Tok>> = words.iter().map(|w| simple_quoted(w).unwrap_or_else(|| w.to_vec())).collect();
        for k in 2..words.len() {
            if is_c_flag(&unq[k - 1]) && unq[..k - 1].iter().any(|w| is_shell_word(w)) {
                if let Some(inner) = simple_quoted(words[k])
                    && has_code(&inner) {
                        out.push((cmd[k].0, cmd[k].1, inner));
                    }
                break;
            }
        }
    }
    out
}

/// Single-quote `s` for sh.
pub(crate) fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The values placeholders stand for, assigned to parameter slots on first use.
struct Params<'a> {
    values: &'a dyn Fn(Code) -> Vec<OsString>,
    params: Vec<OsString>,
    slots: HashMap<Code, (usize, usize)>,
    used_env: bool,
}

impl Params<'_> {
    fn names(&mut self, code: Code, env: bool) -> Vec<String> {
        let (start, len) = match self.slots.get(&code) {
            Some(s) => *s,
            None => {
                let v = (self.values)(code);
                let s = (self.params.len(), v.len());
                self.params.extend(v);
                self.slots.insert(code, s);
                s
            }
        };
        if env {
            self.used_env = true;
        }
        (start..start + len).map(|k| if env { format!("FINDER_ARG_{}", k + 1) } else { (k + 1).to_string() }).collect()
    }
}

/// Rewrite a shell script so every placeholder becomes a parameter reference. `depth` 0 uses
/// positional parameters, deeper levels (nested `sh -c`) exported variables.
fn rewrite(toks: &[Tok], p: &mut Params, depth: usize) -> String {
    let nested = if depth < 4 { nested_spans(toks) } else { Vec::new() };
    let env = depth > 0;
    let mut out = String::with_capacity(toks.len() + 16);
    let mut stack: Vec<Q> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        if stack.is_empty()
            && let Some((_, end, inner)) = nested.iter().find(|n| n.0 == i) {
                let script = rewrite(inner, p, depth + 1);
                out.push_str(&sh_quote(&script));
                i = *end;
                continue;
            }
        let state = stack.last().copied();
        let next = step(toks, i, &mut stack);
        for (k, t) in toks[i..next].iter().enumerate() {
            match t {
                C('\\') if k == 0 && matches!(toks.get(i + 1), Some(Tok::Code(_))) => {}
                C(c) => out.push(*c),
                Tok::Code(code) => {
                    let names = p.names(*code, env);
                    let refs: Vec<String> = names.iter().map(|n| format!("${{{n}}}")).collect();
                    match state {
                        Some(Q::Double) => out.push_str(&refs.join(" ")),
                        Some(Q::Single) => {
                            out.push_str("'\"");
                            out.push_str(&refs.join(" "));
                            out.push_str("\"'");
                        }
                        _ => out.push_str(&refs.iter().map(|r| format!("\"{r}\"")).collect::<Vec<_>>().join(" ")),
                    }
                }
            }
        }
        i = next;
    }
    out
}

fn push_char(s: &mut OsString, c: char) {
    s.push(c.encode_utf8(&mut [0; 4]));
}

/// Expand an argv-form template.
fn expand_words(words: &[Vec<Tok>], p: &mut Params) -> Vec<OsString> {
    let script = nested_script_index(words);
    let mut argv = Vec::with_capacity(words.len());
    for (i, w) in words.iter().enumerate() {
        if Some(i) == script && has_code(w) {
            argv.push(OsString::from(rewrite(w, p, 1)));
            continue;
        }
        if let [Tok::Code(c)] = w.as_slice()
            && c.is_list() {
                argv.extend((p.values)(*c));
                continue;
            }
        let mut s = OsString::new();
        for t in w {
            match t {
                C(c) => push_char(&mut s, *c),
                Tok::Code(Code::Icon) => {
                    if let Some(icon) = (p.values)(Code::Icon).pop() {
                        s.push(icon);
                    }
                }
                Tok::Code(c) => {
                    for (k, v) in (p.values)(*c).into_iter().enumerate() {
                        if k > 0 {
                            s.push(" ");
                        }
                        s.push(v);
                    }
                }
            }
        }
        argv.push(s);
    }
    argv
}

impl CommandTemplate {
    /// Parse a command line (Thunar, Dolphin `Exec` after key-file unescaping, Settings ▸
    /// Actions).
    pub(crate) fn command_line(text: &str, syntax: Syntax, cwd: Cwd) -> Result<CommandTemplate, String> {
        let toks = tokenize(text, syntax);
        if toks.iter().all(|t| matches!(t, C(c) if c.is_whitespace())) {
            return Err("The command is empty.".into());
        }
        let form = match split_words(&toks)? {
            Some(words) if words.is_empty() => return Err("The command is empty.".into()),
            Some(words) => Form::Argv(words),
            None => Form::Shell(toks),
        };
        Ok(CommandTemplate::new(text.to_string(), syntax, form, cwd))
    }

    /// An argv list with `{files}`/`{file}`/`{folder}`/`{name}` placeholders (extensions).
    pub(crate) fn argv(args: &[String], cwd: Cwd) -> Result<CommandTemplate, String> {
        if args.is_empty() || args[0].is_empty() {
            return Err("The command is empty.".into());
        }
        let words: Vec<Vec<Tok>> = args.iter().map(|a| tokenize(a, Syntax::Braces)).collect();
        let script = nested_script_index(&words);
        for (i, w) in words.iter().enumerate() {
            if Some(i) != script && w.len() > 1 && w.contains(&Tok::Code(Code::Paths)) {
                return Err(format!("“{{files}}” must be an argument of its own (found in “{}”).", args[i]));
            }
        }
        let source = args.iter().map(|a| if a.is_empty() || a.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) { sh_quote(a) } else { a.clone() }).collect::<Vec<_>>().join(" ");
        Ok(CommandTemplate::new(source, Syntax::Braces, Form::Argv(words), cwd))
    }

    fn new(source: String, syntax: Syntax, form: Form, cwd: Cwd) -> CommandTemplate {
        let mut t = CommandTemplate { source, syntax, form, per_item: false, cwd, icon: None, caption: String::new(), desktop_file: None };
        t.per_item = match syntax {
            Syntax::Desktop => (t.uses(Code::Path) || t.uses(Code::Uri)) && !t.uses(Code::Paths) && !t.uses(Code::Uris),
            Syntax::Braces => (t.uses(Code::Path) || t.uses(Code::Name)) && !t.uses(Code::Paths),
            Syntax::Thunar | Syntax::Custom => false,
        };
        t
    }

    /// The command as written.
    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn syntax(&self) -> Syntax {
        self.syntax
    }

    /// Runs through `/bin/sh -c` (the command uses shell syntax).
    pub fn uses_shell(&self) -> bool {
        matches!(self.form, Form::Shell(_))
    }

    /// Runs once per selected item (Desktop `%f`/`%u` without `%F`/`%U`; `{file}`/`{name}`
    /// without `{files}`).
    pub fn per_item(&self) -> bool {
        self.per_item
    }

    pub(crate) fn uses(&self, code: Code) -> bool {
        let t = Tok::Code(code);
        match &self.form {
            Form::Argv(w) => w.iter().any(|w| w.contains(&t)),
            Form::Shell(s) => s.contains(&t),
        }
    }

    /// The processes this template starts for `ctx` (terminal wrapping not applied).
    pub fn invocations(&self, ctx: &Context) -> Result<Vec<Invocation>, String> {
        let targets = ctx.targets();
        let groups: Vec<&[Item]> = if self.per_item { targets.iter().map(std::slice::from_ref).collect() } else { vec![&targets[..]] };
        let mut out = Vec::with_capacity(groups.len());
        for g in groups {
            let values = |code: Code| self.values(code, g, ctx);
            let mut p = Params { values: &values, params: Vec::new(), slots: HashMap::new(), used_env: false };
            let argv = match &self.form {
                Form::Argv(words) => expand_words(words, &mut p),
                Form::Shell(toks) => {
                    let script = rewrite(toks, &mut p, 0);
                    let mut a: Vec<OsString> = vec!["/bin/sh".into(), "-c".into(), script.into(), "sh".into()];
                    a.extend(p.params.iter().cloned());
                    a
                }
            };
            if argv.first().is_none_or(|a| a.is_empty()) {
                return Err("The command is empty.".into());
            }
            let env = if p.used_env { p.params.iter().enumerate().map(|(k, v)| (OsString::from(format!("FINDER_ARG_{}", k + 1)), v.clone())).collect() } else { Vec::new() };
            let cwd = match self.cwd {
                Cwd::Folder => ctx.folder.clone(),
                Cwd::ParentOfFirst => g.first().and_then(|i| i.path.parent()).map(Path::to_path_buf).unwrap_or_else(|| ctx.folder.clone()),
                Cwd::SingleFolderOrFolder => match ctx.items.as_slice() {
                    [one] if one.is_dir => one.path.clone(),
                    _ => ctx.folder.clone(),
                },
            };
            out.push(Invocation { argv, cwd, env });
        }
        Ok(out)
    }

    fn values(&self, code: Code, g: &[Item], ctx: &Context) -> Vec<OsString> {
        let parent = |i: &Item| i.path.parent().map(|p| p.as_os_str().to_owned()).unwrap_or_else(|| OsString::from("/"));
        match code {
            Code::Paths => g.iter().map(|i| i.path.clone().into_os_string()).collect(),
            Code::Path => g.first().map(|i| i.path.clone().into_os_string()).into_iter().collect(),
            Code::Folder => vec![ctx.folder.clone().into_os_string()],
            Code::Dir => g.first().map(parent).into_iter().collect(),
            Code::Dirs => g.iter().map(parent).collect(),
            Code::Name => g.first().map(|i| i.file_name().to_owned()).into_iter().collect(),
            Code::Names => g.iter().map(|i| i.file_name().to_owned()).collect(),
            Code::Uri => g.first().map(|i| crate::uri::file_uri(&i.path).into()).into_iter().collect(),
            Code::Uris => g.iter().map(|i| crate::uri::file_uri(&i.path).into()).collect(),
            Code::Icon => self.icon.iter().flat_map(|i| [OsString::from("--icon"), OsString::from(i)]).collect(),
            Code::Caption => vec![OsString::from(&self.caption)],
            Code::DesktopFile => self.desktop_file.iter().map(|p| p.clone().into_os_string()).collect(),
        }
    }
}

/// Lossy display of an argv, for logs and error details.
pub(crate) fn display_argv(argv: &[OsString]) -> String {
    argv.iter().map(|a| String::from_utf8_lossy(a.as_bytes()).into_owned()).map(|a| if a.contains(|c: char| c.is_whitespace() || "'\"\\$`".contains(c)) || a.is_empty() { sh_quote(&a) } else { a }).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Context, Item};
    use std::os::unix::ffi::OsStringExt;

    fn os(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    /// Run an invocation for real with `sh` and return its stdout, to prove what the program
    /// actually receives.
    fn run_capture(inv: &Invocation) -> String {
        let out = std::process::Command::new(&inv.argv[0]).args(&inv.argv[1..]).envs(inv.env.iter().map(|(k, v)| (k, v))).current_dir(&inv.cwd).output().unwrap();
        assert!(out.status.success(), "{inv:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    const NASTY: &[&str] = &["/t/a b.txt", "/t/it's \"q\".txt", "/t/new\nline", "/t/$(touch PWNED)", "/t/`touch PWNED`", "/t/$HOME;x", "/t/-rf", "/t/back\\slash"];

    fn nasty_ctx(dir: &Path) -> Context {
        let items = NASTY.iter().map(|p| Item::new(dir.join(&p[3..]), false, "text/plain")).collect();
        Context::selection(dir, items)
    }

    #[test]
    fn desktop_argv_form_and_per_item() {
        let t = CommandTemplate::command_line("gimp --new %F", Syntax::Desktop, Cwd::Folder).unwrap();
        assert!(!t.uses_shell() && !t.per_item());
        let ctx = Context::selection("/d", vec![Item::new("/d/a b.png", false, "image/png"), Item::new("/d/c", false, "image/png")]);
        let inv = t.invocations(&ctx).unwrap();
        assert_eq!(inv.len(), 1);
        assert_eq!(inv[0].argv, os(&["gimp", "--new", "/d/a b.png", "/d/c"]));
        let t = CommandTemplate::command_line("\"/opt/my app/bin\" --file=%f %i %c", Syntax::Desktop, Cwd::Folder).unwrap();
        let mut t = t;
        t.icon = Some("gimp".into());
        t.caption = "Edit".into();
        assert!(t.per_item());
        let inv = t.invocations(&ctx).unwrap();
        assert_eq!(inv.len(), 2);
        assert_eq!(inv[0].argv, os(&["/opt/my app/bin", "--file=/d/a b.png", "--icon", "gimp", "Edit"]));
        assert_eq!(inv[1].argv, os(&["/opt/my app/bin", "--file=/d/c", "--icon", "gimp", "Edit"]));
        let t = CommandTemplate::command_line("open %U %d %%", Syntax::Desktop, Cwd::Folder).unwrap();
        assert_eq!(t.invocations(&ctx).unwrap()[0].argv, os(&["open", "file:///d/a%20b.png", "file:///d/c", "%"]));
    }

    #[test]
    fn shell_form_quotes_by_context() {
        let ctx = Context::selection("/d", vec![Item::new("/d/a b", false, "text/plain"), Item::new("/d/c", false, "text/plain")]);
        let t = CommandTemplate::command_line("x %f \"in %f dq\" 'in %f sq' $(basename %f) `echo %n` | cat", Syntax::Thunar, Cwd::ParentOfFirst).unwrap();
        assert!(t.uses_shell());
        let inv = &t.invocations(&ctx).unwrap()[0];
        assert_eq!(inv.argv[2], OsString::from("x \"${1}\" \"in ${1} dq\" 'in '\"${1}\"' sq' $(basename \"${1}\") `echo \"${2}\"` | cat"));
        assert_eq!(inv.argv[3..], os(&["sh", "/d/a b", "a b"])[..]);
        assert_eq!(inv.cwd, PathBuf::from("/d"));
    }

    #[test]
    fn nasty_names_reach_programs_intact_in_every_form() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = nasty_ctx(dir.path());
        let expect: String = ctx.items.iter().map(|i| format!("<{}>", i.path.display())).collect();
        let forms = [
            (CommandTemplate::command_line("printf '<%%s>' %F", Syntax::Thunar, Cwd::Folder).unwrap(), "thunar argv"),
            (CommandTemplate::command_line("printf '<%%s>' %F | cat", Syntax::Thunar, Cwd::Folder).unwrap(), "thunar shell"),
            (CommandTemplate::command_line("for f in %F; do printf '<%%s>' \"$f\"; done", Syntax::Thunar, Cwd::Folder).unwrap(), "thunar loop"),
            (CommandTemplate::command_line("sh -c \"printf '<%%s>' %F\"", Syntax::Desktop, Cwd::Folder).unwrap(), "desktop nested dq"),
            (CommandTemplate::command_line("bash -c 'printf \"<%%s>\" %F' ", Syntax::Desktop, Cwd::Folder).unwrap(), "desktop nested sq"),
            (CommandTemplate::command_line("true; sh -c \"printf '<%%s>' %F\"", Syntax::Thunar, Cwd::Folder).unwrap(), "thunar nested in shell"),
            (CommandTemplate::command_line("printf '<%s>' %F", Syntax::Custom, Cwd::Folder).unwrap(), "custom"),
            (CommandTemplate::argv(&["sh".into(), "-c".into(), "printf '<%s>' {files}".into()], Cwd::Folder).unwrap(), "braces nested"),
            (CommandTemplate::argv(&["printf".into(), "<%s>".into(), "{files}".into()], Cwd::Folder).unwrap(), "braces argv"),
        ];
        for (t, what) in forms {
            for inv in t.invocations(&ctx).unwrap() {
                assert_eq!(run_capture(&inv), expect, "{what}: {inv:?}");
            }
        }
        // Per-file and inline substitutions.
        let t = CommandTemplate::command_line("sh -c \"printf '<%%s>' %f\"", Syntax::Desktop, Cwd::Folder).unwrap();
        let got: String = t.invocations(&ctx).unwrap().iter().map(run_capture).collect();
        assert_eq!(got, expect);
        let t = CommandTemplate::command_line("echo \"name: %n\" '%N'", Syntax::Thunar, Cwd::Folder).unwrap();
        let out = run_capture(&t.invocations(&ctx).unwrap()[0]);
        assert!(out.starts_with("name: a b.txt "), "{out}");
        assert!(!dir.path().join("PWNED").exists() && !Path::new("PWNED").exists());
    }

    #[test]
    fn non_utf8_names_pass_through() {
        let dir = tempfile::tempdir().unwrap();
        let name = OsString::from_vec(b"bad\xffname".to_vec());
        let ctx = Context::selection(dir.path(), vec![Item::new(dir.path().join(&name), false, "text/plain")]);
        let t = CommandTemplate::command_line("printf %%s %f | od -An -c", Syntax::Thunar, Cwd::Folder).unwrap();
        let inv = &t.invocations(&ctx).unwrap()[0];
        assert_eq!(inv.argv[4], dir.path().join(&name).into_os_string());
    }

    #[test]
    fn braces_rules() {
        assert!(CommandTemplate::argv(&["x".into(), "--in={files}".into()], Cwd::Folder).is_err());
        let t = CommandTemplate::argv(&["convert".into(), "{file}".into(), "{name}.png".into(), "{folder}".into()], Cwd::Folder).unwrap();
        assert!(t.per_item());
        let ctx = Context::selection("/d", vec![Item::new("/d/a.jpg", false, "image/jpeg"), Item::new("/d/b.jpg", false, "image/jpeg")]);
        let inv = t.invocations(&ctx).unwrap();
        assert_eq!(inv[1].argv, os(&["convert", "/d/b.jpg", "b.jpg.png", "/d"]));
        // Background: the folder is the target.
        let inv = t.invocations(&Context::background("/d/sub")).unwrap();
        assert_eq!(inv[0].argv, os(&["convert", "/d/sub", "sub.png", "/d/sub"]));
        // Unknown braces stay literal.
        let t = CommandTemplate::argv(&["find".into(), "{folder}".into(), "-exec".into(), "ls".into(), "{}".into(), ";".into()], Cwd::Folder).unwrap();
        assert_eq!(t.invocations(&Context::background("/d")).unwrap()[0].argv, os(&["find", "/d", "-exec", "ls", "{}", ";"]));
    }

    #[test]
    fn split_errors_and_meta() {
        assert!(CommandTemplate::command_line("echo 'oops", Syntax::Thunar, Cwd::Folder).is_err());
        assert!(CommandTemplate::command_line("   ", Syntax::Thunar, Cwd::Folder).is_err());
        for s in ["a > b", "a *.txt", "FOO=1 a", "~/bin/x", "a $HOME", "a \"$HOME\"", "a\nb"] {
            assert!(CommandTemplate::command_line(s, Syntax::Thunar, Cwd::Folder).unwrap().uses_shell(), "{s}");
        }
        for s in ["a --x=1 'b c' \"d\\\"e\"", "a \\$x"] {
            assert!(!CommandTemplate::command_line(s, Syntax::Thunar, Cwd::Folder).unwrap().uses_shell(), "{s}");
        }
    }
}
