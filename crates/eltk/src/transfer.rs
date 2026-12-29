// SPDX-License-Identifier: MIT

use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use eltk_collector::import_records_into_store;
use eltk_store::{UsageStore, format_export, parse_export};

use crate::{
    CliError, Command,
    config::{ensure_store_parent, load_config, resolve_store_path},
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct TransferOptions {
    file: PathBuf,
    config_path: Option<PathBuf>,
    store_path: Option<PathBuf>,
}

pub(crate) fn parse_export_args(
    args: impl IntoIterator<Item = String>,
) -> Result<Command, CliError> {
    Ok(parse_transfer_args("export", args)?.map_or(Command::ExportHelp, Command::Export))
}

pub(crate) fn parse_import_args(
    args: impl IntoIterator<Item = String>,
) -> Result<Command, CliError> {
    Ok(parse_transfer_args("import", args)?.map_or(Command::ImportHelp, Command::Import))
}

/// Returns `None` when the arguments ask for help.
fn parse_transfer_args(
    command: &str,
    args: impl IntoIterator<Item = String>,
) -> Result<Option<TransferOptions>, CliError> {
    let usage_error =
        |message: String| CliError::usage(format!("{message}\ntry 'eltk {command} --help'"));
    let mut options = TransferOptions::default();
    let mut file = None;
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        if !arg.starts_with('-') && file.is_none() {
            file = Some(PathBuf::from(arg));
            continue;
        }
        let (flag, value) = match arg.split_once('=') {
            Some((flag, value)) => (flag, Some(value.to_owned())),
            None => (arg.as_str(), None),
        };
        let path = match flag {
            "--help" | "-h" if value.is_none() => return Ok(None),
            "--config" => &mut options.config_path,
            "--store" => &mut options.store_path,
            _ => return Err(usage_error(format!("unknown {command} argument: {arg}"))),
        };
        let value = value
            .or_else(|| args.next())
            .ok_or_else(|| usage_error(format!("missing path after {flag}")))?;
        *path = Some(PathBuf::from(value));
    }

    options.file = file.ok_or_else(|| usage_error(format!("missing {command} file path")))?;
    Ok(Some(options))
}

pub(crate) fn run_export(options: TransferOptions) -> Result<String, CliError> {
    let store_path = store_path(&options)?;
    if !store_path.exists() {
        return Err(CliError::runtime(format!(
            "store does not exist: {}\nrun 'eltk scan' first or set --store",
            store_path.display()
        )));
    }

    let records = UsageStore::open(&store_path)
        .and_then(|store| store.export_usage_records())
        .map_err(|error| CliError::runtime(format!("failed to read store: {error}")))?;
    write_new_file(&options.file, format_export(&records).as_bytes()).map_err(|error| {
        CliError::runtime(format!(
            "failed to write export {}: {error}",
            options.file.display()
        ))
    })?;

    Ok(format!(
        "Exported {} records to {}",
        records.len(),
        options.file.display()
    ))
}

fn write_new_file(path: &Path, content: &[u8]) -> io::Result<()> {
    let mut open = OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    let mut file = open.open(path)?;

    let written = file.write_all(content).and_then(|()| file.sync_all());
    if written.is_err() {
        let _ = fs::remove_file(path);
    }
    written
}

pub(crate) fn run_import(options: TransferOptions) -> Result<String, CliError> {
    let store_path = store_path(&options)?;
    let content = fs::read(&options.file).map_err(|error| {
        CliError::runtime(format!(
            "failed to read import {}: {error}",
            options.file.display()
        ))
    })?;
    let records = parse_export(&content).map_err(|error| {
        CliError::runtime(format!(
            "cannot import {}: {error}\nnothing was imported",
            options.file.display()
        ))
    })?;

    ensure_store_parent(&store_path)?;
    let mutation = UsageStore::open(&store_path)
        .and_then(|mut store| import_records_into_store(&records, &mut store))
        .map_err(|error| CliError::runtime(format!("import failed: {error}")))?;

    Ok(format!(
        "Read {} records from {}\nStore: {}\nInserted: {}\nUpdated: {}\nRemoved duplicates: {}",
        records.len(),
        options.file.display(),
        store_path.display(),
        mutation.inserted,
        mutation.updated,
        mutation.removed
    ))
}

fn store_path(options: &TransferOptions) -> Result<PathBuf, CliError> {
    let loaded_config = load_config(options.config_path.as_deref())?;
    resolve_store_path(options.store_path.as_deref(), &loaded_config)?.ok_or_else(|| {
        CliError::runtime("store is disabled in config; set --store or enable [store]")
    })
}

