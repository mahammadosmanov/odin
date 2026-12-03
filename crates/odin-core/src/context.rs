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

/// The block that starts a thread's first message: environment facts,
/// instruction files, and the skill index.
pub fn preamble(cwd: &Path) -> String {
    let mut out = format!(
        "<environment>\nWorking directory: {}\nPlatform: {} ({})\nShell: bash\nDate: {} (UTC)\nGit repository: {}\n</environment>",
        cwd.display(),
        std::env::consts::OS,
        std::env::consts::ARCH,
        iso_date(unix_now()),
        if git_root(cwd).is_some() { "yes" } else { "no" },
    );
    let files = instruction_files(&user_config_dir(), cwd);
    if !files.is_empty() {
        out.push_str(&instructions_block(files));
    }
    let home = home();
    let skills = odin_tools::list_skills(&odin_tools::skill_roots(cwd, home.as_deref()));
    if !skills.is_empty() {
        let mut names = String::new();
        for skill in &skills {
            if names.len() + skill.name.len() > SKILL_NAMES_LIMIT {
                names.push_str(", …");
                break;
            }
            if !names.is_empty() {
                names.push_str(", ");
            }
            names.push_str(&skill.name);
        }
        out.push_str(&format!(
            "\n<skills>\n{} skills are installed. Use the skill tool to search them and to load one before a task it fits. Names: {names}\n</skills>",
            skills.len()
        ));
    }
    out
}

/// The user's home, for user-level skills. Unit tests see none, so their
/// prompts do not depend on the machine.
pub(crate) fn home() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HOME").map(PathBuf::from)
}

/// The user's config folder, for global instructions (none in unit tests).
fn user_config_dir() -> PathBuf {
    if cfg!(test) {
        return PathBuf::from("/nonexistent");
    }
    config_dir()
}

/// Skill names in the preamble beyond this many bytes are left out (the
/// skill tool still finds them).
const SKILL_NAMES_LIMIT: usize = 8 * 1024;

