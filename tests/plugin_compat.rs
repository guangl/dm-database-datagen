use std::process::Command;

#[test]
fn executable_reports_offline_metadata_and_a_runnable_example() {
    let binary = env!("CARGO_BIN_EXE_datagen");
    let probe = Command::new(binary)
        .arg("--dameng-plugin-info")
        .current_dir(std::env::temp_dir())
        .output()
        .unwrap();
    assert!(probe.status.success());
    assert!(probe.stderr.is_empty());

    let manifest: toml::Table = toml::from_slice(&probe.stdout).unwrap();
    assert_eq!(manifest["api_version"].as_integer(), Some(1));
    assert_eq!(manifest["id"].as_str(), Some("@guangl/dm-database-datagen"));
    assert_eq!(manifest["command"].as_str(), Some("datagen"));
    assert_eq!(
        manifest["version"].as_str(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(
        manifest["description"].as_str(),
        Some(env!("CARGO_PKG_DESCRIPTION"))
    );
    assert!(!manifest["name"].as_str().unwrap().trim().is_empty());

    let example = manifest["example"].as_str().unwrap();
    let result = Command::new(binary)
        .args(example.split_whitespace())
        .output()
        .unwrap();
    assert!(result.status.success());
    let help = std::str::from_utf8(&result.stdout).unwrap();
    assert!(help.contains("datagen"));
    assert!(help.contains("--help"));
}
