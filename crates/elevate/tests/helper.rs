//! Exercise the actual one-shot helper as the test user. No polkit or session bus.
use elevate::{
    ErrorCode, Op, Request,
    protocol::{Event, PROTOCOL_VERSION},
};
use std::{
    ffi::OsString,
    fs,
    io::Write,
    os::unix::{
        ffi::OsStringExt,
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    },
    path::PathBuf,
    process::{Command, Stdio},
};

fn fixture() -> tempfile::TempDir {
    assert!(
        !rustix::process::geteuid().is_root(),
        "Run helper tests unprivileged."
    );
    tempfile::tempdir().unwrap()
}

fn invoke(input: &[u8], code: i32) -> Vec<Event> {
    let mut child = Command::new(env!("CARGO_BIN_EXE_macsuite-finder-helper"))
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    // The helper stops reading once a request is over the limit and exits, so writing the
    // rest of an oversized request can race its exit: a broken pipe is the expected outcome.
    match child.stdin.take().unwrap().write_all(input) {
        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => {}
        r => r.unwrap(),
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let events: Vec<Event> = output
        .stdout
        .split(|&b| b == b'\n')
        .filter(|l| !l.is_empty())
        .map(|l| serde_json::from_slice(l).unwrap())
        .collect();
    assert_eq!(
        events[0],
        Event::Started {
            version: PROTOCOL_VERSION
        }
    );
    assert!(
        events[1..events.len() - 1]
            .iter()
            .all(|e| matches!(e, Event::Progress(_)))
    );
    events
}

fn run(op: Op, code: i32, error: Option<ErrorCode>) -> Vec<PathBuf> {
    let mut bytes = serde_json::to_vec(&Request::new(op)).unwrap();
    bytes.push(b'\n');
    let mut events = invoke(&bytes, code);
    let Some(Event::Done {
        created,
        error: result,
    }) = events.pop()
    else {
        panic!("missing result")
    };
    assert_eq!(result.as_ref().map(|e| e.code), error, "{result:?}");
    created
}

#[test]
fn one_operation_only_and_never_execute_a_truncated_request() {
    let t = fixture();
    let request = |name: &str| {
        serde_json::to_string(&Request::new(Op::MakeDir {
            parent: t.path().into(),
            name: name.into(),
        }))
        .unwrap()
    };
    let first = request("First");
    let events = invoke(first.as_bytes(), 2);
    assert!(
        matches!(events.last(),Some(Event::Done{error:Some(e),..}) if e.code == ErrorCode::InvalidRequest)
    );
    assert!(!t.path().join("First").exists());
    invoke(format!("{first}\n{}\n", request("Second")).as_bytes(), 0);
    assert!(t.path().join("First").is_dir());
    assert!(!t.path().join("Second").exists());
}

#[test]
fn file_lifecycle_and_no_overwrite() {
    let t = fixture();
    let dir = t.path().join("Archive");
    let mkdir = || Op::MakeDir {
        parent: t.path().into(),
        name: "Archive".into(),
    };
    assert_eq!(run(mkdir(), 0, None), std::slice::from_ref(&dir));
    run(mkdir(), 1, Some(ErrorCode::AlreadyExists));
    let a = t.path().join("A");
    let b = t.path().join("B");
    fs::write(&a, "original").unwrap();
    fs::write(&b, "keep").unwrap();
    run(
        Op::Rename {
            path: a.clone(),
            new_name: "B".into(),
        },
        1,
        Some(ErrorCode::AlreadyExists),
    );
    assert_eq!(fs::read(&b).unwrap(), b"keep");
    let dest = dir.join("A");
    assert_eq!(
        run(
            Op::Move {
                srcs: vec![a.clone()],
                dest_dir: dir.clone()
            },
            0,
            None
        ),
        std::slice::from_ref(&dest)
    );
    assert!(!a.exists());
    let name = OsString::from_vec(vec![0xff, b'x']);
    let renamed = dir.join(&name);
    assert_eq!(
        run(
            Op::Rename {
                path: dest,
                new_name: name
            },
            0,
            None
        ),
        std::slice::from_ref(&renamed)
    );
    assert_eq!(fs::read(&renamed).unwrap(), b"original");
    run(
        Op::SetMode {
            path: renamed.clone(),
            mode: 0o640,
        },
        0,
        None,
    );
    assert_eq!(
        fs::metadata(&renamed).unwrap().permissions().mode() & 0o777,
        0o640
    );
    run(
        Op::Delete {
            paths: vec![dir.clone()],
        },
        0,
        None,
    );
    assert!(!dir.exists());
    assert_eq!(fs::read(b).unwrap(), b"keep");
}

#[test]
fn copy_tree_preserves_a_link_as_a_link_and_rejects_collisions() {
    let t = fixture();
    let source = t.path().join("Photos");
    let dest = t.path().join("Backup");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(source.join("Item"), b"sample").unwrap();
    symlink("Item", source.join("Link")).unwrap();
    let copy = || Op::Copy {
        srcs: vec![source.clone()],
        dest_dir: dest.clone(),
    };
    assert_eq!(run(copy(), 0, None), [dest.join("Photos")]);
    assert_eq!(
        fs::read_link(dest.join("Photos/Link")).unwrap(),
        PathBuf::from("Item")
    );
    fs::write(source.join("Item"), b"changed").unwrap();
    run(copy(), 1, Some(ErrorCode::AlreadyExists));
    assert_eq!(fs::read(dest.join("Photos/Item")).unwrap(), b"sample");
}

#[test]
fn symlink_parent_is_never_followed() {
    let t = fixture();
    let target = t.path().join("Target");
    let link = t.path().join("Alias");
    fs::create_dir(&target).unwrap();
    symlink(&target, &link).unwrap();
    fs::write(target.join("keep"), b"untouched").unwrap();
    let op = Op::Delete {
        paths: vec![link.join("keep")],
    };
    assert_eq!(elevate::prepare(&Request::new(op.clone())).unwrap().op, op);
    run(op, 1, Some(ErrorCode::SymlinkInPath));
    run(
        Op::SetMode {
            path: link.clone(),
            mode: 0o600,
        },
        1,
        Some(ErrorCode::Unsupported),
    );
    run(
        Op::Delete {
            paths: vec![link.clone()],
        },
        0,
        None,
    );
    assert!(!link.is_symlink());
    assert_eq!(fs::read(target.join("keep")).unwrap(), b"untouched");
}

#[test]
fn unsupported_special_files_leave_no_partial_destination() {
    let t = fixture();
    let source = t.path().join("Source");
    let dest = t.path().join("Destination");
    fs::create_dir(&source).unwrap();
    fs::create_dir(&dest).unwrap();
    fs::write(source.join("A"), b"sample").unwrap();
    let _socket = UnixListener::bind(source.join("B")).unwrap();
    run(
        Op::Copy {
            srcs: vec![source.clone()],
            dest_dir: dest.clone(),
        },
        1,
        Some(ErrorCode::Unsupported),
    );
    assert!(!dest.join("Source").exists());
    assert_eq!(fs::read(source.join("A")).unwrap(), b"sample");
}

#[test]
fn every_validation_refusal_touches_nothing() {
    let t = fixture();
    let keep = t.path().join("keep");
    fs::write(&keep, b"x").unwrap();
    let base = t.path().to_path_buf();
    let cases: Vec<(Op, ErrorCode)> = vec![
        (Op::Delete { paths: vec!["relative/path".into()] }, ErrorCode::InvalidPath),
        (Op::Delete { paths: vec![base.join("a/../keep")] }, ErrorCode::InvalidPath),
        (Op::Delete { paths: vec![base.join("./keep")] }, ErrorCode::InvalidPath),
        (Op::Delete { paths: vec![PathBuf::from(format!("{}//keep", base.display()))] }, ErrorCode::InvalidPath),
        (Op::Delete { paths: vec![] }, ErrorCode::InvalidRequest),
        (Op::Delete { paths: vec!["/".into()] }, ErrorCode::ProtectedPath),
        (Op::Delete { paths: vec!["/proc".into()] }, ErrorCode::ProtectedPath),
        (Op::SetMode { path: "/sys/kernel".into(), mode: 0o644 }, ErrorCode::ProtectedPath),
        (Op::SetOwner { path: "/dev/null".into(), uid: Some(0), gid: None }, ErrorCode::ProtectedPath),
        (Op::Delete { paths: vec!["/boot/efi".into()] }, ErrorCode::ProtectedPath),
        (Op::Delete { paths: vec!["/usr".into()] }, ErrorCode::ProtectedPath),
        (Op::Copy { srcs: vec![base.clone()], dest_dir: base.join("inner") }, ErrorCode::IntoItself),
        (Op::Rename { path: keep.clone(), new_name: "a/b".into() }, ErrorCode::InvalidName),
        (Op::Rename { path: keep.clone(), new_name: "..".into() }, ErrorCode::InvalidName),
        (Op::MakeDir { parent: base.clone(), name: "".into() }, ErrorCode::InvalidName),
        (Op::SetMode { path: keep.clone(), mode: 0o17777 }, ErrorCode::InvalidRequest),
        (Op::SetOwner { path: keep.clone(), uid: None, gid: None }, ErrorCode::InvalidRequest),
    ];
    for (op, code) in cases {
        run(op, 2, Some(code));
    }
    assert_eq!(fs::read(&keep).unwrap(), b"x");
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 1);
}

