//! FileManager1 and single-instance tests on a private bus.

mod common;

use std::sync::{Arc, Mutex};

use portal::{
    APP_ID, APP_OBJECT_PATH, ApplicationHandler, Bus, FILE_MANAGER_BUS_NAME,
    FILE_MANAGER_OBJECT_PATH, FileManagerClaim, FileManagerHandler, FileManagerStatus, Instance,
    LaunchRequest, PlatformData, SingleInstance,
};
use zbus::OwnedVariant;

#[derive(Default)]
struct RecordingFm {
    calls: Mutex<Vec<(String, Vec<String>, String)>>,
}

impl FileManagerHandler for RecordingFm {
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        self.calls
            .lock()
            .unwrap()
            .push(("folders".into(), uris, startup_id));
    }
    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        self.calls
            .lock()
            .unwrap()
            .push(("items".into(), uris, startup_id));
    }
    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        self.calls
            .lock()
            .unwrap()
            .push(("properties".into(), uris, startup_id));
    }
}

async fn owner_of(conn: &zbus::Connection, name: &str) -> Option<String> {
    let dbus = zbus::fdo::DBusProxy::new(conn).await.unwrap();
    dbus.get_name_owner(name.try_into().unwrap())
        .await
        .ok()
        .map(|o| o.to_string())
}

#[test]
fn file_manager_calls_reach_the_handler() {
    let bus = private_bus!();
    let fm = Arc::new(RecordingFm::default());
    let handle =
        portal::run_file_manager_service(fm.clone(), FileManagerClaim::IfUnowned, bus.bus())
            .unwrap();
    assert_eq!(handle.status(), FileManagerStatus::Owner);
    zbus::block_on(async {
        let conn = bus.connect().await;
        for (method, uris, id) in [
            ("ShowFolders", vec!["file:///tmp"], "s1"),
            (
                "ShowItems",
                vec!["file:///tmp/a.txt", "file:///tmp/b%20c.txt"],
                "s2",
            ),
            ("ShowItemProperties", vec!["file:///tmp/a.txt"], ""),
        ] {
            conn.call_method(
                Some(FILE_MANAGER_BUS_NAME),
                FILE_MANAGER_OBJECT_PATH,
                Some("org.freedesktop.FileManager1"),
                method,
                &(uris, id),
            )
            .await
            .unwrap();
        }
    });
    let calls = fm.calls.lock().unwrap();
    assert_eq!(
        *calls,
        vec![
            (
                "folders".to_owned(),
                vec!["file:///tmp".to_owned()],
                "s1".to_owned()
            ),
            (
                "items".to_owned(),
                vec![
                    "file:///tmp/a.txt".to_owned(),
                    "file:///tmp/b%20c.txt".to_owned()
                ],
                "s2".to_owned()
            ),
            (
                "properties".to_owned(),
                vec!["file:///tmp/a.txt".to_owned()],
                String::new()
            ),
        ]
    );
}

#[test]
fn file_manager_claim_policies() {
    let bus = private_bus!();
    zbus::block_on(async {
        // Another file manager owns the name and does not allow replacement.
        let other = bus.connect().await;
        other
            .request_name_with_flags(
                FILE_MANAGER_BUS_NAME,
                zbus::fdo::RequestNameFlags::DO_NOT_QUEUE,
            )
            .await
            .unwrap();
        let other_id = other.unique_name().unwrap().to_string();

        let polite = portal::serve_file_manager_service(
            RecordingFm::default(),
            FileManagerClaim::IfUnowned,
            bus.bus(),
        )
        .await
        .unwrap();
        assert_eq!(polite.status(), FileManagerStatus::OwnedElsewhere);
        assert!(polite.connection().is_none());

        let opted_in = portal::serve_file_manager_service(
            RecordingFm::default(),
            FileManagerClaim::OptedIn,
            bus.bus(),
        )
        .await
        .unwrap();
        assert_eq!(opted_in.status(), FileManagerStatus::Queued);
        let opted_in_id = opted_in
            .connection()
            .unwrap()
            .unique_name()
            .unwrap()
            .to_string();
        assert_eq!(
            owner_of(&other, FILE_MANAGER_BUS_NAME).await,
            Some(other_id)
        );

        // When the other file manager exits, the opted-in service takes over.
        other.release_name(FILE_MANAGER_BUS_NAME).await.unwrap();
        let checker = bus.connect().await;
        assert_eq!(
            owner_of(&checker, FILE_MANAGER_BUS_NAME).await,
            Some(opted_in_id)
        );
    });
}

