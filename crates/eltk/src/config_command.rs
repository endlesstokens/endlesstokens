// SPDX-License-Identifier: MIT

use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process,
};

use toml_edit::{
    Array, Decor, DocumentMut, InlineTable, Item, RawString, Table, TableLike, Value, value,
};

use crate::{
    CliError, Command,
    config::{
        ScanRootsOrigin, config_path, load_config, parse_config, resolve_scan_roots,
        resolve_store_path,
    },
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct ConfigOptions {
    config_path: Option<PathBuf>,
    action: ConfigAction,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ConfigAction {
    Show,
    SetStore(String),
    SetSources(Vec<String>),
}

pub(crate) fn parse_config_args(
    args: impl IntoIterator<Item = String>,
) -> Result<Command, CliError> {
    let mut config_path = None;
    let mut words = Vec::new();
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(Command::ConfigHelp);
        } else if arg == "--config" {
            let path = args
                .next()
                .ok_or_else(|| usage_error("missing path after --config"))?;
            config_path = Some(PathBuf::from(path));
        } else if let Some(path) = arg.strip_prefix("--config=") {
            config_path = Some(PathBuf::from(path));
        } else if arg.starts_with('-') {
            return Err(usage_error(&format!("unknown config argument: {arg}")));
        } else {
            words.push(arg);
        }
    }

    let words = words.iter().map(String::as_str).collect::<Vec<_>>();
    let action = match words.as_slice() {
        [] => ConfigAction::Show,
        ["set", "store", path] => ConfigAction::SetStore(absolute_path(path)?),
        ["set", "store", ..] => return Err(usage_error("config set store needs one path")),
        ["set", "sources"] => {
            return Err(usage_error("config set sources needs at least one path"));
        }
        ["set", "sources", paths @ ..] => ConfigAction::SetSources(
            paths
                .iter()
                .map(|path| absolute_path(path))
                .collect::<Result<_, _>>()?,
        ),
        ["set", ..] => return Err(usage_error("config set needs 'store' or 'sources'")),
        [word, ..] => return Err(usage_error(&format!("unknown config argument: {word}"))),
    };

    Ok(Command::Config(ConfigOptions {
        config_path,
        action,
    }))
}

pub(crate) fn run_config(options: ConfigOptions) -> Result<String, CliError> {
    let explicit_path = options.config_path.as_deref();
    match options.action {
        ConfigAction::Show => show_config(explicit_path),
        ConfigAction::SetStore(path) => set_store(explicit_path, &path),
        ConfigAction::SetSources(paths) => set_sources(explicit_path, &paths),
    }
}

pub(crate) fn config_help_text() -> String {
    format!(
        "{program} config\n\nShow or set the store path and scan sources.\n\nUsage:\n  {program} config [OPTIONS]\n  {program} config set store <PATH> [OPTIONS]\n  {program} config set sources <PATH>... [OPTIONS]\n\n'set sources' replaces the whole list. Other settings and comments are kept.\n\nOptions:\n      --config <PATH>  Use this TOML file\n  -h, --help           Print help",
        program = eltk_core::CLI_NAME
    )
}

fn usage_error(message: &str) -> CliError {
    CliError::usage(format!("{message}\ntry 'eltk config --help'"))
}

fn absolute_path(path: &str) -> Result<String, CliError> {
    if path == "~" || path.starts_with("~/") {
        return Ok(path.to_owned());
    }

    std::path::absolute(path)
        .map(|path| path.to_string_lossy().into_owned())
        .map_err(|error| usage_error(&format!("invalid path '{path}': {error}")))
}

fn show_config(explicit_path: Option<&Path>) -> Result<String, CliError> {
    let loaded_config = load_config(explicit_path)?;
    let file = match config_path(explicit_path) {
        Some(path) if path.exists() => path.display().to_string(),
        Some(path) => format!("{} (not created yet)", path.display()),
        None if cfg!(debug_assertions) => "ignored by development builds".to_owned(),
        None => "none".to_owned(),
    };
    let store = match resolve_store_path(None, &loaded_config)? {
        Some(path) if loaded_config.sets_store_path() => {
            format!("{} (config file)", path.display())
        }
        Some(path) => format!("{} (default)", path.display()),
        None => "disabled (config file)".to_owned(),
    };
    let (roots, origin) = resolve_scan_roots(Vec::new(), &loaded_config);
    let origin = match origin {
        ScanRootsOrigin::CommandLine => "command line",
        ScanRootsOrigin::Environment => "CLAUDE_CONFIG_DIR, overrides the config file",
        ScanRootsOrigin::ConfigFile => "config file",
        ScanRootsOrigin::Default => "default",
    };

    let mut output = format!("config file: {file}\nstore: {store}\nscan sources ({origin}):");
    for root in roots {
        output.push_str(&format!("\n  {}", root.display()));
    }
    Ok(output)
}

