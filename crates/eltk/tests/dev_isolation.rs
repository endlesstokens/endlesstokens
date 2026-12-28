// SPDX-License-Identifier: MIT

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command},
};

const DEV_STORE: &str = "target/dev/endlesstokens.db";

fn report_output(command: &mut Command) -> String {
    let output = command.output().expect("run eltk report");
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

#[cfg(debug_assertions)]
#[test]
fn debug_builds_ignore_personal_config_and_data() {
    let home = env::temp_dir().join(format!("eltk-dev-isolation-{}", process::id()));
    let config_dir = home.join(".config/endlesstokens");
    let config = config_dir.join("config.toml");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(&config, "[store]\npath = \"personal.db\"\n").unwrap();

    let eltk = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_eltk"));
        command
            .arg("report")
            .current_dir(&home)
            .env("HOME", &home)
            .env_remove("ELTK_CONFIG")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME");
        command
    };
    let default_config = report_output(&mut eltk());
    let env_config = report_output(eltk().env("ELTK_CONFIG", &config));
    let explicit_config = report_output(eltk().arg("--config").arg(&config));
    fs::remove_dir_all(&home).unwrap();

    assert!(default_config.contains(DEV_STORE), "{default_config}");
    assert!(env_config.contains(DEV_STORE), "{env_config}");
    assert!(explicit_config.contains("personal.db"), "{explicit_config}");
}

#[test]
fn cargo_selects_the_development_config() {
    let selected = PathBuf::from(env::var_os("ELTK_CONFIG").expect("ELTK_CONFIG set by Cargo"));
    let expected = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../dev/config.toml");
    assert_eq!(
        selected.canonicalize().unwrap(),
        expected.canonicalize().unwrap()
    );

    let report = report_output(
        Command::new(env!("CARGO_BIN_EXE_eltk"))
            .arg("report")
            .arg("--config")
            .arg(&selected),
    );
    assert!(report.contains(DEV_STORE), "{report}");
}