#[test]
fn malformed_oversized_and_wrong_version_input() {
    let t = fixture();
    let code_of = |events: &[Event]| match events.last() {
        Some(Event::Done { error: Some(e), created }) if created.is_empty() => e.code,
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(code_of(&invoke(b"not json\n", 2)), ErrorCode::InvalidRequest);
    assert_eq!(code_of(&invoke(b"\n", 2)), ErrorCode::InvalidRequest);
    assert_eq!(code_of(&invoke(b"", 2)), ErrorCode::InvalidRequest);
    assert_eq!(code_of(&invoke(br#"{"version":1,"op":{"write":{"path":"/tmp/x"}}}"#.as_slice().iter().chain(b"\n").copied().collect::<Vec<_>>().as_slice(), 2)), ErrorCode::InvalidRequest);
    let wrong = format!("{{\"version\":99,\"op\":{{\"make_dir\":{{\"parent\":\"{}\",\"name\":\"X\"}}}}}}\n", t.path().display());
    assert_eq!(code_of(&invoke(wrong.as_bytes(), 2)), ErrorCode::UnsupportedVersion);
    let mut big = vec![b' '; elevate::protocol::MAX_REQUEST_BYTES + 10];
    big.push(b'\n');
    assert_eq!(code_of(&invoke(&big, 2)), ErrorCode::RequestTooLarge);
    assert_eq!(fs::read_dir(t.path()).unwrap().count(), 0);
}

#[test]
fn set_owner_to_self_and_missing_items() {
    let t = fixture();
    let f = t.path().join("file");
    fs::write(&f, b"x").unwrap();
    let uid = rustix::process::getuid().as_raw();
    let gid = rustix::process::getgid().as_raw();
    run(Op::SetOwner { path: f.clone(), uid: Some(uid), gid: Some(gid) }, 0, None);
    // Changing to another user needs privileges the test doesn't have.
    run(Op::SetOwner { path: f.clone(), uid: Some(0), gid: None }, 1, Some(ErrorCode::PermissionDenied));
    run(Op::SetMode { path: t.path().join("missing"), mode: 0o600 }, 1, Some(ErrorCode::NotFound));
    run(Op::Delete { paths: vec![t.path().join("missing")] }, 1, Some(ErrorCode::NotFound));
    run(Op::Copy { srcs: vec![f.clone()], dest_dir: t.path().join("missing") }, 1, Some(ErrorCode::NotFound));
    assert_eq!(fs::read(&f).unwrap(), b"x");
}

#[test]
fn swapped_in_symlink_directory_is_refused_by_copy_and_move() {
    // A folder in the source path replaced by a link (the classic swap) is refused.
    let t = fixture();
    let real = t.path().join("real");
    fs::create_dir(&real).unwrap();
    fs::write(real.join("secret"), b"s").unwrap();
    let dest = t.path().join("dest");
    fs::create_dir(&dest).unwrap();
    let staged = t.path().join("staged");
    fs::create_dir(&staged).unwrap();
    fs::write(staged.join("secret"), b"ok").unwrap();
    fs::remove_dir_all(&staged).unwrap();
    symlink(&real, &staged).unwrap();
    for op in [
        Op::Copy { srcs: vec![staged.join("secret")], dest_dir: dest.clone() },
        Op::Move { srcs: vec![staged.join("secret")], dest_dir: dest.clone() },
        Op::Copy { srcs: vec![real.join("secret")], dest_dir: staged.clone() },
    ] {
        run(op, 1, Some(ErrorCode::SymlinkInPath));
    }
    assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
    assert_eq!(fs::read(real.join("secret")).unwrap(), b"s");
}
