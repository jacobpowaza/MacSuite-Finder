//! FileChooser backend tests on a private bus with an auto-answering fake UI.

mod common;

use std::collections::HashMap;
use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use portal::{
    BackendOptions, ChooserKind, ChooserReply, ChooserRequest, ChooserUi, FileFilter,
    FilterPattern, PORTAL_BUS_NAME, PORTAL_FRONTEND_NAME, PORTAL_OBJECT_PATH, Picked, PortalError,
    PortalHandle, RequestId,
};
use zbus::{Connection, ObjectPath, OwnedVariant, Variant};

#[zbus::proxy(
    interface = "org.freedesktop.impl.portal.FileChooser",
    default_service = "org.freedesktop.impl.portal.desktop.macsuite",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait FileChooser {
    fn open_file(
        &self,
        handle: &ObjectPath<'_>,
        app_id: &str,
        parent_window: &str,
        title: &str,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<(u32, HashMap<String, OwnedVariant>)>;

    fn save_file(
        &self,
        handle: &ObjectPath<'_>,
        app_id: &str,
        parent_window: &str,
        title: &str,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<(u32, HashMap<String, OwnedVariant>)>;

    fn save_files(
        &self,
        handle: &ObjectPath<'_>,
        app_id: &str,
        parent_window: &str,
        title: &str,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<(u32, HashMap<String, OwnedVariant>)>;

    #[zbus(property, name = "version")]
    fn version(&self) -> zbus::Result<u32>;
}

/// What the fake UI does with a request.
enum Answer {
    Pick(Picked),
    Cancel,
    /// Keep the reply unanswered (for Close / disconnect tests).
    Hold,
}

type Script = Box<dyn Fn(&ChooserRequest) -> Answer + Send + Sync>;

struct FakeUi {
    script: Script,
    seen: Mutex<Vec<ChooserRequest>>,
    held: Mutex<Vec<ChooserReply>>,
    opened: async_channel::Sender<RequestId>,
    cancelled: std::sync::mpsc::Sender<RequestId>,
}

impl ChooserUi for FakeUi {
    fn open(&self, request: ChooserRequest, reply: ChooserReply) {
        let answer = (self.script)(&request);
        let id = request.id.clone();
        self.seen.lock().unwrap().push(request);
        match answer {
            Answer::Pick(p) => reply.picked(p),
            Answer::Cancel => reply.cancelled(),
            Answer::Hold => self.held.lock().unwrap().push(reply),
        }
        let _ = self.opened.try_send(id);
    }

    fn cancel(&self, id: &RequestId) {
        let _ = self.cancelled.send(id.clone());
    }
}

struct Fixture {
    ui: std::sync::Arc<FakeUi>,
    opened: async_channel::Receiver<RequestId>,
    cancelled: std::sync::mpsc::Receiver<RequestId>,
    _handle: PortalHandle,
}

fn start(bus: &common::PrivateBus, require_frontend: bool, script: Script) -> Fixture {
    let (opened_tx, opened) = async_channel::unbounded();
    let (cancelled_tx, cancelled) = std::sync::mpsc::channel();
    let ui = std::sync::Arc::new(FakeUi {
        script,
        seen: Mutex::new(Vec::new()),
        held: Mutex::new(Vec::new()),
        opened: opened_tx,
        cancelled: cancelled_tx,
    });
    let handle = portal::run_portal_backend_with(
        ui.clone(),
        BackendOptions {
            bus: bus.bus(),
            require_frontend_caller: require_frontend,
            ..BackendOptions::default()
        },
    )
    .expect("start backend");
    assert_eq!(handle.bus_name(), PORTAL_BUS_NAME);
    Fixture {
        ui,
        opened,
        cancelled,
        _handle: handle,
    }
}

/// A client connection that owns the frontend name, as xdg-desktop-portal would.
async fn frontend(bus: &common::PrivateBus) -> (Connection, FileChooserProxy<'static>) {
    let conn = bus.connect().await;
    conn.request_name(PORTAL_FRONTEND_NAME)
        .await
        .expect("own frontend name");
    let proxy = FileChooserProxy::new(&conn).await.expect("proxy");
    (conn, proxy)
}

fn handle(n: u32) -> ObjectPath<'static> {
    ObjectPath::try_from(format!("/org/freedesktop/portal/desktop/request/1_42/t{n}")).unwrap()
}

fn images() -> FileFilter {
    FileFilter {
        name: "Images".into(),
        patterns: vec![
            FilterPattern::Glob("*.png".into()),
            FilterPattern::MimeType("image/jpeg".into()),
        ],
    }
}

fn text() -> FileFilter {
    FileFilter {
        name: "Text".into(),
        patterns: vec![FilterPattern::Glob("*.txt".into())],
    }
}

fn wire(f: &FileFilter) -> (String, Vec<(u32, String)>) {
    let patterns = f
        .patterns
        .iter()
        .map(|p| match p {
            FilterPattern::Glob(g) => (0, g.clone()),
            FilterPattern::MimeType(m) => (1, m.clone()),
        })
        .collect();
    (f.name.clone(), patterns)
}

type ChoiceWire = (String, String, Vec<(String, String)>, String);

fn choices() -> Vec<ChoiceWire> {
    vec![
        (
            "encoding".into(),
            "Encoding".into(),
            vec![
                ("utf8".into(), "UTF-8".into()),
                ("latin1".into(), "Western".into()),
            ],
            "utf8".into(),
        ),
        (
            "readonly".into(),
            "Open read-only".into(),
            vec![],
            "false".into(),
        ),
    ]
}

fn uris(results: &HashMap<String, OwnedVariant>) -> Vec<String> {
    match results.get("uris") {
        Some(v) => Vec::<String>::try_from(v.try_clone().unwrap()).expect("uris is as"),
        None => Vec::new(),
    }
}

fn result_choices(results: &HashMap<String, OwnedVariant>) -> Vec<(String, String)> {
    Vec::<(String, String)>::try_from(results["choices"].try_clone().unwrap()).expect("a(ss)")
}

fn result_filter(results: &HashMap<String, OwnedVariant>) -> Option<(String, Vec<(u32, String)>)> {
    results.get("current_filter").map(|v| {
        <(String, Vec<(u32, String)>)>::try_from(v.try_clone().unwrap()).expect("(sa(us))")
    })
}

#[test]
fn open_file_round_trips_options_and_results() {
    let bus = private_bus!();
    let fx = start(
        &bus,
        true,
        Box::new(|req| {
            Answer::Pick(
                Picked::paths([Path::new("/tmp/a b.png"), Path::new("/tmp/c#1.jpg")])
                    .unwrap()
                    .with_choice("encoding", "latin1")
                    .with_choice("readonly", "true")
                    .with_current_filter(req.options.filters[0].clone()),
            )
        }),
    );
    zbus::block_on(async {
        let (_conn, proxy) = frontend(&bus).await;
        assert_eq!(proxy.version().await.unwrap(), 4);
        let mut opts: HashMap<&str, Variant<'_>> = HashMap::new();
        opts.insert("handle_token", Variant::from("t1"));
        opts.insert("accept_label", Variant::from("_Import"));
        opts.insert("modal", Variant::from(false));
        opts.insert("multiple", Variant::from(true));
        opts.insert(
            "filters",
            Variant::from(vec![wire(&images()), wire(&text())]),
        );
        opts.insert("current_filter", Variant::from(wire(&text())));
        opts.insert("choices", Variant::from(choices()));
        opts.insert("current_folder", Variant::from(b"/tmp/start\0".to_vec()));
        let (response, results) = proxy
            .open_file(
                &handle(1),
                "org.example.Viewer",
                "wayland:abc",
                "Import",
                opts,
            )
            .await
            .unwrap();
        assert_eq!(response, 0);
        assert_eq!(
            uris(&results),
            vec!["file:///tmp/a%20b.png", "file:///tmp/c%231.jpg"]
        );
        assert_eq!(
            result_choices(&results),
            vec![
                ("encoding".to_owned(), "latin1".to_owned()),
                ("readonly".to_owned(), "true".to_owned())
            ]
        );
        assert_eq!(result_filter(&results), Some(wire(&images())));
    });

    let seen = fx.ui.seen.lock().unwrap();
    let req = &seen[0];
    assert_eq!(req.kind, ChooserKind::Open);
    assert_eq!(req.app_id, "org.example.Viewer");
    assert_eq!(req.title, "Import");
    assert_eq!(req.parent.wayland_handle(), Some("abc"));
    assert_eq!(req.id.as_str(), handle(1).as_str());
    let o = &req.options;
    assert_eq!(o.handle_token.as_deref(), Some("t1"));
    assert_eq!(o.accept_label.as_deref(), Some("_Import"));
    assert!(!o.modal && o.multiple && !o.directory);
    assert_eq!(o.filters, vec![images(), text()]);
    assert_eq!(o.current_filter, Some(text()));
    assert_eq!(o.choices.len(), 2);
    assert_eq!(o.choices[0].options.len(), 2);
    assert!(o.choices[1].is_checkbox());
    assert_eq!(o.current_folder, Some(PathBuf::from("/tmp/start")));
}

#[test]
fn open_directory_with_defaults_reports_initial_choices() {
    let bus = private_bus!();
    let fx = start(
        &bus,
        true,
        Box::new(|_| Answer::Pick(Picked::uris(["file:///home/user/Projects"]))),
    );
    zbus::block_on(async {
        let (_conn, proxy) = frontend(&bus).await;
        let mut opts: HashMap<&str, Variant<'_>> = HashMap::new();
        opts.insert("directory", Variant::from(true));
        opts.insert("choices", Variant::from(choices()));
        let (response, results) = proxy
            .open_file(&handle(2), "", "x11:3a00007", "Choose Folder", opts)
            .await
            .unwrap();
        assert_eq!(response, 0);
        assert_eq!(uris(&results), vec!["file:///home/user/Projects"]);
        // Untouched choices come back with their initial values.
        assert_eq!(
            result_choices(&results),
            vec![
                ("encoding".to_owned(), "utf8".to_owned()),
                ("readonly".to_owned(), "false".to_owned())
            ]
        );
        assert_eq!(result_filter(&results), None);
    });
    let seen = fx.ui.seen.lock().unwrap();
    assert!(seen[0].options.directory && seen[0].options.modal && !seen[0].options.multiple);
    assert_eq!(seen[0].parent.x11_window(), Some(0x3a00007));
}

#[test]
fn save_file_passes_byte_paths_through() {
    let bus = private_bus!();
    let fx = start(
        &bus,
        true,
        Box::new(|req| {
            let folder = req.options.current_folder.clone().unwrap();
            let name = req.options.current_name.clone().unwrap();
            Answer::Pick(
                Picked::paths([folder.join(name)])
                    .unwrap()
                    .with_current_filter(text()),
            )
        }),
    );
    let odd_file: &[u8] = b"/tmp/docs/\xff\xfeold.txt\0";
    zbus::block_on(async {
        let (_conn, proxy) = frontend(&bus).await;
        let mut opts: HashMap<&str, Variant<'_>> = HashMap::new();
        opts.insert("current_name", Variant::from("Report 1.txt"));
        opts.insert("current_folder", Variant::from(b"/tmp/docs\0".to_vec()));
        opts.insert("current_file", Variant::from(odd_file.to_vec()));
        opts.insert("filters", Variant::from(vec![wire(&text())]));
        opts.insert("multiple", Variant::from(true));
        let (response, results) = proxy
            .save_file(&handle(3), "org.example.Editor", "", "Save As", opts)
            .await
            .unwrap();
        assert_eq!(response, 0);
        assert_eq!(uris(&results), vec!["file:///tmp/docs/Report%201.txt"]);
        assert_eq!(result_filter(&results), Some(wire(&text())));
    });
    let seen = fx.ui.seen.lock().unwrap();
    let o = &seen[0].options;
    assert_eq!(seen[0].kind, ChooserKind::Save);
    assert!(!o.multiple, "multiple does not apply to SaveFile");
    assert_eq!(
        o.current_file.as_ref().unwrap().as_os_str().as_bytes(),
        &odd_file[..odd_file.len() - 1]
    );
}

#[test]
fn save_files_returns_one_uri_per_file() {
    let bus = private_bus!();
    let fx = start(
        &bus,
        true,
        Box::new(|req| {
            let uris = req
                .options
                .save_files_uris(Path::new("/tmp/export"))
                .unwrap();
            Answer::Pick(Picked::uris(uris).with_choice("overwrite", "true"))
        }),
    );
    zbus::block_on(async {
        let (_conn, proxy) = frontend(&bus).await;
        let names: Vec<OsString> = vec!["one.txt".into(), "two words.txt".into()];
        let mut opts: HashMap<&str, Variant<'_>> = HashMap::new();
        opts.insert("files", Variant::from(portal::encode_file_names(&names)));
        opts.insert(
            "choices",
            Variant::from(vec![(
                "overwrite".to_owned(),
                "Overwrite".to_owned(),
                Vec::<(String, String)>::new(),
                String::new(),
            )]),
        );
        let (response, results) = proxy
            .save_files(&handle(4), "org.example.Mail", "", "Save Attachments", opts)
            .await
            .unwrap();
        assert_eq!(response, 0);
        assert_eq!(
            uris(&results),
            vec![
                "file:///tmp/export/one.txt",
                "file:///tmp/export/two%20words.txt"
            ]
        );
        assert_eq!(
            result_choices(&results),
            vec![("overwrite".to_owned(), "true".to_owned())]
        );
        assert!(!results.contains_key("current_filter"));
    });
    assert_eq!(fx.ui.seen.lock().unwrap()[0].options.files.len(), 2);
}

#[test]
fn user_cancel_and_invalid_results() {
    let bus = private_bus!();
    let _fx = start(
        &bus,
        true,
        Box::new(|req| match req.title.as_str() {
            "cancel" => Answer::Cancel,
            "remote" => Answer::Pick(Picked::uris(["sftp://host/file"])),
            "escape" => Answer::Pick(Picked::uris(["file:///tmp/../etc/passwd"])),
            "two" => Answer::Pick(Picked::uris(["file:///a", "file:///b"])),
            _ => Answer::Pick(Picked::default()),
        }),
    );
    zbus::block_on(async {
        let (_conn, proxy) = frontend(&bus).await;
        let (r, results) = proxy
            .open_file(&handle(5), "", "", "cancel", HashMap::new())
            .await
            .unwrap();
        assert_eq!(r, 1);
        assert!(uris(&results).is_empty());
        for (n, title) in ["remote", "escape", "two", "empty"].into_iter().enumerate() {
            let (r, results) = proxy
                .open_file(&handle(10 + n as u32), "", "", title, HashMap::new())
                .await
                .unwrap();
            assert_eq!(r, 2, "{title}");
            assert!(uris(&results).is_empty(), "{title}");
        }
    });
}

#[test]
fn request_close_cancels_the_chooser() {
    let bus = private_bus!();
    let fx = start(&bus, true, Box::new(|_| Answer::Hold));
    zbus::block_on(async {
        let (conn, proxy) = frontend(&bus).await;
        let h = handle(20);
        let call = proxy.open_file(&h, "org.example.App", "", "Open", HashMap::new());
        let close = async {
            let id = fx.opened.recv().await.unwrap();
            assert_eq!(id.as_str(), h.as_str());
            // A different peer may not close someone else's request.
            let intruder = bus.connect().await;
            let err = intruder
                .call_method(
                    Some(PORTAL_BUS_NAME),
                    h.as_str(),
                    Some("org.freedesktop.impl.portal.Request"),
                    "Close",
                    &(),
                )
                .await
                .unwrap_err();
            assert!(
                matches!(err, zbus::Error::FDO(ref e) if matches!(**e, zbus::fdo::Error::AccessDenied(_))),
                "{err:?}"
            );
            conn.call_method(
                Some(PORTAL_BUS_NAME),
                h.as_str(),
                Some("org.freedesktop.impl.portal.Request"),
                "Close",
                &(),
            )
            .await
            .unwrap();
        };
        let ((response, results), ()) =
            futures_lite::future::zip(async { call.await.unwrap() }, close).await;
        assert_eq!(response, 1);
        assert!(results.is_empty());
        // The Request object is gone once the call has returned.
        let gone = conn
            .call_method(
                Some(PORTAL_BUS_NAME),
                h.as_str(),
                Some("org.freedesktop.impl.portal.Request"),
                "Close",
                &(),
            )
            .await;
        assert!(gone.is_err());
    });
    let cancelled = fx.cancelled.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(cancelled.as_str(), handle(20).as_str());
    // Answering after the close is harmless.
    for reply in fx.ui.held.lock().unwrap().drain(..) {
        assert!(reply.is_closed());
        reply.picked(Picked::uris(["file:///late"]));
    }
}

#[test]
fn caller_disconnect_cancels_the_chooser() {
    let bus = private_bus!();
    let fx = start(&bus, false, Box::new(|_| Answer::Hold));
    zbus::block_on(async {
        let conn = bus.connect().await;
        {
            let proxy = FileChooserProxy::new(&conn).await.unwrap();
            let h = handle(30);
            let call = proxy.open_file(&h, "", "", "Open", HashMap::new());
            let wait = async {
                fx.opened.recv().await.unwrap();
            };
            futures_lite::future::or(async { call.await.map(|_| ()).unwrap() }, wait).await;
        }
        conn.close().await.unwrap();
    });
    let cancelled = fx.cancelled.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(cancelled.as_str(), handle(30).as_str());
}

#[test]
fn only_the_frontend_may_call() {
    let bus = private_bus!();
    let fx = start(&bus, true, Box::new(|_| Answer::Cancel));
    zbus::block_on(async {
        let conn = bus.connect().await;
        let proxy = FileChooserProxy::new(&conn).await.unwrap();
        let err = proxy
            .open_file(&handle(40), "org.spoofed.App", "", "Open", HashMap::new())
            .await
            .unwrap_err();
        assert!(
            matches!(err, zbus::Error::FDO(ref e) if matches!(**e, zbus::fdo::Error::AccessDenied(_))),
            "{err:?}"
        );
    });
    assert!(fx.ui.seen.lock().unwrap().is_empty());
}

#[test]
fn second_backend_cannot_take_the_name() {
    let bus = private_bus!();
    let _fx = start(&bus, true, Box::new(|_| Answer::Cancel));
    let ui = portal::ChannelUi::new(|| {}).0;
    let err = portal::run_portal_backend_with(
        ui,
        BackendOptions {
            bus: bus.bus(),
            ..BackendOptions::default()
        },
    )
    .unwrap_err();
    assert!(
        matches!(err, PortalError::NameTaken(ref n) if n == PORTAL_BUS_NAME),
        "{err:?}"
    );
    let _ = PORTAL_OBJECT_PATH;
}

#[test]
fn channel_ui_delivers_events() {
    let bus = private_bus!();
    let (ui, events) = portal::ChannelUi::new(|| {});
    let _handle = portal::run_portal_backend_with(
        ui,
        BackendOptions {
            bus: bus.bus(),
            ..BackendOptions::default()
        },
    )
    .unwrap();
    // The "UI thread": answers every request with a fixed file.
    let ui_thread = std::thread::spawn(move || {
        while let Ok(event) = events.recv_timeout(Duration::from_secs(10)) {
            if let portal::ChooserEvent::Open(req, reply) = event {
                assert_eq!(req.title, "Pick");
                reply.picked(Picked::uris(["file:///tmp/chosen.txt"]));
                break;
            }
        }
    });
    zbus::block_on(async {
        let (_conn, proxy) = frontend(&bus).await;
        let (r, results) = proxy
            .open_file(&handle(50), "", "", "Pick", HashMap::new())
            .await
            .unwrap();
        assert_eq!(r, 0);
        assert_eq!(uris(&results), vec!["file:///tmp/chosen.txt"]);
    });
    ui_thread.join().unwrap();
}
