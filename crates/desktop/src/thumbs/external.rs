//! External thumbnailers (`<data dir>/thumbnailers/*.thumbnailer`), as installed by Evince,
//! Totem, ffmpegthumbnailer, gnome-desktop and others. They run with a timeout, in a private
//! temporary directory, and inside a `bwrap` sandbox (no network, read-only system, only the
//! input file and the output directory visible) when bubblewrap is available and works.
//! All functions block.

use std::collections::HashSet;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use image::RgbaImage;

use crate::keyfile::KeyFile;

/// One `.thumbnailer` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalThumbnailer {
    /// File name without extension (first one found wins, like desktop file IDs).
    pub id: String,
    pub path: PathBuf,
    pub try_exec: Option<String>,
    /// Command with `%i %u %o %s %%` field codes.
    pub exec: String,
    pub mime_types: Vec<String>,
}

/// Parse a `.thumbnailer` file's text.
pub fn parse_thumbnailer(id: &str, path: &Path, text: &str) -> Option<ExternalThumbnailer> {
    let kf = KeyFile::parse(text);
    let g = kf.group("Thumbnailer Entry")?;
    Some(ExternalThumbnailer {
        id: id.to_string(),
        path: path.to_path_buf(),
        try_exec: g.string("TryExec").filter(|s| !s.is_empty()),
        exec: g.string("Exec").filter(|s| !s.is_empty())?,
        mime_types: g.list("MimeType"),
    })
}

/// All usable thumbnailers in `<dir>/thumbnailers` for each data directory, in priority
/// order. Entries whose `TryExec` or program is missing are skipped. Blocking I/O.
pub fn discover(data_dirs: &[PathBuf]) -> Vec<ExternalThumbnailer> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for d in data_dirs {
        let Ok(rd) = std::fs::read_dir(d.join("thumbnailers")) else { continue };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "thumbnailer")).collect();
        files.sort();
        for p in files {
            let id = p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if !seen.insert(id.clone()) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else { continue };
            let Some(t) = parse_thumbnailer(&id, &p, &text) else { continue };
            let prog_ok = crate::apps::exec::parse_exec(&t.exec).ok().and_then(|a| a.first().cloned()).is_some_and(|p| crate::xdg::find_executable(&p).is_some());
            let try_ok = t.try_exec.as_deref().is_none_or(|x| crate::xdg::find_executable(x).is_some());
            if prog_ok && try_ok {
                out.push(t);
            }
        }
    }
    out
}

/// The thumbnailer for `mime`: an exact (alias-resolved) match first, then one for a parent
/// type (never `application/octet-stream`).
pub fn find_for_mime<'a>(list: &'a [ExternalThumbnailer], mime: &str) -> Option<&'a ExternalThumbnailer> {
    let db = fsx::mime::MimeDb::get();
    let m = db.unalias(mime);
    let handles = |t: &ExternalThumbnailer, want: &str| t.mime_types.iter().any(|x| x == want || db.unalias(x) == want);
    if let Some(t) = list.iter().find(|t| handles(t, m)) {
        return Some(t);
    }
    db.ancestors(m).iter().filter(|a| a.as_str() != m && a.as_str() != fsx::mime::OCTET).find_map(|a| list.iter().find(|t| handles(t, a)))
}

/// Expand a thumbnailer command: `%i` input path, `%u` input URI, `%o` output path, `%s` size,
/// `%%` a percent sign.
pub fn expand_args(exec: &str, input: &str, uri: &str, output: &str, size: u32) -> Result<Vec<String>, String> {
    let args = crate::apps::exec::parse_exec(exec).map_err(|e| e.detail.unwrap_or(e.message))?;
    Ok(args
        .into_iter()
        .map(|a| {
            let mut s = String::new();
            let mut it = a.chars();
            while let Some(c) = it.next() {
                if c != '%' {
                    s.push(c);
                    continue;
                }
                match it.next() {
                    Some('i') => s.push_str(input),
                    Some('u') => s.push_str(uri),
                    Some('o') => s.push_str(output),
                    Some('s') => s.push_str(&size.to_string()),
                    Some('%') => s.push('%'),
                    Some(o) => {
                        s.push('%');
                        s.push(o);
                    }
                    None => s.push('%'),
                }
            }
            s
        })
        .collect())
}

