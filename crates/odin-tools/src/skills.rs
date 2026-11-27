//! Agent Skills (agentskills.io specification, via
//! `docs/research_notes/.../protocols_and_extensibility.md` §3): a skill is a
//! directory with a `SKILL.md` whose YAML frontmatter has `name` and
//! `description`. Only metadata is indexed; the body loads on demand, so
//! hundreds of skills cost no prompt space until one is used.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::Output;

/// One installed skill.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    /// The `name` from its frontmatter.
    pub name: String,
    /// The `description` from its frontmatter.
    pub description: String,
    /// The skill's directory (holds `SKILL.md` and its resources).
    pub dir: PathBuf,
}

/// Skills in `roots`, in order; the first skill with a name wins. Sorted by
/// name so the list (and any prompt built from it) is stable.
pub fn list_skills(roots: &[PathBuf]) -> Vec<Skill> {
    let mut skills: Vec<Skill> = Vec::new();
    let secrets = crate::secret_paths(); // Once: ~600 skills are common.
    for root in roots {
        let Ok(entries) = std::fs::read_dir(root) else {
            continue;
        };
        let mut dirs: Vec<PathBuf> = entries.filter_map(Result::ok).map(|e| e.path()).collect();
        dirs.sort();
        for dir in dirs {
            if !skill_file_ok(&dir.join("SKILL.md"), &secrets) {
                continue;
            }
            let Some(text) = frontmatter(&dir.join("SKILL.md")) else {
                continue;
            };
            let text = odin_protocol::show_hidden(&text);
            let Some((name, description)) = metadata(&text) else {
                continue;
            };
            if !skills.iter().any(|skill| skill.name == name) {
                skills.push(Skill {
                    name,
                    description,
                    dir,
                });
            }
        }
    }
    skills.sort_by(|a, b| a.name.cmp(&b.name));
    skills
}

/// A `SKILL.md` must be a regular file of normal size that does not resolve
/// into a credential store: a repository can link its skill file anywhere.
fn skill_file_ok(path: &Path, secrets: &[PathBuf]) -> bool {
    let Ok(real) = path.canonicalize() else {
        return false;
    };
    crate::check_readable(&real).is_ok() && !secrets.iter().any(|secret| real.starts_with(secret))
}

/// The file up to the end of its frontmatter (64 KiB at most): the index
/// needs only name and description, and reading whole skills made start-up
/// about 17 ms slower with ~600 installed (measured 2026-11-23).
fn frontmatter(path: &Path) -> Option<String> {
    use std::io::{BufRead, Read};
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file.take(64 * 1024));
    let mut text = String::new();
    let mut line = String::new();
    while reader.read_line(&mut line).ok()? > 0 {
        text.push_str(&line);
        let closing = text.len() > line.len() && line.trim_end() == "---";
        line.clear();
        if closing {
            break;
        }
    }
    Some(text)
}

/// `name` and `description` from the frontmatter. Handles plain, quoted,
/// and block (`|`, `>`) values: the forms found in real skills.
pub fn metadata(text: &str) -> Option<(String, String)> {
    let front = text.strip_prefix("---")?.trim_start_matches('\r');
    let front = front.strip_prefix('\n')?;
    let end = front.find("\n---")?;
    let lines: Vec<&str> = front[..end].lines().collect();
    let field = |key: &str| -> Option<String> {
        let index = lines.iter().position(|line| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.starts_with(':'))
        })?;
        let value = lines[index][key.len() + 1..].trim();
        let block: Vec<&str> = lines[index + 1..]
            .iter()
            .take_while(|line| line.is_empty() || line.starts_with(' ') || line.starts_with('\t'))
            .map(|line| line.trim())
            .collect();
        let text = match value.chars().next() {
            Some('|') => block.join("\n"),
            Some('>') => block.join(" "),
            Some('"') => unquote(value, '"')
                .replace("\\\"", "\"")
                .replace("\\n", "\n"),
            Some('\'') => unquote(value, '\'').replace("''", "'"),
            Some(_) => value.to_owned(),
            None => block.join(" "),
        };
        let text = text.trim().to_owned();
        (!text.is_empty()).then_some(text)
    };
    Some((field("name")?, field("description")?))
}

/// The value between one opening and one closing quote.
fn unquote(value: &str, quote: char) -> &str {
    let inner = value.strip_prefix(quote).unwrap_or(value);
    inner.strip_suffix(quote).unwrap_or(inner)
}

#[derive(Deserialize)]
pub(crate) struct SkillInput {
    /// "search" or "load".
    action: String,
    #[serde(default)]
    query: String,
    #[serde(default)]
    name: String,
}

const SEARCH_RESULTS: usize = 10;