fn set_store(explicit_path: Option<&Path>, store: &str) -> Result<String, CliError> {
    let file = edit_config(explicit_path, &["store"], "path", store.into())?;
    let mut output = format!(
        "set store to {store} in {}\nnote: existing data is not moved",
        file.display()
    );
    if resolve_store_path(None, &load_config(Some(&file))?)?.is_none() {
        output.push_str("\nnote: storage is disabled by 'enabled = false' in [store]");
    }
    Ok(output)
}

fn set_sources(explicit_path: Option<&Path>, sources: &[String]) -> Result<String, CliError> {
    let mut list = Array::new();
    for source in sources {
        list.push_formatted(Value::from(source).decorated("\n    ", ""));
    }
    list.set_trailing("\n");
    list.set_trailing_comma(true);

    let file = edit_config(
        explicit_path,
        &["adapters", "claude_code"],
        "transcript_dirs",
        list.into(),
    )?;
    let mut output = format!("set scan sources in {}:", file.display());
    for source in sources {
        output.push_str(&format!("\n  {source}"));
    }
    let (_, origin) = resolve_scan_roots(Vec::new(), &load_config(Some(&file))?);
    if origin == ScanRootsOrigin::Environment {
        output.push_str("\nnote: CLAUDE_CONFIG_DIR is set and overrides these sources");
    }
    Ok(output)
}

fn edit_config(
    explicit_path: Option<&Path>,
    table: &[&str],
    key: &str,
    new_value: Value,
) -> Result<PathBuf, CliError> {
    let path = config_path(explicit_path).ok_or_else(|| {
        CliError::runtime(if cfg!(debug_assertions) {
            "development builds do not change your personal config; pass --config <PATH>"
        } else {
            "could not determine the config path; pass --config <PATH>"
        })
    })?;
    let content = match fs::read_to_string(&path) {
        Ok(content) => content,
        Err(error) if error.kind() == io::ErrorKind::NotFound && !path.is_symlink() => {
            String::new()
        }
        Err(error) => {
            return Err(CliError::runtime(format!(
                "failed to read config {}: {error}",
                path.display()
            )));
        }
    };

    parse_config(&content, path.clone())?;
    let updated = set_value(&content, table, key, new_value).map_err(|message| {
        CliError::runtime(format!(
            "did not change config {}: {message}",
            path.display()
        ))
    })?;
    parse_config(&updated, path.clone())?;

    write_config(&path, &updated).map_err(|error| {
        CliError::runtime(format!(
            "failed to write config {}: {error}",
            path.display()
        ))
    })?;
    Ok(path)
}

fn set_value(
    content: &str,
    table: &[&str],
    key: &str,
    mut new_value: Value,
) -> Result<String, String> {
    let mut document = content
        .parse::<DocumentMut>()
        .map_err(|error| error.to_string())?;
    let mut trailing = document.trailing().as_str().unwrap_or_default().to_owned();
    if !trailing.is_empty() && !trailing.ends_with('\n') {
        trailing.push('\n');
    }
    if !content.is_empty() {
        trailing.push('\n');
    }

    let mut added_table = false;
    let mut current: &mut dyn TableLike = document.as_table_mut();
    let mut inline = false;
    for (index, name) in table.iter().enumerate() {
        if !current.contains_key(name) {
            let item = if inline {
                value(InlineTable::new())
            } else {
                let mut new_table = Table::new();
                if index + 1 < table.len() {
                    new_table.set_implicit(true);
                } else {
                    // Without this, comments at the end of the file would follow the new table.
                    new_table.decor_mut().set_prefix(trailing.as_str());
                    new_table.set_position(isize::MAX);
                    added_table = true;
                }
                Item::Table(new_table)
            };
            current.insert(name, item);
        }
        let item = current
            .get_mut(name)
            .ok_or_else(|| format!("could not add '{name}'"))?;
        inline = item.is_inline_table();
        current = item
            .as_table_like_mut()
            .ok_or_else(|| format!("'{name}' is not a table"))?;
    }

    if let Some(old_value) = current.get_mut(key).and_then(Item::as_value_mut) {
        if old_value.as_array().is_some_and(has_comments) {
            return Err(format!(
                "'{key}' has comments inside the list that would be lost; edit it by hand"
            ));
        }
        *new_value.decor_mut() = old_value.decor().clone();
        *old_value = new_value;
    } else {
        current.insert(key, value(new_value));
    }

    if added_table {
        document.set_trailing("");
    }
    Ok(document.to_string())
}

fn has_comments(list: &Array) -> bool {
    let is_comment = |text: Option<&RawString>| {
        text.and_then(RawString::as_str)
            .is_some_and(|text| text.contains('#'))
    };
    let in_decor = |decor: &Decor| is_comment(decor.prefix()) || is_comment(decor.suffix());

    is_comment(Some(list.trailing())) || list.iter().any(|item| in_decor(item.decor()))
}

