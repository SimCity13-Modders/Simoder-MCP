#![forbid(unsafe_code)]

//! Integration tests for clean-prefix native mod installation, legacy artifact removal and rollback.

use std::fs;

use simoder_mcp::{
    MCP_NATIVE_MOD_ID, NATIVE_MCP_DLL_FILENAME, NativeDevToolInstaller, NativeDevToolPackageSpec,
    RETIRED_LEGACY_SERVICE_PATHS,
};

/// The release workflow stages the same canonical mod id and workspace version as the installer.
#[test]
fn release_workflow_manifest_matches_the_canonical_mod_id_and_version() {
    let workflow = include_str!("../../../.github/workflows/ci.yml");
    assert!(
        workflow.contains(&format!("id = \"{MCP_NATIVE_MOD_ID}\"")),
        "the release workflow must stage the canonical mod id"
    );
    assert!(
        workflow.contains(&format!("version = \"{}\"", env!("CARGO_PKG_VERSION"))),
        "the release workflow must stage the workspace version"
    );
}

#[test]
fn installer_purges_legacy_exes_stages_clean_native_mod_and_rolls_back_on_failure() {
    let temp = tempfile::tempdir().unwrap();
    let mod_root = temp.path().join("mods").join("simoder.devtools");

    // Seed retired legacy .NET executables (`Broker/Simoder.DevBridge.exe`, `MCP/Simoder.McpServer.exe`).
    for &rel in RETIRED_LEGACY_SERVICE_PATHS {
        let path = mod_root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"legacy-dotnet-binary").unwrap();
    }

    let installer = NativeDevToolInstaller::new(&mod_root);
    assert_eq!(
        installer.find_legacy_leftovers().len(),
        RETIRED_LEGACY_SERVICE_PATHS.len()
    );

    // 1. Clean installation of v0.2.0 purges all legacy .exe/.dll services and writes native `simoder_mcp.dll` + `mod.toml`.
    let v020_spec = NativeDevToolPackageSpec {
        version: "0.2.0".into(),
        dll_bytes: b"native-simoder-mcp-dll-v020".to_vec(),
        config_text: "port: 0\nbindAddress: 127.0.0.1\n".into(),
        simulate_commit_failure: false,
    };
    let report1 = installer.install_or_upgrade(&v020_spec).unwrap();
    assert_eq!(report1.active_version, "0.2.0");
    assert_eq!(
        report1.purged_legacy_paths.len(),
        RETIRED_LEGACY_SERVICE_PATHS.len()
    );
    assert!(!report1.rolled_back);
    assert!(installer.find_legacy_leftovers().is_empty());
    assert!(mod_root.join(NATIVE_MCP_DLL_FILENAME).exists());
    let manifest_v020 = fs::read_to_string(mod_root.join("mod.toml")).unwrap();
    assert!(manifest_v020.contains("simoder.native-devtool"));
    assert!(
        manifest_v020.contains("id = \"simoder.devtools\""),
        "the manifest must carry the canonical mod id: {manifest_v020}"
    );
    assert!(!manifest_v020.contains("Simoder.DevBridge.exe"));
    assert!(!manifest_v020.contains("Simoder.McpServer.exe"));

    // 2. Simulated failure during upgrade to v0.3.0 rolls back atomically to v0.2.0.
    let v030_failed_spec = NativeDevToolPackageSpec {
        version: "0.3.0".into(),
        dll_bytes: b"broken-upgrade-dll-v030".to_vec(),
        config_text: "port: 9999\n".into(),
        simulate_commit_failure: true,
    };
    let report2 = installer.install_or_upgrade(&v030_failed_spec).unwrap();
    assert!(report2.rolled_back);
    assert_eq!(report2.active_version, "0.2.0");
    assert_eq!(report2.active_dll_sha256, report1.active_dll_sha256);
    assert!(!report2.operation_logs.is_empty());
    assert_eq!(
        fs::read(mod_root.join(NATIVE_MCP_DLL_FILENAME)).unwrap(),
        b"native-simoder-mcp-dll-v020"
    );
    assert_eq!(
        fs::read_to_string(mod_root.join("config.toon")).unwrap(),
        "port: 0\nbindAddress: 127.0.0.1\n"
    );
}
