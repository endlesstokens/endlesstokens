// SPDX-License-Identifier: MIT

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use eltk_adapters::{claude_default_roots, claude_env_roots};
use serde::Deserialize;

use crate::CliError;

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
struct FileConfig {
    store: Option<FileStoreConfig>,
    adapters: Option<FileAdaptersConfig>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
struct FileStoreConfig {
    enabled: Option<bool>,
    path: Option<PathBuf>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
struct FileAdaptersConfig {
    claude_code: Option<FileClaudeCodeConfig>,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq)]
struct FileClaudeCodeConfig {
    transcript_dirs: Option<Vec<PathBuf>>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct LoadedConfig {
    config: FileConfig,
    path: Option<PathBuf>,
}

impl LoadedConfig {
    pub(crate) fn sets_store_path(&self) -> bool {
        self.config
            .store
            .as_ref()
            .is_some_and(|store| store.path.is_some())
    }

    fn transcript_dirs(&self) -> Vec<PathBuf> {
        self.config
            .adapters
            .as_ref()
            .and_then(|adapters| adapters.claude_code.as_ref())
            .and_then(|claude| claude.transcript_dirs.as_ref())
            .into_iter()
            .flatten()
            .map(|path| resolve_config_relative_path(path, self.path.as_deref()))
            .collect()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ScanRootsOrigin {
    CommandLine,
    Environment,
    ConfigFile,
    Default,
}

/// The config file to use, or `None` when there is none to use.
pub(crate) fn config_path(explicit_path: Option<&Path>) -> Option<PathBuf> {
    // The user's own config can point at their real usage history.
    if explicit_path.is_none() && cfg!(debug_assertions) {
        return None;
    }

    explicit_path
        .map(Path::to_path_buf)
        .or_else(env_config_path)
        .or_else(default_config_path)
}

pub(crate) fn load_config(explicit_path: Option<&Path>) -> Result<LoadedConfig, CliError> {
    let Some(path) = config_path(explicit_path) else {
        return Ok(LoadedConfig::default());
    };

    if explicit_path.is_none() && env::var_os("ELTK_CONFIG").is_none() && !path.exists() {
        return Ok(LoadedConfig::default());
    }

    let content = fs::read_to_string(&path).map_err(|error| {
        CliError::runtime(format!("failed to read config {}: {error}", path.display()))
    })?;
    parse_config(&content, path)
}

pub(crate) fn parse_config(content: &str, path: PathBuf) -> Result<LoadedConfig, CliError> {
    let config = toml::from_str(content).map_err(|error| {
        CliError::runtime(format!(
            "failed to parse config {}: {error}",
            path.display()
        ))
    })?;

    Ok(LoadedConfig {
        config,
        path: Some(path),
    })
}

pub(crate) fn resolve_scan_roots(
    explicit_roots: Vec<PathBuf>,
    loaded_config: &LoadedConfig,
) -> (Vec<PathBuf>, ScanRootsOrigin) {
    [
        (explicit_roots, ScanRootsOrigin::CommandLine),
        (claude_env_roots(), ScanRootsOrigin::Environment),
        (loaded_config.transcript_dirs(), ScanRootsOrigin::ConfigFile),
    ]
    .into_iter()
    .find(|(roots, _)| !roots.is_empty())
    .unwrap_or_else(|| (claude_default_roots(), ScanRootsOrigin::Default))
}

pub(crate) fn resolve_store_path(
    explicit_path: Option<&Path>,
    loaded_config: &LoadedConfig,
) -> Result<Option<PathBuf>, CliError> {
    if let Some(path) = explicit_path {
        return Ok(Some(path.to_owned()));
    }

    let store_config = loaded_config.config.store.as_ref();
    if store_config.and_then(|store| store.enabled) == Some(false) {
        return Ok(None);
    }

    if let Some(path) = store_config.and_then(|store| store.path.as_ref()) {
        return Ok(Some(resolve_config_relative_path(
            path,
            loaded_config.path.as_deref(),
        )));
    }

    default_store_path().map(Some).ok_or_else(|| {
        CliError::runtime(
            "could not determine default store path; set --store, set [store].path, or use --no-store",
        )
    })
}

fn resolve_config_relative_path(path: &Path, config_path: Option<&Path>) -> PathBuf {
    if let Ok(rest) = path.strip_prefix("~")
        && let Some(home) = env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }

    if path.is_absolute() {
        return path.to_owned();
    }

    config_path
        .and_then(Path::parent)
        .map(|parent| parent.join(path))
        .unwrap_or_else(|| path.to_owned())
}

pub(crate) fn ensure_store_parent(path: &Path) -> Result<(), CliError> {
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return Ok(());
    };

    fs::create_dir_all(parent).map_err(|error| {
        CliError::runtime(format!(
            "failed to create store directory {}: {error}",
            parent.display()
        ))
    })
}

fn env_config_path() -> Option<PathBuf> {
    env::var_os("ELTK_CONFIG").map(PathBuf::from)
}

fn default_config_path() -> Option<PathBuf> {
    config_home().map(|path| path.join("endlesstokens").join("config.toml"))
}

fn default_store_path() -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        return Some(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/dev/endlesstokens.db"),
        );
    }

    data_home().map(|path| path.join("endlesstokens").join("endlesstokens.db"))
}

fn config_home() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
}

fn data_home() -> Option<PathBuf> {
    env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
}
