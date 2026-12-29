// SPDX-License-Identifier: MIT

mod config;
mod config_command;
mod machine;
mod report;
mod scan;
#[cfg(test)]
mod test_support;
mod totals;
mod transfer;

use std::{env, process};

use config_command::{ConfigOptions, config_help_text, parse_config_args, run_config};
use machine::{MachineOptions, machine_help_text, parse_machine_args, run_machine};
use report::{ReportOptions, parse_report_args, report_help_text, run_report};
use scan::{ScanOptions, parse_scan_args, run_scan, scan_help_text};
use transfer::{
    TransferOptions, export_help_text, import_help_text, parse_export_args, parse_import_args,
    run_export, run_import,
};

fn main() {
    match run(env::args().skip(1)) {
        Ok(output) => println!("{output}"),
        Err(error) => {
            eprintln!("{}", error.message);
            process::exit(error.exit_code);
        }
    }
}

fn run(args: impl IntoIterator<Item = String>) -> Result<String, CliError> {
    match parse_command(args)? {
        Command::Help => Ok(help_text(env!("CARGO_PKG_VERSION"))),
        Command::Version => Ok(version_text(env!("CARGO_PKG_VERSION"))),
        Command::ConfigHelp => Ok(config_help_text()),
        Command::Config(options) => run_config(options),
        Command::ExportHelp => Ok(export_help_text()),
        Command::Export(options) => run_export(options),
        Command::ImportHelp => Ok(import_help_text()),
        Command::Import(options) => run_import(options),
        Command::MachineHelp => Ok(machine_help_text()),
        Command::Machine(options) => run_machine(options),
        Command::ReportHelp => Ok(report_help_text()),
        Command::Report(options) => run_report(options),
        Command::ScanHelp => Ok(scan_help_text()),
        Command::Scan(options) => run_scan(options),
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Command {
    Help,
    Version,
    ConfigHelp,
    Config(ConfigOptions),
    ExportHelp,
    Export(TransferOptions),
    ImportHelp,
    Import(TransferOptions),
    MachineHelp,
    Machine(MachineOptions),
    ReportHelp,
    Report(ReportOptions),
    ScanHelp,
    Scan(ScanOptions),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum OutputFormat {
    #[default]
    Text,
    Json,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct CliError {
    message: String,
    exit_code: i32,
}

impl CliError {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 2,
        }
    }

    fn runtime(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            exit_code: 1,
        }
    }
}

fn parse_command(args: impl IntoIterator<Item = String>) -> Result<Command, CliError> {
    let mut args = args.into_iter();

    let Some(arg) = args.next() else {
        return Ok(Command::Help);
    };

    match arg.as_str() {
        "--help" | "-h" => Ok(Command::Help),
        "--version" | "-V" | "version" => Ok(Command::Version),
        "config" => parse_config_args(args),
        "export" => parse_export_args(args),
        "import" => parse_import_args(args),
        "machine" => parse_machine_args(args),
        "report" => parse_report_args(args),
        "scan" => parse_scan_args(args),
        _ => Err(CliError::usage(format!(
            "unknown argument: {arg}\ntry 'eltk --help'"
        ))),
    }
}

fn version_text(version: &str) -> String {
    format!("{} {version}", eltk_core::CLI_NAME)
}

fn help_text(version: &str) -> String {
    format!(
        "{program} {version}\n\n{product} token usage tracker.\n\nUsage: {program} [OPTIONS] [COMMAND]\n\nCommands:\n  config        Show or set the store path and scan sources\n  export        Write stored records to a file\n  import        Load records from an export file\n  machine       Print this machine's ID\n  report        Report stored usage totals\n  scan          Scan Claude Code usage records\n  version       Print version\n\nOptions:\n  -V, --version Print version\n  -h, --help    Print help",
        program = eltk_core::CLI_NAME,
        product = eltk_core::PRODUCT_NAME
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_version_text() {
        assert_eq!(version_text("0.0.0"), "eltk 0.0.0");
    }

    #[test]
    fn help_lists_supported_flags() {
        let help = help_text("0.0.0");
        assert!(help.starts_with("eltk 0.0.0"));
        assert!(help.contains("config"));
        assert!(help.contains("export"));
        assert!(help.contains("import"));
        assert!(help.contains("machine"));
        assert!(help.contains("report"));
        assert!(help.contains("scan"));
        assert!(help.contains("version"));
        assert!(help.contains("-V, --version"));
        assert!(help.contains("-h, --help"));
    }
}