#[test]
fn file_manager_if_unowned_yields_to_a_real_file_manager() {
    let bus = private_bus!();
    zbus::block_on(async {
        let ours = portal::serve_file_manager_service(
            RecordingFm::default(),
            FileManagerClaim::IfUnowned,
            bus.bus(),
        )
        .await
        .unwrap();
        assert_eq!(ours.status(), FileManagerStatus::Owner);
        let other = bus.connect().await;
        let reply = other
            .request_name_with_flags(
                FILE_MANAGER_BUS_NAME,
                zbus::fdo::RequestNameFlags::REPLACE_EXISTING,
            )
            .await
            .unwrap();
        assert_eq!(reply, zbus::fdo::RequestNameReply::PrimaryOwner);
    });
}

type Launches = Mutex<Vec<(String, Vec<String>, Option<String>)>>;

#[derive(Default)]
struct RecordingApp {
    launches: Launches,
}

impl ApplicationHandler for RecordingApp {
    fn launch(&self, request: LaunchRequest, platform: PlatformData) {
        let token = platform.token().map(str::to_owned);
        let entry = match request {
            LaunchRequest::Activate => ("activate".to_owned(), vec![], token),
            LaunchRequest::Open(uris) => ("open".to_owned(), uris, token),
            LaunchRequest::Action { name, parameter } => {
                let p = parameter
                    .map(|p| String::try_from(p).unwrap_or_else(|_| "?".into()))
                    .into_iter()
                    .collect();
                (format!("action:{name}"), p, token)
            }
        };
        self.launches.lock().unwrap().push(entry);
    }
}

#[test]
fn second_launch_forwards_to_the_first() {
    let bus = private_bus!();
    let app = Arc::new(RecordingApp::default());
    let si = SingleInstance::new().bus(bus.bus());
    assert_eq!(si.object_path(), APP_OBJECT_PATH);

    let primary = si.acquire(
        app.clone(),
        LaunchRequest::Activate,
        PlatformData::default(),
    );
    let Instance::Primary(primary) = primary else {
        panic!("first launch should be primary: {primary:?}");
    };

    let second_app = Arc::new(RecordingApp::default());
    let token = PlatformData {
        activation_token: Some("xdg-token-1".into()),
        desktop_startup_id: None,
    };
    let forwarded = si.acquire(
        second_app.clone(),
        LaunchRequest::Open(vec!["file:///tmp/x".into()]),
        token.clone(),
    );
    assert!(matches!(forwarded, Instance::Forwarded), "{forwarded:?}");
    assert!(matches!(
        si.acquire(
            second_app.clone(),
            LaunchRequest::Activate,
            PlatformData::default()
        ),
        Instance::Forwarded
    ));
    let x11 = PlatformData {
        activation_token: None,
        desktop_startup_id: Some("startup-2".into()),
    };
    assert!(matches!(
        si.acquire(
            second_app.clone(),
            LaunchRequest::Action {
                name: "new-window".into(),
                parameter: Some(OwnedVariant::try_from(zbus::Variant::from("/tmp")).unwrap()),
            },
            x11,
        ),
        Instance::Forwarded
    ));

    assert_eq!(
        *app.launches.lock().unwrap(),
        vec![
            (
                "open".to_owned(),
                vec!["file:///tmp/x".to_owned()],
                Some("xdg-token-1".to_owned())
            ),
            ("activate".to_owned(), vec![], None),
            (
                "action:new-window".to_owned(),
                vec!["/tmp".to_owned()],
                Some("startup-2".to_owned())
            ),
        ]
    );
    assert!(second_app.launches.lock().unwrap().is_empty());

    // Once the primary exits, the next launch becomes primary.
    zbus::block_on(async {
        let conn = primary.connection().clone();
        drop(primary);
        conn.release_name(APP_ID).await.unwrap();
    });
    assert!(matches!(
        si.acquire(second_app, LaunchRequest::Activate, PlatformData::default()),
        Instance::Primary(_)
    ));
}

#[test]
fn no_bus_means_standalone() {
    let dir = std::env::temp_dir().join(format!("macsuite-portal-nobus-{}", std::process::id()));
    let addr = format!("unix:path={}/missing-socket", dir.display());
    let si = SingleInstance::new().bus(Bus::Address(addr));
    let result = si.acquire(
        RecordingApp::default(),
        LaunchRequest::Activate,
        PlatformData::default(),
    );
    assert!(matches!(result, Instance::Standalone(_)), "{result:?}");
}
