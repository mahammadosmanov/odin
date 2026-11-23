//! Every long flag that `--help` shows, for every subcommand, is in the
//! README, so new flags do not go undocumented.

use std::process::Command;

#[test]
fn every_help_flag_is_in_the_readme() {
    let odin = env!("CARGO_BIN_EXE_odin");
    let readme =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../README.md")).unwrap();
    let top = String::from_utf8(Command::new(odin).arg("--help").output().unwrap().stdout).unwrap();
    // Subcommand names: the indented first words of the "Commands:" block.
    let commands: Vec<&str> = top
        .split("Commands:")
        .nth(1)
        .unwrap()
        .split("\n\n")
        .next()
        .unwrap()
        .lines()
        .filter_map(|line| line.split_whitespace().next())
        .filter(|name| *name != "help")
        .collect();
    assert!(commands.contains(&"exec"), "{commands:?}");
    let mut missing = Vec::new();
    for command in std::iter::once("").chain(commands) {
        let mut run = Command::new(odin);
        if !command.is_empty() {
            run.arg(command);
        }
        let help = String::from_utf8(run.arg("--help").output().unwrap().stdout).unwrap();
        for line in help.lines() {
            let start = line.trim_start();
            // `-C, --cd <CD>` or `--plain`: a definition starts with a dash.
            let start = match start.as_bytes() {
                [b'-', short, b',', b' ', ..] if short.is_ascii_alphabetic() => &start[4..],
                _ => start,
            };
            let Some(flag) = start
                .strip_prefix("--")
                .and_then(|rest| rest.split([' ', '<', '=']).next())
            else {
                continue;
            };
            if ["help", "version"].contains(&flag) {
                continue;
            }
            if !readme.contains(&format!("--{flag}")) {
                missing.push(format!("odin {command} --{flag}"));
            }
        }
    }
    assert!(missing.is_empty(), "flags not in README.md: {missing:?}");
}
