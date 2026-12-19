//! The shipped polkit policy names the action and helper path the runner uses.

#[test]
fn policy_matches_runner_constants() {
    let p = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/dist/dev.macsuite.Finder.policy")).unwrap();
    assert!(p.contains(&format!(r#"<action id="{}">"#, elevate::POLKIT_ACTION)));
    assert!(p.contains(&format!(r#"key="org.freedesktop.policykit.exec.path">{}</annotate>"#, elevate::DEFAULT_HELPER_PATH)));
    for session in ["any", "inactive", "active"] {
        assert!(p.contains(&format!("<allow_{session}>auth_admin</allow_{session}>")));
    }
    assert!(!p.contains("auth_admin_keep"));
    assert!(p.contains("Finder wants to make changes to files owned by another user."));
    if let Some(xmllint) = ["/usr/bin/xmllint", "/bin/xmllint"].into_iter().find(|p| std::path::Path::new(p).exists()) {
        let mut cmd = std::process::Command::new(xmllint);
        cmd.arg("--noout").arg("--nonet");
        if std::path::Path::new("/usr/share/polkit-1/policyconfig-1.dtd").exists() {
            cmd.args(["--dtdvalid", "/usr/share/polkit-1/policyconfig-1.dtd"]);
        }
        let out = cmd.arg(concat!(env!("CARGO_MANIFEST_DIR"), "/dist/dev.macsuite.Finder.policy")).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
}