fn instructions_block(files: Vec<(PathBuf, String)>) -> String {
    let mut out = String::new();
    out.push_str("\n<project_instructions>\n");
    let mut budget = INSTRUCTIONS_LIMIT;
    for (path, text) in files {
        let text = odin_protocol::show_hidden(&text);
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
    let Some(mut rest) = text
        .strip_prefix("<environment>\n")
        .and_then(|rest| rest.split_once("</environment>"))
        .map(|(_, rest)| rest)
    else {
        return text;
    };
    for (open, close) in [
        ("\n<project_instructions>\n", "</project_instructions>"),
        ("\n<skills>\n", "</skills>"),
        ("\n\n<handoff", "</handoff>"),
        ("\n<hook_context>\n", "</hook_context>"),
        ("\n<mode>\n", "</mode>"),
        ("\n<session>\n", "</session>"),
    ] {
        while let Some(inner) = rest.strip_prefix(open) {
            match inner.split_once(close) {
                Some((_, after)) => rest = after,
                None => return text,
            }
        }
    }
    if rest.is_empty() {
        return rest;
    }
    rest.strip_prefix("\n\n").unwrap_or(text)
}

/// The global file first, then each directory from the repository root (or
/// `cwd` outside a repository) down to `cwd`.
pub fn instruction_files(global_dir: &Path, cwd: &Path) -> Vec<(PathBuf, String)> {
    let (root, dirs) = instruction_dirs(global_dir, cwd);
    dirs.into_iter()
        .filter_map(|dir| {
            // The global folder is the user's own (it may link into a
            // dotfiles repository); project folders must stay in the project.
            let boundary = (dir != global_dir).then_some(root.as_path());
            FILE_NAMES.iter().find_map(|name| {
                let path = dir.join(name);
                Some((path.clone(), instruction_text(&path, boundary)?))
            })
        })
        .collect()
}

/// The repository root (or `cwd`) and the folders instruction files are
/// read from: the global one first, then root down to `cwd`.
fn instruction_dirs(global_dir: &Path, cwd: &Path) -> (PathBuf, Vec<PathBuf>) {
    let root = git_root(cwd).unwrap_or_else(|| cwd.to_owned());
    let mut dirs: Vec<PathBuf> = cwd
        .ancestors()
        .take_while(|dir| dir.starts_with(&root))
        .map(Path::to_path_buf)
        .collect();
    dirs.push(global_dir.to_owned());
    dirs.reverse();
    (root, dirs)
}

/// Instruction files that exist but are not read (a link out of the project
/// or into a credential store, a folder, an oversized file), for `odin doctor`.
pub fn skipped_instruction_files(global_dir: &Path, cwd: &Path) -> Vec<PathBuf> {
    let (root, dirs) = instruction_dirs(global_dir, cwd);
    let mut skipped = Vec::new();
    for dir in dirs {
        let boundary = (dir != global_dir).then_some(root.as_path());
        for name in FILE_NAMES {
            let path = dir.join(name);
            if std::fs::symlink_metadata(&path).is_ok()
                && instruction_text(&path, boundary).is_none()
            {
                skipped.push(path);
            }
        }
    }
    skipped
}

/// An instruction file's text, or `None` if it is not a regular file of at
/// most 1 MB, resolves into a credential store, or (with `boundary`) resolves
/// outside that folder. A repository can plant `AGENTS.md` as a link to
/// `~/.ssh/id_rsa`; its text would go to the model provider at session start.
fn instruction_text(path: &Path, boundary: Option<&Path>) -> Option<String> {
    let real = path.canonicalize().ok()?;
    if odin_tools::secret_paths()
        .iter()
        .any(|secret| real.starts_with(secret))
    {
        return None;
    }
    if let Some(boundary) = boundary
        && !real.starts_with(boundary.canonicalize().ok()?)
    {
        return None;
    }
    let meta = std::fs::metadata(&real).ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    std::fs::read_to_string(&real).ok()
}

/// The instruction files of `path`'s folder and its parents below `cwd`
/// that are not in `checked` yet, as text for a tool result (or empty).
pub(crate) fn folder_instructions(
    cwd: &Path,
    path: &Path,
    checked: &mut std::collections::HashSet<PathBuf>,
) -> String {
    let folder = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    // `..` could leave cwd while still starting with it.
    let Ok(folder) = folder.canonicalize() else {
        return String::new();
    };
    let Ok(cwd) = cwd.canonicalize() else {
        return String::new();
    };
    let mut folders: Vec<&Path> = folder
        .ancestors()
        .take_while(|dir| *dir != cwd && dir.starts_with(&cwd))
        .collect();
    folders.reverse();
    let mut out = String::new();
    for dir in folders {
        if !checked.insert(dir.to_owned()) {
            continue;
        }
        let Some((path, text)) = FILE_NAMES.iter().find_map(|name| {
            let path = dir.join(name);
            Some((path.clone(), instruction_text(&path, Some(&cwd))?))
        }) else {
            continue;
        };
        let mut text = odin_protocol::show_hidden(text.trim_end());
        if text.len() > INSTRUCTIONS_LIMIT {
            let mut cut = INSTRUCTIONS_LIMIT;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text.truncate(cut);
            text.push_str("\n[Cut at 32 KiB.]");
        }
        let shown = path.strip_prefix(&cwd).unwrap_or(&path);
        out.push_str(&format!(
            "\n\n<folder_instructions file=\"{}\">\nThese project instructions apply to files under {}:\n{text}\n</folder_instructions>",
            shown.display(),
            dir.strip_prefix(&cwd).unwrap_or(dir).display(),
        ));
    }
    out
}

pub(crate) fn git_root(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .find(|dir| dir.join(".git").exists())
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// M5 exit criterion: ~500 skills load inside a fixed budget.
    #[test]
    fn many_skills_stay_inside_the_preamble_budget() {
        let dir = tempfile::tempdir().unwrap();
        for number in 0..600 {
            let skill = dir.path().join(format!(".odin/skills/skill-{number:04}"));
            std::fs::create_dir_all(&skill).unwrap();
            std::fs::write(
                skill.join("SKILL.md"),
                format!(
                    "---\nname: a-rather-long-skill-name-{number:04}\ndescription: {}\n---\nbody\n",
                    "words ".repeat(100)
                ),
            )
            .unwrap();
        }
        let text = preamble(dir.path());
        let skills = &text[text.find("<skills>").unwrap()..];
        assert!(skills.starts_with("<skills>\n600 skills are installed."));
        assert!(skills.contains("skill-name-0000") && skills.contains(", …"));
        assert!(!skills.contains("words"), "descriptions stay out");
        assert!(skills.len() < SKILL_NAMES_LIMIT + 1024, "{}", skills.len());
    }

    #[test]
    fn strip_preamble_returns_the_user_text() {
        let dir = tempfile::tempdir().unwrap();
        let first = format!("{}\n\nfix </environment> bug", preamble(dir.path()));
        assert_eq!(strip_preamble(&first), "fix </environment> bug");
        let with_files = "<environment>\nx\n</environment>\n<project_instructions>\nrules\n</project_instructions>\n\nhi";
        assert_eq!(strip_preamble(with_files), "hi");
        let with_skills = "<environment>\nx\n</environment>\n<skills>\n2 skills\n</skills>\n\nyo";
        assert_eq!(strip_preamble(with_skills), "yo");
        assert_eq!(strip_preamble("plain"), "plain");
    }

    #[test]
    fn strip_preamble_on_random_text_gives_a_suffix() {
        const TOKENS: &[&str] = &[
            "<environment>\n",
            "</environment>",
            "\n<project_instructions>\n",
            "</project_instructions>",
            "\n<skills>\n",
            "</skills>",
            "\n\n<handoff",
            "</handoff>",
            "\n<mode>\n",
            "</mode>",
            "\n\n",
            "\n",
            "é",
            "hi",
        ];
        let mut state = 0xc07_u64;
        let mut next = move |bound: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % bound as u64) as usize
        };
        for _ in 0..5000 {
            let text: String = (0..next(12)).map(|_| TOKENS[next(TOKENS.len())]).collect();
            assert!(text.ends_with(strip_preamble(&text)), "{text:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn instruction_links_must_stay_in_the_project() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let project = root.join("project");
        let outside = root.join("outside");
        std::fs::create_dir_all(project.join(".git")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "PRIVATE KEY").unwrap();
        std::fs::write(project.join("real.md"), "project rules").unwrap();
        let global = root.join("global");
        std::fs::create_dir(&global).unwrap();
        // A link out of the project is not read; one inside is.
        std::os::unix::fs::symlink(outside.join("secret.txt"), project.join("AGENTS.md")).unwrap();
        let files = instruction_files(&global, &project);
        assert!(files.is_empty(), "{files:?}");
        assert_eq!(
            skipped_instruction_files(&global, &project),
            [project.join("AGENTS.md")]
        );
        std::fs::remove_file(project.join("AGENTS.md")).unwrap();
        std::os::unix::fs::symlink(project.join("real.md"), project.join("AGENTS.md")).unwrap();
        let files = instruction_files(&global, &project);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].1, "project rules");
        assert!(skipped_instruction_files(&global, &project).is_empty());
        // The global folder may link out (dotfile managers do).
        std::os::unix::fs::symlink(outside.join("secret.txt"), global.join("AGENTS.md")).unwrap();
        let files = instruction_files(&global, &project);
        assert_eq!(files.len(), 2);
        // Folder instructions apply the same rule.
        std::fs::create_dir(project.join("sub")).unwrap();
        std::os::unix::fs::symlink(outside.join("secret.txt"), project.join("sub/AGENTS.md"))
            .unwrap();
        let mut checked = std::collections::HashSet::new();
        let text = folder_instructions(&project, &project.join("sub/x.rs"), &mut checked);
        assert!(!text.contains("PRIVATE KEY"), "{text}");
    }

    #[test]
    fn folder_instructions_once_per_folder_below_cwd() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        std::fs::create_dir_all(cwd.join("api/v1")).unwrap();
        std::fs::write(dir.path().join("AGENTS.md"), "outside").unwrap();
        std::fs::write(cwd.join("AGENTS.md"), "root, already loaded").unwrap();
        std::fs::write(cwd.join("api/AGENTS.md"), "api rules\u{e0041}").unwrap();
        std::fs::write(cwd.join("api/v1/CLAUDE.md"), "v1 rules").unwrap();
        std::fs::write(cwd.join("api/v1/x.rs"), "").unwrap();
        let mut checked = std::collections::HashSet::new();
        let text = folder_instructions(&cwd, &cwd.join("api/v1/x.rs"), &mut checked);
        assert!(
            text.find("api rules").unwrap() < text.find("v1 rules").unwrap(),
            "{text}"
        );
        assert!(text.contains("file=\"api/v1/CLAUDE.md\""), "{text}");
        assert!(
            text.contains("api rules<U+E0041>"),
            "hidden characters shown: {text}"
        );
        assert!(
            !text.contains("root") && !text.contains("outside"),
            "{text}"
        );
        assert_eq!(
            folder_instructions(&cwd, &cwd.join("api"), &mut checked),
            ""
        );
        assert_eq!(
            folder_instructions(&cwd, &cwd.join("api/../../x"), &mut checked),
            ""
        );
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
