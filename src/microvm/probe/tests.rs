use super::*;

#[test]
fn microvm_linux_checks_separate_availability_and_access() {
    for (kvm, cpu, virtual_status, permission_status) in [
        (Kvm::Open, None, Done, Done),
        (Kvm::Absent, Some(true), Missing, Unknown),
        (Kvm::Denied, Some(true), Unknown, Failed),
        (Kvm::Absent, Some(false), Failed, Unknown),
        (Kvm::Unknown, None, Unknown, Unknown),
        (Kvm::Unavailable, Some(true), Failed, Done),
    ] {
        let (virtualization, permission) = linux_readings(kvm, cpu);
        assert_eq!((virtualization.0, permission.0), (virtual_status, permission_status));
    }
    assert_eq!(cpu_virtualization("flags : aes vmx avx"), Some(true));
    assert_eq!(cpu_virtualization("flags : aes svm avx"), Some(true));
    assert_eq!(cpu_virtualization("flags : aes avx"), Some(false));
    assert_eq!(cpu_virtualization("Features : fp"), None);
}

#[cfg(unix)]
#[test]
fn microvm_fake_smolvm_checks_preserve_independent_host_results() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir(std::env::temp_dir().join(crate::browser::new_uuid_v4()));
    std::fs::create_dir(&tmp.0).unwrap();
    let binary = tmp.0.join("smolvm");
    let host = || Host {
        os: "linux",
        dirs: vec![".".into(), tmp.0.clone()],
        managed: None,
        install: crate::microvm::install::suggest("linux", "x86_64", "ID=arch"),
    };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let probe = || {
        host().probe(
            |bin, args| run_probe(&rt, bin, args),
            |_| linux_readings(Kvm::Denied, Some(true)),
        )
    };

    let absent = probe();
    assert_eq!(absent.checks.each_ref().map(|c| c.status), [Missing, Unknown, Unknown, Failed]);
    assert_eq!(absent.install.unwrap().command, "sudo pacman -S smolvm");

    for (version, will_list, expected) in [
        ("smolvm 1.0.0", true, Failed),
        ("", true, Failed),
        ("unrecognized version", true, Unknown),
        ("smolvm 1.46.5", false, Failed),
        ("smolvm 1.46.5", true, Done),
    ] {
        let version =
            if version.is_empty() { "exit 1".into() } else { format!("echo '{version}'") };
        let ls_code = i32::from(!will_list);
        std::fs::write(&binary, format!(
            "#!/bin/sh\ncase \"$1 $2\" in\n  '--version ') {version};;\n  'machine ls') exit {ls_code};;\nesac\nexit 0\n",
        )).unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        let found = probe();
        assert_eq!(found.checks.each_ref().map(|c| c.status), [Done, expected, Unknown, Failed]);
        assert_eq!(found.install.is_some(), expected == Failed);
        assert!(found.runtime().is_err(), "known permission denial blocks VM launch");
    }
    let healthy =
        host().probe(|bin, args| run_probe(&rt, bin, args), |_| linux_readings(Kvm::Open, None));
    let runtime = healthy.runtime().unwrap();
    assert!(runtime.smol.allow && runtime.smol.ram && runtime.smol.sessions);
}

#[cfg(unix)]
struct TempDir(PathBuf);

#[cfg(unix)]
impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn microvm_macos_reports_host_support_and_entitlement_separately() {
    assert_eq!(apple_virtualization(Some("1\n")).0, Done);
    assert_eq!(apple_virtualization(Some("0")).0, Failed);
    assert_eq!(apple_virtualization(None).0, Unknown);
    assert_eq!(
        apple_permission(Some("<dict><key>com.apple.security.hypervisor</key> <true/></dict>")).0,
        Done
    );
    assert_eq!(apple_permission(Some("<dict/>")).0, Failed);
    assert_eq!(apple_permission(None).0, Unknown);
}

#[test]
fn microvm_windows_keeps_disabled_and_denied_distinct() {
    let statuses = |(a, b): (Reading, Reading)| (a.0, b.0);
    assert_eq!(statuses(windows_readings(Some(false), || unreachable!())), (Failed, Unknown));
    assert_eq!(statuses(windows_readings(None, || unreachable!())), (Unknown, Unknown));
    assert_eq!(statuses(windows_readings(Some(true), || 0)), (Done, Done));
    assert_eq!(statuses(windows_readings(Some(true), || 0x8007_0005)), (Done, Failed));
    assert_eq!(statuses(windows_readings(Some(true), || 0x8000_ffff)), (Done, Unknown));
}