fn write_config(path: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    // Renaming over a symlink would replace the link instead of the file it names.
    let target = if path.exists() {
        path.canonicalize()?
    } else {
        path.to_owned()
    };
    let permissions = fs::metadata(&target)
        .ok()
        .map(|metadata| metadata.permissions());
    if permissions
        .as_ref()
        .is_some_and(|permissions| permissions.readonly())
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "file is read-only",
        ));
    }

    let mut temp_name = target.file_name().unwrap_or_default().to_owned();
    temp_name.push(format!(".{}.tmp", process::id()));
    let temp = target.with_file_name(temp_name);
    let mut file = fs::File::create_new(&temp)?;
    let result = permissions
        .map_or(Ok(()), |permissions| file.set_permissions(permissions))
        .and_then(|()| file.write_all(content.as_bytes()))
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&temp, &target));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run;

    const EXAMPLE: &str = include_str!("../../../config.example.toml");

    fn set_store_in(content: &str) -> String {
        set_value(content, &["store"], "path", "/new.db".into()).unwrap()
    }

    fn set_sources_in(content: &str) -> Result<String, String> {
        let list = Array::from_iter(["/new"]);
        set_value(
            content,
            &["adapters", "claude_code"],
            "transcript_dirs",
            list.into(),
        )
    }

    #[test]
    fn changes_only_the_store_path_in_the_example_config() {
        assert_eq!(
            set_store_in(EXAMPLE),
            EXAMPLE.replace("\"endlesstokens.db\"", "\"/new.db\"")
        );
    }

    #[test]
    fn changes_only_the_sources_in_the_example_config() {
        let start = EXAMPLE.find("transcript_dirs = [").unwrap();
        let end = start + EXAMPLE[start..].find(']').unwrap() + 1;
        let expected = format!(
            "{}transcript_dirs = [\"/new\"]{}",
            &EXAMPLE[..start],
            &EXAMPLE[end..]
        );

        assert_eq!(set_sources_in(EXAMPLE).unwrap(), expected);
    }

    #[test]
    fn keeps_spacing_unknown_keys_and_trailing_comments() {
        assert_eq!(
            set_store_in("[store]   # a\npath  =  \"x\"   # b\nfuture = 1\n\n# c\n"),
            "[store]   # a\npath  =  \"/new.db\"   # b\nfuture = 1\n\n# c\n"
        );
    }

    #[test]
    fn adds_missing_tables_after_existing_content() {
        for (content, expected) in [
            ("", "[store]\npath = \"/new.db\"\n"),
            ("# only", "# only\n\n[store]\npath = \"/new.db\"\n"),
            (
                "[scan]\na = 1\n\n# end\n",
                "[scan]\na = 1\n\n# end\n\n[store]\npath = \"/new.db\"\n",
            ),
        ] {
            assert_eq!(set_store_in(content), expected);
        }
        assert_eq!(
            set_sources_in("[adapters.codex]\nenabled = false\n\n[network]\na = 1\n# end\n")
                .unwrap(),
            "[adapters.codex]\nenabled = false\n\n[network]\na = 1\n# end\n\n[adapters.claude_code]\ntranscript_dirs = [\"/new\"]\n"
        );
    }

    #[test]
    fn edits_inline_and_dotted_tables() {
        assert_eq!(
            set_store_in("store = { path = \"x\", enabled = true } # a\n"),
            "store = { path = \"/new.db\", enabled = true } # a\n"
        );
        assert_eq!(
            set_store_in("store.path = \"x\" # a\n"),
            "store.path = \"/new.db\" # a\n"
        );
        let inline = set_sources_in("adapters = { codex = { enabled = false } } # a\n").unwrap();
        assert!(inline.starts_with("adapters = { codex = { enabled = false }"));
        assert!(inline.ends_with(" # a\n"));
        toml::from_str::<toml::Table>(&inline).unwrap();
    }

    #[test]
    fn refuses_to_replace_a_list_that_contains_comments() {
        for list in [
            "[\n  # a\n  \"x\",\n]",
            "[\n  \"x\", # a\n]",
            "[\n  \"x\" # a\n]",
            "[\n  # a\n]",
        ] {
            let content = format!("[adapters.claude_code]\ntranscript_dirs = {list}\n");
            let error = set_sources_in(&content).unwrap_err();
            assert!(error.contains("edit it by hand"), "{list}: {error}");
        }
    }

    #[test]
    fn rejects_bad_arguments() {
        for (args, message) in [
            (vec!["get"], "unknown config argument: get"),
            (vec!["--json"], "unknown config argument: --json"),
            (vec!["--config"], "missing path after --config"),
            (vec!["set"], "needs 'store' or 'sources'"),
            (vec!["set", "store"], "needs one path"),
            (vec!["set", "store", "a", "b"], "needs one path"),
            (vec!["set", "store", ""], "invalid path"),
            (vec!["set", "sources"], "at least one path"),
        ] {
            let args = std::iter::once("config").chain(args).map(str::to_owned);
            let error = run(args).unwrap_err();
            assert_eq!(error.exit_code, 2);
            assert!(error.message.contains(message), "{}", error.message);
        }
        let help = run(["config".to_owned(), "--help".to_owned()]).unwrap();
        assert!(help.contains("set sources <PATH>..."));
    }
}