/// A private (0700) temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> std::io::Result<TempDir> {
        let base = crate::xdg::XdgDirs::from_env().runtime_dir.filter(|d| d.is_dir()).unwrap_or_else(std::env::temp_dir);
        let template = CString::new(base.join("macsuite-thumb-XXXXXX").as_os_str().as_bytes()).map_err(std::io::Error::other)?;
        let mut buf = template.into_bytes_with_nul();
        // SAFETY: buf is a NUL-terminated, writable template as mkdtemp requires.
        let p = unsafe { libc::mkdtemp(buf.as_mut_ptr() as *mut libc::c_char) };
        if p.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        buf.pop();
        Ok(TempDir(PathBuf::from(std::ffi::OsStr::from_bytes(&buf))))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether bubblewrap is installed and can create a sandbox here (user namespaces may be
/// disabled). Checked once per process.
pub fn sandbox_available() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        let Some(bwrap) = crate::xdg::find_executable("bwrap") else { return false };
        crate::process::run(Command::new(bwrap).args(["--ro-bind", "/", "/", "--unshare-all", "--die-with-parent", "true"]), Duration::from_secs(5), None, None).is_ok_and(|o| o.status.success())
    })
}

fn sandbox_prefix(program: &Path, input: &Path, input_in: &str, out_dir: &Path) -> Vec<String> {
    let mut a: Vec<String> = ["--ro-bind", "/usr", "/usr", "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp"].iter().map(|s| s.to_string()).collect();
    for d in ["/bin", "/sbin", "/lib", "/lib32", "/lib64"] {
        let p = Path::new(d);
        if let Ok(target) = std::fs::read_link(p) {
            a.extend(["--symlink".into(), target.to_string_lossy().into_owned(), d.into()]);
        } else if p.is_dir() {
            a.extend(["--ro-bind".into(), d.into(), d.into()]);
        }
    }
    for d in ["/etc", "/opt", "/nix/store", "/gnu/store", "/run/current-system", "/var/cache/fontconfig"] {
        a.extend(["--ro-bind-try".into(), d.into(), d.into()]);
    }
    if let Some(dir) = program.parent().filter(|d| !d.starts_with("/usr")) {
        let d = dir.to_string_lossy().into_owned();
        a.extend(["--ro-bind-try".into(), d.clone(), d]);
    }
    a.extend(["--ro-bind".into(), input.to_string_lossy().into_owned(), input_in.into()]);
    a.extend(["--bind".into(), out_dir.to_string_lossy().into_owned(), "/tmp/out".into()]);
    a.extend(
        ["--unshare-all", "--die-with-parent", "--new-session", "--chdir", "/tmp", "--setenv", "HOME", "/tmp", "--setenv", "GIO_USE_VFS", "local", "--"].iter().map(|s| s.to_string()),
    );
    a
}

/// Run `t` for `input` and return the image it produced, shrunk to fit `size`.
pub fn run(t: &ExternalThumbnailer, input: &Path, uri: &str, size: u32, timeout: Duration, sandbox: bool, cancel: Option<&AtomicBool>) -> Result<RgbaImage, RunError> {
    let tmp = TempDir::new().map_err(|e| RunError::Failed(e.to_string()))?;
    let out_dir = tmp.0.join("out");
    std::fs::create_dir(&out_dir).map_err(|e| RunError::Failed(e.to_string()))?;
    let args0 = crate::apps::exec::parse_exec(&t.exec).map_err(|e| RunError::Failed(e.message))?;
    let program = crate::xdg::find_executable(&args0[0]).ok_or_else(|| RunError::Failed(format!("{} not found", args0[0])))?;
    let use_sandbox = sandbox && sandbox_available();
    let (argv, out_file) = if use_sandbox {
        let ext = input.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
        let input_in = format!("/tmp/input{ext}");
        let input_uri = crate::uri::path_to_uri(Path::new(&input_in));
        let mut args = expand_args(&t.exec, &input_in, &input_uri, "/tmp/out/thumbnail.png", size).map_err(RunError::Failed)?;
        args[0] = program.to_string_lossy().into_owned();
        let mut argv = vec![crate::xdg::find_executable("bwrap").map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "bwrap".into())];
        argv.extend(sandbox_prefix(&program, input, &input_in, &out_dir));
        argv.extend(args);
        (argv, out_dir.join("thumbnail.png"))
    } else {
        let out = out_dir.join("thumbnail.png");
        let mut args = expand_args(&t.exec, &input.to_string_lossy(), uri, &out.to_string_lossy(), size).map_err(RunError::Failed)?;
        args[0] = program.to_string_lossy().into_owned();
        (args, out)
    };
    let mut cmd = Command::new(&argv[0]);
    cmd.args(&argv[1..]).current_dir(&tmp.0).env("HOME", &tmp.0).env("TMPDIR", &tmp.0);
    let output = crate::process::run(&mut cmd, timeout, cancel, None).map_err(|e| match e.kind() {
        std::io::ErrorKind::Interrupted => RunError::Cancelled,
        std::io::ErrorKind::TimedOut => RunError::Failed(format!("{} timed out", t.id)),
        _ => RunError::Failed(e.to_string()),
    })?;
    if !output.status.success() {
        return Err(RunError::Failed(format!("{} failed ({}): {}", t.id, output.status, output.stderr_str())));
    }
    let img = super::generate::load_raster(&out_file).map_err(|e| RunError::Failed(format!("{}: unreadable output: {e}", t.id)))?;
    Ok(super::generate::fit(img, size))
}

