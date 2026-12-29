// SPDX-License-Identifier: MIT

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{self, Command, Output},
};

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("eltk-config-{name}-{}", process::id()));
        fs::create_dir_all(&path).unwrap();
        Self(path.canonicalize().unwrap())
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_eltk"));
        command
            .args(args)
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env_remove("ELTK_CONFIG")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_DATA_HOME");
        command
    }

    fn run(&self, args: &[&str]) -> String {
        stdout(self.command(args).output().unwrap())
    }

    fn write_transcript(&self, root: &str) {
        let dir = self.path(root).join("projects/example");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("session.jsonl"), "").unwrap();
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn stdout(output: Output) -> String {
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn failure(output: Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    String::from_utf8(output.stderr).unwrap()
}

fn file_names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
}

#[test]
fn sets_and_shows_the_store_and_sources() {
    let home = Home::new("set");
    let config = home.path("new/config.toml");

    let stored = home.run(&[
        "config",
        "set",
        "store",
        "usage.db",
        "--config=new/config.toml",
    ]);
    home.run(&[
        "config",
        "--config=new/config.toml",
        "set",
        "sources",
        "one",
        "~/two",
    ]);

    let root = home.0.display();
    assert!(stored.contains("existing data is not moved"));
    assert_eq!(
        fs::read_to_string(&config).unwrap(),
        format!(
            "[store]\npath = \"{root}/usage.db\"\n\n[adapters.claude_code]\ntranscript_dirs = [\n    \"{root}/one\",\n    \"~/two\",\n]\n"
        )
    );
    assert_eq!(file_names(&home.path("new")), ["config.toml"]);
    assert_eq!(
        home.run(&["config", "--config=new/config.toml"]),
        format!(
            "config file: new/config.toml\nstore: {root}/usage.db (config file)\nscan sources (config file):\n  {root}/one\n  {root}/two\n"
        )
    );
}

#[test]
fn scan_uses_roots_then_environment_then_config_sources() {
    let home = Home::new("precedence");
    for root in ["configured", "environment", "argument"] {
        home.write_transcript(root);
    }
    fs::write(
        home.path("config.toml"),
        "[store]\nenabled = false\n[adapters.claude_code]\ntranscript_dirs = [\"configured\", \"~/environment\", \"argument\"]\n",
    )
    .unwrap();
    let args = ["scan", "--config=config.toml"];

    let configured = home.run(&args);
    let environment = stdout(
        home.command(&args)
            .env("CLAUDE_CONFIG_DIR", "environment,argument")
            .output()
            .unwrap(),
    );
    let argument = stdout(
        home.command(&args)
            .arg("--root=argument")
            .env("CLAUDE_CONFIG_DIR", "environment,argument")
            .output()
            .unwrap(),
    );

    assert!(configured.contains("sources discovered: 3"), "{configured}");
    assert!(environment.contains("sources discovered: 2"));
    assert!(argument.contains("sources discovered: 1"));
}

#[test]
fn reports_settings_that_override_a_change() {
    let home = Home::new("notes");
    fs::write(home.path("config.toml"), "[store]\nenabled = false\n").unwrap();

    let store = home.run(&["config", "set", "store", "a.db", "--config=config.toml"]);
    let sources = stdout(
        home.command(&["config", "set", "sources", "a", "--config=config.toml"])
            .env("CLAUDE_CONFIG_DIR", "/elsewhere")
            .output()
            .unwrap(),
    );
    let shown = stdout(
        home.command(&["config", "--config=config.toml"])
            .env("CLAUDE_CONFIG_DIR", "/elsewhere")
            .output()
            .unwrap(),
    );

    assert!(store.contains("storage is disabled"));
    assert!(sources.contains("CLAUDE_CONFIG_DIR is set"));
    assert!(shown.contains("store: disabled"));
    assert!(shown.contains("(CLAUDE_CONFIG_DIR, overrides the config file):\n  /elsewhere"));
}

#[test]
fn leaves_invalid_files_unchanged() {
    let home = Home::new("invalid");
    let config = home.path("config.toml");
    for content in ["[store\n", "store = 1\n", "[store]\npath = 1\n"] {
        fs::write(&config, content).unwrap();
        let error = failure(
            home.command(&["config", "set", "store", "a.db", "--config=config.toml"])
                .output()
                .unwrap(),
        );
        assert!(error.contains("failed to parse config"), "{error}");
        assert_eq!(fs::read_to_string(&config).unwrap(), content);
    }
}

#[cfg(unix)]
#[test]
fn keeps_symlinks_and_permissions() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let home = Home::new("symlink");
    let target = home.path("target.toml");
    let link = home.path("config.toml");
    fs::write(&target, "# mine\n").unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&target, &link).unwrap();
    let args = ["config", "set", "store", "/a.db", "--config=config.toml"];

    home.run(&args);

    let expected = "# mine\n\n[store]\npath = \"/a.db\"\n";
    assert!(link.is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);
    let mode = fs::metadata(&target).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    fs::set_permissions(&target, fs::Permissions::from_mode(0o400)).unwrap();
    assert!(failure(home.command(&args).output().unwrap()).contains("read-only"));
    assert_eq!(fs::read_to_string(&target).unwrap(), expected);

    fs::remove_file(&target).unwrap();
    failure(home.command(&args).output().unwrap());
    assert!(link.is_symlink());
}

#[cfg(debug_assertions)]
#[test]
fn debug_builds_never_change_the_personal_config() {
    let home = Home::new("personal");
    let config = home.path(".config/endlesstokens/config.toml");
    let content = "# mine\n[store]\npath = \"personal.db\"\n";
    fs::create_dir_all(config.parent().unwrap()).unwrap();
    fs::write(&config, content).unwrap();

    for setting in ["store", "sources"] {
        for env_config in [None, Some(&config)] {
            let mut command = home.command(&["config", "set", setting, "/new"]);
            command.envs(env_config.map(|path| ("ELTK_CONFIG", path)));
            let error = failure(command.output().unwrap());
            assert!(error.contains("pass --config <PATH>"), "{error}");
        }
    }

    assert_eq!(fs::read_to_string(&config).unwrap(), content);
    assert_eq!(file_names(config.parent().unwrap()), ["config.toml"]);
    let shown = home.run(&["config"]);
    assert!(shown.contains("ignored by development builds"), "{shown}");
    assert!(!shown.contains("personal.db"), "{shown}");
}
