//! The preamble of a thread's first user message: environment facts and the
//! project instructions (AGENTS.md chain). It is built once per thread, so it
//! never changes the prompt prefix later (`docs/PLAN.md` §4.5).

use std::path::{Path, PathBuf};

use crate::session::{config_dir, iso_date, unix_now};

/// Instruction files beyond this size are cut. Codex uses a 32 KiB default
/// for its AGENTS.md chain (research notes: claude_code_and_codex §3).
const INSTRUCTIONS_LIMIT: usize = 32 * 1024;
/// Per directory, the first existing name wins.
const FILE_NAMES: [&str; 2] = ["AGENTS.md", "CLAUDE.md"];

pub fn preamble(cwd: &Path) -> String {
    let mut out = format!(
        "<environment>\nWorking directory: {}\nPlatform: {} ({})\nShell: bash\nDate: {} (UTC)\nGit repository: {}\n</environment>",
        cwd.display(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        iso_date(unix_now()),
        if git_root(cwd).is_some() { "yes" } else { "no" },
    );
    let files = instruction_files(&config_dir(), cwd);
    if files.is_empty() {
        return out;
    }
    out.push_str("\n<project_instructions>\n");
    let mut budget = INSTRUCTIONS_LIMIT;
    for (path, text) in files {
        let block = format!("Contents of {}:\n{}\n", path.display(), text.trim_end());
        if block.len() > budget {
            let mut cut = budget;
            while !block.is_char_boundary(cut) {
                cut -= 1;
            }
            out.push_str(&block[..cut]);
            out.push_str("\n[Instruction files were cut at 32 KiB.]\n");
            break;
        }
        budget -= block.len();
        out.push_str(&block);
    }
    out.push_str("</project_instructions>");
    out
}

/// The user's own text of a thread's first message, without the preamble.
pub fn strip_preamble(text: &str) -> &str {
    let Some(rest) = text
        .strip_prefix("<environment>\n")
        .and_then(|rest| rest.split_once("</environment>"))
        .map(|(_, rest)| rest)
    else {
        return text;
    };
    if let Some(input) = rest.strip_prefix("\n\n") {
        return input;
    }
    rest.strip_prefix("\n<project_instructions>\n")
        .and_then(|rest| rest.split_once("</project_instructions>\n\n"))
        .map_or(text, |(_, input)| input)
}

/// The global file first, then each directory from the repository root (or
/// `cwd` outside a repository) down to `cwd`.
pub fn instruction_files(global_dir: &Path, cwd: &Path) -> Vec<(PathBuf, String)> {
    let root = git_root(cwd).unwrap_or_else(|| cwd.to_owned());
    let mut dirs: Vec<PathBuf> = cwd
        .ancestors()
        .take_while(|dir| dir.starts_with(&root))
        .map(Path::to_path_buf)
        .collect();
    dirs.push(global_dir.to_owned());
    dirs.reverse();
    dirs.into_iter()
        .filter_map(|dir| {
            let path = FILE_NAMES
                .iter()
                .map(|name| dir.join(name))
                .find(|path| path.is_file())?;
            let text = std::fs::read_to_string(&path).ok()?;
            Some((path, text))
        })
        .collect()
}

fn git_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_preamble_returns_the_user_text() {
        let dir = tempfile::tempdir().unwrap();
        let first = format!("{}\n\nfix </environment> bug", preamble(dir.path()));
        assert_eq!(strip_preamble(&first), "fix </environment> bug");
        let with_files = "<environment>\nx\n</environment>\n<project_instructions>\nrules\n</project_instructions>\n\nhi";
        assert_eq!(strip_preamble(with_files), "hi");
        assert_eq!(strip_preamble("plain"), "plain");
    }

    #[test]
    fn instruction_chain_from_root_to_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let global = root.join("global");
        let repo = root.join("repo");
        let sub = repo.join("crates/x");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&global).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::write(global.join("AGENTS.md"), "global").unwrap();
        std::fs::write(root.join("AGENTS.md"), "outside the repo").unwrap();
        std::fs::write(repo.join("AGENTS.md"), "root").unwrap();
        std::fs::write(repo.join("CLAUDE.md"), "shadowed").unwrap();
        std::fs::write(sub.join("CLAUDE.md"), "sub").unwrap();

        let texts: Vec<String> = instruction_files(&global, &sub)
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        assert_eq!(texts, vec!["global", "root", "sub"]);
    }

    #[test]
    fn preamble_has_environment() {
        let dir = tempfile::tempdir().unwrap();
        let text = preamble(dir.path());
        assert!(text.starts_with("<environment>\nWorking directory: "));
        assert!(text.contains("Git repository: no"));
    }
}
