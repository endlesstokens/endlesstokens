// SPDX-License-Identifier: MIT

use std::path::PathBuf;

use eltk_store::UsageStore;

use crate::{
    CliError, Command,
    config::{load_config, resolve_store_path},
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct MachineOptions {
    config_path: Option<PathBuf>,
    store_path: Option<PathBuf>,
}

pub(crate) fn parse_machine_args(
    args: impl IntoIterator<Item = String>,
) -> Result<Command, CliError> {
    let mut options = MachineOptions::default();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        let path = match flag {
            "--help" | "-h" if value.is_none() => return Ok(Command::MachineHelp),
            "--config" => &mut options.config_path,
            "--store" => &mut options.store_path,
            _ => {
                return Err(CliError::usage(format!(
                    "unknown machine argument: {arg}\ntry 'eltk machine --help'"
                )));
            }
        };
        let Some(value) = value.or_else(|| args.next()) else {
            return Err(CliError::usage(format!(
                "missing path after {flag}\ntry 'eltk machine --help'"
            )));
        };
        *path = Some(PathBuf::from(value));
    }

    Ok(Command::Machine(options))
}

pub(crate) fn run_machine(options: MachineOptions) -> Result<String, CliError> {
    let loaded_config = load_config(options.config_path.as_deref())?;
    let path =
        resolve_store_path(options.store_path.as_deref(), &loaded_config)?.ok_or_else(|| {
            CliError::runtime("store is disabled in config; set --store or enable [store]")
        })?;
    if !path.exists() {
        return Err(CliError::runtime(format!(
            "store does not exist: {}\nrun 'eltk scan' first or set --store",
            path.display()
        )));
    }

    UsageStore::open(&path)
        .and_then(|store| store.machine_id())
        .map_err(|error| CliError::runtime(format!("failed to read machine ID: {error}")))
}

pub(crate) fn machine_help_text() -> String {
    format!(
        "{program} machine\n\nPrint this machine's ID.\n\nUsage: {program} machine [OPTIONS]\n\nOptions:\n      --config <PATH>  Read configuration from a TOML file\n      --store <PATH>   Read the ID from this SQLite database\n  -h, --help           Print help",
        program = eltk_core::CLI_NAME
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{run, test_support::TestDir};

    fn machine(args: &[String]) -> Result<String, CliError> {
        run(std::iter::once("machine".to_owned()).chain(args.iter().cloned()))
    }

    #[test]
    fn prints_the_same_id_every_time() {
        let temp = TestDir::new("machine-id");
        let db_path = temp.path().join("usage.db");
        let expected = UsageStore::open(&db_path).unwrap().machine_id().unwrap();
        let config_path = temp.path().join("config.toml");
        std::fs::write(&config_path, "[store]\npath = \"usage.db\"\n").unwrap();

        let store = db_path.to_string_lossy().into_owned();
        assert_eq!(
            machine(&["--store".to_owned(), store.clone()]).unwrap(),
            expected
        );
        assert_eq!(machine(&[format!("--store={store}")]).unwrap(), expected);
        assert_eq!(
            machine(&[format!("--config={}", config_path.display())]).unwrap(),
            expected
        );
    }

    #[test]
    fn does_not_create_a_missing_store() {
        let temp = TestDir::new("machine-missing");
        let db_path = temp.path().join("usage.db");

        let error = machine(&[format!("--store={}", db_path.display())]).unwrap_err();

        assert_eq!(error.exit_code, 1);
        assert!(error.message.contains("run 'eltk scan' first"));
        assert!(!db_path.exists());
    }

    #[test]
    fn rejects_bad_arguments() {
        for (args, message) in [
            (vec!["--store".to_owned()], "missing path after --store"),
            (
                vec!["--json".to_owned()],
                "unknown machine argument: --json",
            ),
        ] {
            let error = machine(&args).unwrap_err();
            assert_eq!(error.exit_code, 2);
            assert!(error.message.contains(message), "{}", error.message);
        }
        assert!(
            machine(&["--help".to_owned()])
                .unwrap()
                .contains("--store <PATH>")
        );
    }
}