/// Why an external thumbnailer produced nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    Cancelled,
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_expand() {
        let t = parse_thumbnailer("evince", Path::new("/x/evince.thumbnailer"), "[Thumbnailer Entry]\nTryExec=evince-thumbnailer\nExec=evince-thumbnailer -s %s %u %o\nMimeType=application/pdf;application/x-bzpdf;\n").unwrap();
        assert_eq!(t.mime_types, vec!["application/pdf", "application/x-bzpdf"]);
        assert_eq!(expand_args(&t.exec, "/a b.pdf", "file:///a%20b.pdf", "/o/t.png", 256).unwrap(), vec!["evince-thumbnailer", "-s", "256", "file:///a%20b.pdf", "/o/t.png"]);
        assert_eq!(expand_args("x %i 100%%", "/in", "", "", 1).unwrap(), vec!["x", "/in", "100%"]);
        assert!(parse_thumbnailer("x", Path::new("/x"), "[Thumbnailer Entry]\nMimeType=a/b;\n").is_none());
        let list = vec![t];
        assert!(find_for_mime(&list, "application/pdf").is_some());
        assert!(find_for_mime(&list, "video/mp4").is_none());
    }

    #[test]
    fn runs_a_thumbnailer() {
        // A thumbnailer script that copies a PNG fixture to the output.
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let fixture = t.path().join("fixture.png");
        RgbaImage::from_pixel(600, 300, image::Rgba([1, 2, 3, 255])).save(&fixture).unwrap();
        std::fs::create_dir_all(data.join("thumbnailers")).unwrap();
        std::fs::write(data.join("thumbnailers/copy.thumbnailer"), format!("[Thumbnailer Entry]\nExec=sh -c 'test -n \"$1\" && cp {} \"$2\"' sh %i %o\nMimeType=application/x-test-thing;\n", fixture.display())).unwrap();
        std::fs::write(data.join("thumbnailers/missing.thumbnailer"), "[Thumbnailer Entry]\nTryExec=definitely-not-installed-xyz\nExec=x %i %o\nMimeType=a/b;\n").unwrap();
        let found = discover(&[data]);
        assert_eq!(found.len(), 1);
        let input = t.path().join("thing.test");
        std::fs::write(&input, b"x").unwrap();
        let img = run(&found[0], &input, &crate::uri::path_to_uri(&input), 128, Duration::from_secs(20), false, None).unwrap();
        assert_eq!((img.width(), img.height()), (128, 64));

        // In the sandbox only the input and the output directory are visible.
        if sandbox_available() {
            let cp = ExternalThumbnailer { exec: "cp %i %o".into(), ..found[0].clone() };
            let img = run(&cp, &fixture, &crate::uri::path_to_uri(&fixture), 256, Duration::from_secs(20), true, None).unwrap();
            assert_eq!((img.width(), img.height()), (256, 128));
            let leak = ExternalThumbnailer { exec: format!("cp {} %o", fixture.display()), ..found[0].clone() };
            assert!(run(&leak, &input, "", 256, Duration::from_secs(20), true, None).is_err(), "other files are hidden");
        }

        let slow = ExternalThumbnailer { exec: "sleep 30".into(), ..found[0].clone() };
        let e = run(&slow, &input, "", 128, Duration::from_millis(200), false, None).unwrap_err();
        assert!(matches!(e, RunError::Failed(m) if m.contains("timed out")));
        let cancel = AtomicBool::new(true);
        assert_eq!(run(&slow, &input, "", 128, Duration::from_secs(30), false, Some(&cancel)).unwrap_err(), RunError::Cancelled);
    }
}