pub(crate) fn export_help_text() -> String {
    format!(
        "{program} export\n\nWrite every stored record to a new file. The file contains working directories,\ngit branches, and file paths.\n\nUsage: {program} export [OPTIONS] <PATH>\n\nOptions:\n      --config <PATH>  Read configuration from a TOML file\n      --store <PATH>   Export from this SQLite database\n  -h, --help           Print help",
        program = eltk_core::CLI_NAME
    )
}

pub(crate) fn import_help_text() -> String {
    format!(
        "{program} import\n\nLoad records from an export file. Importing a file again changes nothing.\n\nUsage: {program} import [OPTIONS] <PATH>\n\nOptions:\n      --config <PATH>  Read configuration from a TOML file\n      --store <PATH>   Import into this SQLite database, creating it if needed\n  -h, --help           Print help",
        program = eltk_core::CLI_NAME
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        run,
        test_support::{TestDir, fixture_path},
    };

    fn eltk(args: &[&str]) -> Result<String, CliError> {
        run(args.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn scanned_records_survive_export_and_repeated_import() {
        let temp = TestDir::new("transfer");
        let path = |name: &str| temp.path().join(name).to_string_lossy().into_owned();
        let (original, copy) = (path("original.db"), path("new/copy.db"));
        let (first, second) = (path("first.jsonl"), path("second.jsonl"));
        let root = fixture_path("scan-json/claude")
            .to_string_lossy()
            .into_owned();
        let report = |store: &str| {
            let json = eltk(&["report", "--json", "--store", store]).unwrap();
            let mut json: serde_json::Value = serde_json::from_str(&json).unwrap();
            json.as_object_mut().unwrap().remove("store");
            json
        };

        eltk(&["scan", "--root", &root, "--store", &original]).unwrap();
        eltk(&["export", &first, "--store", &original]).unwrap();
        let imported = eltk(&["import", &first, "--store", &copy]).unwrap();
        assert!(!imported.contains("Inserted: 0"), "{imported}");
        assert_eq!(report(&copy), report(&original));

        for store in [&copy, &original] {
            let again = eltk(&["import", &first, "--store", store]).unwrap();
            assert!(
                again.ends_with("Inserted: 0\nUpdated: 0\nRemoved duplicates: 0"),
                "{again}"
            );
        }
        eltk(&["export", &second, "--store", &copy]).unwrap();
        assert_eq!(fs::read(&first).unwrap(), fs::read(&second).unwrap());

        eltk(&["scan", "--root", &root, "--store", &copy]).unwrap();
        assert_eq!(report(&copy), report(&original));
    }

    #[test]
    fn damaged_import_does_not_create_a_store() {
        let temp = TestDir::new("transfer-damaged");
        let file = temp.path().join("damaged.jsonl");
        let store = temp.path().join("new/usage.db");
        let mut content = format_export(&[]);
        content.push_str("{\"machine_id\":");
        fs::write(&file, content).unwrap();

        let error = eltk(&[
            "import",
            file.to_str().unwrap(),
            "--store",
            store.to_str().unwrap(),
        ])
        .unwrap_err();

        assert_eq!(error.exit_code, 1);
        assert!(error.message.contains("damaged"), "{}", error.message);
        assert!(!store.parent().unwrap().exists());
    }

    #[test]
    fn export_does_not_overwrite_files_or_create_stores() {
        let temp = TestDir::new("transfer-existing");
        let file = temp.path().join("backup.jsonl");
        let store = temp.path().join("usage.db");
        let export = || {
            eltk(&[
                "export",
                file.to_str().unwrap(),
                "--store",
                store.to_str().unwrap(),
            ])
        };

        assert!(export().unwrap_err().message.contains("does not exist"));
        assert!(!store.exists() && !file.exists());

        UsageStore::open(&store).unwrap();
        fs::write(&file, "keep me").unwrap();
        assert_eq!(export().unwrap_err().exit_code, 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "keep me");
    }

    #[test]
    fn rejects_bad_arguments() {
        for command in ["export", "import"] {
            for (args, message) in [
                (vec![command], "file path"),
                (vec![command, "a", "b"], "argument: b"),
                (vec![command, "a", "--json"], "argument: --json"),
                (vec![command, "a", "--store"], "missing path after --store"),
            ] {
                let error = eltk(&args).unwrap_err();
                assert_eq!(error.exit_code, 2);
                assert!(error.message.contains(message), "{}", error.message);
            }
            assert!(eltk(&[command, "--help"]).unwrap().contains("<PATH>"));
        }
    }
}
