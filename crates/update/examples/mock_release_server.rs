//! A local stand-in for the GitHub release API, for trying the update flow without the network.
//!
//!   mock_release_server <repo> <tag> <payload-file> <notes-file> [good|badsig|drop|none]
//!
//! Publishes one release whose AppImage asset is a copy of `<payload-file>`, signed with a
//! throwaway key, prints `PORT=<n>` and `KEY=<base64 public key>` and serves until it is killed.
//! Run Finder built with `--features update-mock` with MACSUITE_UPDATE_MOCK_PORT / _KEYS / _REPO set
//! to what this prints. Nothing here can be enabled in a normal build.

use update::mock::{Mock, ReleaseSpec, Signing};

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: mock_release_server <repo> <tag> <payload-file> <notes-file> [good|badsig|drop|none]");
        std::process::exit(2);
    }
    let mode = a.get(5).map(String::as_str).unwrap_or("good");
    let mock = Mock::start(&a[1]);
    let tag = a[2].clone();
    let version = tag.trim_start_matches('v').to_string();
    let payload = std::fs::read(&a[3]).expect("payload");
    let name = update::release::appimage_name(&version, update::release::arch());
    let mut spec = ReleaseSpec::new(&tag, vec![(name.clone(), payload.clone())]);
    spec.notes = std::fs::read_to_string(&a[4]).expect("notes");
    spec.signing = if mode == "badsig" { Signing::WrongKey } else { Signing::Good };
    mock.publish(spec);
    if mode == "drop" {
        mock.drop_download(&tag, &name, payload.len() / 3, u32::MAX);
    }
    if mode == "slow" {
        mock.slow_download(&tag, &name, 6_000_000);
    }
    println!("PORT={}", mock.base().rsplit(':').next().unwrap_or("0"));
    println!("KEY={}", mock.public_key_b64());
    use std::io::Write;
    std::io::stdout().flush().ok();
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}
