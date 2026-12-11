//! Discover metadata only. The model requests the body or a reference explicitly.
use super::{local_exec, redact};
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SkillSettings {
    pub extra_directories: Vec<PathBuf>,
    pub disabled_directories: BTreeSet<PathBuf>,
    pub disabled_skills: BTreeSet<PathBuf>,
}

#[derive(Clone)]
pub struct SkillDirectory {
    pub path: PathBuf,
    pub removable: bool,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct SkillEntry {
    pub name: String,
    pub description: String,
    pub file: PathBuf,
    pub enabled: bool,
}

#[derive(Default)]
pub struct Skills {
    pub directories: Vec<SkillDirectory>,
    pub entries: Vec<SkillEntry>,
    pub rules: Option<(PathBuf, String)>,
}

fn read_bounded(path: &Path, limit: usize) -> Result<String> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && !super::diagnostics::is_link(&meta),
        "请选择普通技能文件。"
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "技能文件超过可读取上限。");
    Ok(redact(&String::from_utf8(bytes)?))
}

fn truncate_summary(text: &str, max_chars: usize) -> String {
    let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = normalized.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", head.trim_end())
    } else {
        head
    }
}

fn metadata(text: &str) -> Option<(String, String)> {
    let mut lines = text.trim_start_matches('\u{feff}').lines().peekable();
    (lines.next()?.trim() == "---").then_some(())?;
    let (mut name, mut description) = (None, None);
    let mut seen = 0usize;
    while let Some(line) = lines.next() {
        seen += 1;
        if seen > 64 {
            break;
        }
        if line.trim() == "---" {
            let name: String = name?;
            let description: String = description.unwrap_or_default();
            return Some((name, description));
        }
        if line.starts_with([' ', '\t']) {
            continue;
        }
        if let Some((key, raw_value)) = line.split_once(':') {
            let key = key.trim();
            let trimmed = raw_value.trim();
            let value = if matches!(trimmed, ">" | ">-" | ">+" | "|" | "|-" | "|+")
                || trimmed.is_empty()
            {
                let mut parts = Vec::new();
                while let Some(&next) = lines.peek() {
                    if next.trim() == "---" {
                        break;
                    }
                    if next.starts_with([' ', '\t']) || next.trim().is_empty() {
                        let chunk = lines.next().unwrap().trim();
                        seen += 1;
                        if !chunk.is_empty() {
                            parts.push(chunk);
                        }
                        if seen > 64 {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                parts.join(" ")
            } else {
                trimmed.trim_matches(['\'', '"']).to_owned()
            };
            if key == "name" && !value.is_empty() {
                name = Some(truncate_summary(&value, 80));
            }
            if key == "description" && !value.is_empty() {
                description = Some(truncate_summary(&value, 240));
            }
        }
    }
    None
}

impl Skills {
    pub fn discover(data: &Path, workspace: Option<&Path>, settings: &SkillSettings) -> Self {
        let mut roots = Vec::new();
        let mut rules = None;
        if let Some(workspace) = workspace {
            roots.extend([
                workspace.join(".agents/skills"),
                workspace.join(".claude/skills"),
            ]);
            if let Ok(file) = local_exec::resolve(&workspace.join("AGENTS.md"), None, false) {
                if let Ok(contents) = read_bounded(&file, 128 * 1024) {
                    rules = Some((file, contents.chars().take(4_000).collect()));
                }
            }
        }
        roots.push(data.join("skills"));
        if let Some(home) = local_exec::home() {
            roots.extend([
                home.join(".gemini/config/skills"),
                home.join(".agents/skills"),
                home.join(".claude/skills"),
            ]);
        }
        let defaults: HashSet<_> = roots.iter().cloned().collect();
        roots.extend(settings.extra_directories.iter().cloned());
        let mut seen = HashSet::new();
        let mut result = Self {
            rules,
            ..Self::default()
        };
        for directory in roots {
            let removable = !defaults.contains(&directory);
            let Ok(path) = local_exec::resolve(&directory, None, false) else {
                if removable && seen.insert(directory.clone()) {
                    result.directories.push(SkillDirectory {
                        path: directory,
                        removable,
                        enabled: false,
                    });
                }
                continue;
            };
            if !path.is_dir() || !seen.insert(path.clone()) {
                continue;
            }
            let enabled = !settings.disabled_directories.contains(&path);
            result.directories.push(SkillDirectory {
                path: path.clone(),
                removable,
                enabled,
            });
            let mut files = vec![path.join("SKILL.md")];
            if let Ok(children) = fs::read_dir(&path) {
                files.extend(
                    children
                        .flatten()
                        .take(200)
                        .map(|child| child.path().join("SKILL.md")),
                );
            }
            files.sort();
            for file in files {
                let Ok(file) = local_exec::resolve(&file, None, false) else {
                    continue;
                };
                let Ok(handle) = fs::File::open(&file) else {
                    continue;
                };
                let mut header = Vec::new();
                if handle.take(8192).read_to_end(&mut header).is_err() {
                    continue;
                }
                let text = String::from_utf8_lossy(&header);
                if let Some((name, description)) = metadata(&text) {
                    result.entries.push(SkillEntry {
                        name,
                        description,
                        enabled: enabled && !settings.disabled_skills.contains(&file),
                        file,
                    });
                }
            }
        }
        result
    }

    pub fn manifest(&self) -> Vec<String> {
        let mut names = HashSet::new();
        self.entries
            .iter()
            .filter(|entry| entry.enabled && names.insert(entry.name.clone()))
            .take(40)
            .map(|entry| {
                format!(
                    "{} — {} ({})",
                    entry.name,
                    entry.description,
                    entry.file.display()
                )
            })
            .collect()
    }

    pub(crate) fn read(&self, name: &str, reference: Option<&Path>) -> Result<String> {
        const SKILL_READ_LIMIT: usize = 512 * 1024;
        let skill = self
            .entries
            .iter()
            .find(|entry| entry.enabled && entry.name == name)
            .context("未找到已启用的技能。")?;
        let Some(raw_reference) = reference else {
            return read_bounded(&skill.file, SKILL_READ_LIMIT);
        };
        let mut normalized = PathBuf::new();
        for component in raw_reference.components() {
            match component {
                Component::CurDir => {}
                Component::Normal(part) => normalized.push(part),
                _ => bail!("仅可读取当前技能目录内的文件。"),
            }
        }
        if normalized.as_os_str().is_empty() || normalized == Path::new("SKILL.md") {
            return read_bounded(&skill.file, SKILL_READ_LIMIT);
        }
        let skill_dir = dunce::canonicalize(skill.file.parent().context("技能目录缺失。")?)?;
        let direct = skill_dir.join(&normalized);
        let candidate = if direct.is_file() {
            direct
        } else if !normalized.starts_with("references") {
            let in_refs = skill_dir.join("references").join(&normalized);
            if in_refs.is_file() {
                in_refs
            } else {
                direct
            }
        } else {
            direct
        };
        let resolved = local_exec::resolve(&candidate, None, false)?;
        ensure!(
            resolved.starts_with(&skill_dir),
            "仅可读取当前技能目录内的文件。"
        );
        read_bounded(&resolved, SKILL_READ_LIMIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovers_metadata_and_reads_only_enabled_scoped_skills() -> Result<()> {
        let root =
            tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").context("isolated root")?)?;
        let skill = root.path().join("skills").join("example");
        fs::create_dir_all(skill.join("references"))?;
        fs::create_dir_all(skill.join("scripts"))?;
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: local-test-example\ndescription: compact metadata\n---\nFull content",
        )?;
        fs::write(skill.join("references").join("sample.md"), "Reference text")?;
        fs::write(skill.join("scripts").join("helper.py"), "print('ok')")?;
        fs::write(root.path().join("AGENTS.md"), "Project rules")?;
        let found = Skills::discover(root.path(), Some(root.path()), &SkillSettings::default());
        assert!(found
            .manifest()
            .iter()
            .any(|line| line.contains("compact metadata") && !line.contains("Full content")));
        assert_eq!(found.rules.unwrap().1, "Project rules");
        let found = Skills::discover(root.path(), None, &SkillSettings::default());
        assert_eq!(
            found.read(
                "local-test-example",
                Some(Path::new("references/sample.md"))
            )?,
            "Reference text"
        );
        assert_eq!(
            found.read(
                "local-test-example",
                Some(Path::new("./references/sample.md"))
            )?,
            "Reference text"
        );
        assert_eq!(
            found.read("local-test-example", Some(Path::new("sample.md")))?,
            "Reference text"
        );
        assert_eq!(
            found.read("local-test-example", Some(Path::new("scripts/helper.py")))?,
            "print('ok')"
        );
        assert!(found
            .read("local-test-example", Some(Path::new("")))?
            .contains("Full content"));
        assert!(found
            .read("local-test-example", Some(Path::new("./SKILL.md")))?
            .contains("Full content"));
        assert!(found
            .read("local-test-example", Some(Path::new("../AGENTS.md")))
            .is_err());
        let mut settings = SkillSettings::default();
        settings
            .disabled_skills
            .insert(dunce::canonicalize(skill.join("SKILL.md"))?);
        assert!(Skills::discover(root.path(), None, &settings)
            .read("local-test-example", None)
            .is_err());
        Ok(())
    }

    #[test]
    fn parses_yaml_multiline_scalar_descriptions_and_adds_ellipsis() {
        let folded = "---\nname: liquid-glass-ui\ndescription: >-\n  Design, implement, tune, and visually audit\n  Apple-inspired Liquid Glass UI.\n---\nBody\n";
        let (name, desc) = metadata(folded).expect("folded yaml frontmatter");
        assert_eq!(name, "liquid-glass-ui");
        assert_eq!(
            desc,
            "Design, implement, tune, and visually audit Apple-inspired Liquid Glass UI."
        );

        let long_text = "word ".repeat(80);
        let long_md = format!("---\nname: long-skill\ndescription: |\n  {long_text}\n---\n");
        let (_, truncated) = metadata(&long_md).expect("long yaml frontmatter");
        assert!(truncated.ends_with('…'));
        assert!(truncated.chars().count() <= 241);
    }
}