pub(crate) fn run(input: SkillInput, roots: &[PathBuf]) -> Output {
    let skills = list_skills(roots);
    match input.action.as_str() {
        "search" => {
            let words: Vec<String> = input
                .query
                .to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .filter(|word| word.len() > 1)
                .map(str::to_owned)
                .collect();
            let mut scored: Vec<(usize, &Skill)> = skills
                .iter()
                .map(|skill| {
                    let name = skill.name.to_lowercase();
                    let text = skill.description.to_lowercase();
                    let score = words
                        .iter()
                        .map(|word| {
                            3 * usize::from(name.contains(word)) + usize::from(text.contains(word))
                        })
                        .sum();
                    (score, skill)
                })
                .filter(|(score, _)| *score > 0 || words.is_empty())
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
            if scored.is_empty() {
                return Output::ok(format!("No skill matches `{}`.", input.query));
            }
            Output::ok(
                scored
                    .iter()
                    .take(SEARCH_RESULTS)
                    .map(|(_, skill)| {
                        format!("{}: {}", skill.name, first_chars(&skill.description, 300))
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            )
        }
        "load" => match skills.iter().find(|skill| skill.name == input.name) {
            Some(skill) => match Some(skill.dir.join("SKILL.md"))
                .filter(|path| skill_file_ok(path, &crate::secret_paths()))
                .map_or_else(
                    || Err(std::io::Error::other("not a readable skill file")),
                    std::fs::read_to_string,
                ) {
                Ok(text) => Output::ok(format!(
                    "Skill `{}` (directory: {}; paths in it are relative to that directory):\n\n{}",
                    skill.name,
                    skill.dir.display(),
                    body(&odin_protocol::show_hidden(&text))
                )),
                Err(error) => Output::error(format!("Cannot read skill `{}`: {error}", skill.name)),
            },
            None => Output::error(format!(
                "No skill named `{}`. Use action \"search\" to find one.",
                input.name
            )),
        },
        other => Output::error(format!(
            "Unknown action `{other}`. Use \"search\" or \"load\"."
        )),
    }
}

/// The Markdown after the frontmatter.
fn body(text: &str) -> &str {
    text.strip_prefix("---")
        .and_then(|rest| rest.find("\n---").map(|end| &rest[end + 4..]))
        .map_or(text, |rest| rest.trim_start_matches(['-', '\r', '\n']))
}

fn first_chars(text: &str, max: usize) -> String {
    let line = text.replace('\n', " ");
    match line.char_indices().nth(max) {
        Some((index, _)) => format!("{}…", &line[..index]),
        None => line,
    }
}

/// Where skills live, in priority order: the project's own, then the
/// user's shared folders (read by other harnesses too).
pub fn skill_roots(cwd: &Path, home: Option<&Path>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = [".odin/skills", ".agents/skills", ".claude/skills"]
        .iter()
        .map(|dir| cwd.join(dir))
        .collect();
    if let Some(home) = home {
        roots.extend(
            [
                ".odin/skills",
                ".agents/skills",
                ".claude/skills",
                ".codex/skills",
            ]
            .iter()
            .map(|dir| home.join(dir)),
        );
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_forms() {
        let plain = "---\nname: a-b\ndescription: Does things. Use when x.\n---\nbody";
        assert_eq!(
            metadata(plain),
            Some(("a-b".into(), "Does things. Use when x.".into()))
        );
        let quoted = "---\nname: q\ndescription: \"Say \\\"hi\\\"\"\nlicense: MIT\n---\n";
        assert_eq!(metadata(quoted).unwrap().1, "Say \"hi\"");
        let block = "---\nname: b\ndescription: |\n  line one\n  line two\nother: x\n---\n";
        assert_eq!(metadata(block).unwrap().1, "line one\nline two");
        let folded = "---\nname: f\ndescription: >\n  one\n  two\n---\n";
        assert_eq!(metadata(folded).unwrap().1, "one two");
        assert_eq!(metadata("no frontmatter"), None);
        assert_eq!(body("---\nname: x\n---\n# Title\n"), "# Title\n");
    }

    #[test]
    fn skill_files_that_are_huge_or_not_files_are_skipped() {
        let root = tempfile::tempdir().unwrap();
        let ok = root.path().join("ok");
        std::fs::create_dir(&ok).unwrap();
        std::fs::write(
            ok.join("SKILL.md"),
            "---\nname: ok\ndescription: fine\n---\n",
        )
        .unwrap();
        // Valid frontmatter, but a file over the read limit.
        let huge = root.path().join("huge");
        std::fs::create_dir(&huge).unwrap();
        let mut text = "---\nname: huge\ndescription: big\n---\n".to_owned();
        text.push_str(&"x".repeat(crate::MAX_FILE_BYTES as usize));
        std::fs::write(huge.join("SKILL.md"), text).unwrap();
        // A folder named SKILL.md.
        let odd = root.path().join("odd");
        std::fs::create_dir_all(odd.join("SKILL.md")).unwrap();
        let names: Vec<String> = list_skills(&[root.path().to_owned()])
            .into_iter()
            .map(|skill| skill.name)
            .collect();
        assert_eq!(names, ["ok"]);
    }

    #[test]
    fn search_and_load() {
        let root = tempfile::tempdir().unwrap();
        for (name, description) in [
            ("pdf", "Read and fill PDF forms"),
            ("deploy", "Ship to staging\u{200b}"),
        ] {
            let dir = root.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                format!(
                    "---\nname: {name}\ndescription: {description}\n---\nSteps for {name}.\u{e0041}"
                ),
            )
            .unwrap();
        }
        let roots = vec![root.path().to_owned()];
        let found = run(
            SkillInput {
                action: "search".into(),
                query: "fill a pdf".into(),
                name: String::new(),
            },
            &roots,
        );
        assert_eq!(found.content, "pdf: Read and fill PDF forms");
        let loaded = run(
            SkillInput {
                action: "load".into(),
                query: String::new(),
                name: "deploy".into(),
            },
            &roots,
        );
        assert!(loaded.content.ends_with("Steps for deploy.<U+E0041>") && !loaded.is_error);
        let skills = list_skills(&roots);
        assert_eq!(skills[0].description, "Ship to staging<U+200B>");
    }
}
