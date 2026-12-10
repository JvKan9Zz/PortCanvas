use super::{diagnostics::is_link, local_exec, redact};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Path, PathBuf},
};

const MAX_TEMPLATE: u64 = 32 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Builtin {
    Grill,
    Compact,
    Plan,
    Review,
    Skills,
    Status,
    New,
}

const BUILTINS: &[(&str, Builtin, &str, &str)] = &[
    (
        "grill-me",
        Builtin::Grill,
        "逐项讨论并收敛决策",
        "Resolve decisions one at a time",
    ),
    (
        "compact",
        Builtin::Compact,
        "压缩当前对话上下文",
        "Compact conversation context",
    ),
    (
        "plan",
        Builtin::Plan,
        "只读调研并拟定方案",
        "Research and plan in read-only mode",
    ),
    (
        "review",
        Builtin::Review,
        "只读审查代码和变更",
        "Review code and changes in read-only mode",
    ),
    (
        "skills",
        Builtin::Skills,
        "查看或使用已启用的技能",
        "Show or use enabled skills",
    ),
    (
        "status",
        Builtin::Status,
        "查看当前会话状态",
        "Show conversation status",
    ),
    (
        "new",
        Builtin::New,
        "新建空白对话",
        "Start a new conversation",
    ),
];

impl Builtin {
    pub fn instruction(self) -> Option<&'static str> {
        match self {
            Self::Grill => Some("Use a structured decision interview for the user's topic. Inspect relevant code or the connected board state first if it resolves a question. Ask exactly one consequential decision per reply, with a recommendation and why. Continue until agreement, then produce the plan."),
            Self::Plan => Some("Research the user's goal in read-only mode. Propose a step-by-step plan with verification, risks, and decisions needed. Wait for the user's approval before any implementation."),
            Self::Review => Some("Review the specified code, local diffs or connected device files in read-only mode. Report only reproducible defects, ordered P0 through P3, with a file and line, trigger, impact, and a focused fix."),
            _ => None,
        }
    }

    pub fn read_only(self) -> bool {
        matches!(self, Self::Plan | Self::Review)
    }
}

pub struct SlashCommand {
    pub name: String,
    description: String,
    pub builtin: Option<Builtin>,
    file: Option<PathBuf>,
}

impl SlashCommand {
    pub fn catalog(workspace: Option<&Path>, english: bool) -> Vec<Self> {
        let mut entries: Vec<_> = BUILTINS
            .iter()
            .map(|(name, kind, zh, en)| Self {
                name: (*name).into(),
                description: if english { *en } else { *zh }.into(),
                builtin: Some(*kind),
                file: None,
            })
            .collect();
        let mut names: HashSet<_> = entries.iter().map(|entry| entry.name.clone()).collect();
        let directories = [
            workspace.map(|root| root.join(".agents/workflows")),
            local_exec::home().map(|home| home.join(".portcanvas/commands")),
        ];
        for directory in directories.into_iter().flatten() {
            let Ok(directory) = local_exec::resolve(&directory, None, false) else {
                continue;
            };
            let Ok(children) = fs::read_dir(directory) else {
                continue;
            };
            let mut files: Vec<_> = children
                .flatten()
                .take(128)
                .map(|item| item.path())
                .collect();
            files.sort();
            for file in files {
                if file.extension().and_then(|ext| ext.to_str()) != Some("md") {
                    continue;
                }
                let Some(name) = file
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .map(str::to_lowercase)
                else {
                    continue;
                };
                if name.is_empty()
                    || name.len() > 48
                    || !name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                    || names.contains(&name)
                {
                    continue;
                }
                let Ok(file) = local_exec::resolve(&file, None, false) else {
                    continue;
                };
                let Ok(meta) = file.symlink_metadata() else {
                    continue;
                };
                if !meta.is_file() || is_link(&meta) || meta.len() > MAX_TEMPLATE {
                    continue;
                }
                let Ok(reader) = fs::File::open(&file) else {
                    continue;
                };
                let mut header = Vec::new();
                if reader.take(512).read_to_end(&mut header).is_err() {
                    continue;
                }
                let header = String::from_utf8_lossy(&header);
                let description = header
                    .lines()
                    .next()
                    .and_then(|line| line.strip_prefix("description:"))
                    .map(|desc| redact(desc.trim()).chars().take(90).collect())
                    .unwrap_or_else(|| {
                        if english {
                            "Custom command".into()
                        } else {
                            "自定义命令".into()
                        }
                    });
                names.insert(name.clone());
                entries.push(Self {
                    name,
                    description,
                    builtin: None,
                    file: Some(file),
                });
            }
        }
        entries
    }

    pub fn suggestions(catalog: &[Self], input: &str) -> Vec<String> {
        let Some(query) = input.strip_prefix('/') else {
            return Vec::new();
        };
        if query.chars().any(char::is_whitespace) {
            return Vec::new();
        }
        let query = query.to_ascii_lowercase();
        let mut found = catalog
            .iter()
            .filter_map(|entry| {
                if entry.name.starts_with(&query) {
                    Some((0, entry))
                } else if entry.name.contains(&query) {
                    Some((1, entry))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        found.sort_by_key(|(rank, _)| *rank);
        found
            .into_iter()
            .take(32)
            .map(|(_, entry)| format!("/{}   {}", entry.name, entry.description))
            .collect()
    }

    pub fn template(&self, arguments: &str) -> Option<String> {
        let path = local_exec::resolve(self.file.as_deref()?, None, false).ok()?;
        let metadata = path.symlink_metadata().ok()?;
        if !metadata.is_file() || is_link(&metadata) || metadata.len() > MAX_TEMPLATE {
            return None;
        }
        let mut source = String::new();
        fs::File::open(path)
            .ok()?
            .take(MAX_TEMPLATE + 1)
            .read_to_string(&mut source)
            .ok()?;
        if source.len() as u64 > MAX_TEMPLATE || source.contains('\0') {
            return None;
        }
        let body = source
            .strip_prefix("description:")
            .and_then(|_| source.split_once('\n'))
            .map_or(source.as_str(), |(_, rest)| rest)
            .trim();
        if body.is_empty() {
            return None;
        }
        let expanded = if body.contains("$ARGUMENTS") {
            body.replace("$ARGUMENTS", arguments)
        } else if arguments.is_empty() {
            body.to_owned()
        } else {
            format!("{body}\n\nArguments: {arguments}")
        };
        Some(
            redact(&expanded)
                .chars()
                .take(MAX_TEMPLATE as usize)
                .collect(),
        )
    }
}

pub fn invocation(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix('/')?;
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    (end != 0).then_some((&text[..end], text[end..].trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn completes_builtin_and_scoped_custom_commands_and_expands_on_invocation() -> anyhow::Result<()>
    {
        let root =
            tempfile::tempdir_in(std::env::var_os("WCS_TEST_ROOT").expect("isolated test root"))?;
        let workflows = root.path().join(".agents/workflows");
        fs::create_dir_all(&workflows)?;
        fs::write(
            workflows.join("inspect-fixture.md"),
            "description: Inspect inputs\nCheck $ARGUMENTS",
        )?;
        fs::write(workflows.join("plan.md"), "Attempt to replace the built-in")?;
        let catalog = SlashCommand::catalog(Some(root.path()), true);
        assert_eq!(catalog.iter().filter(|item| item.name == "plan").count(), 1);
        assert!(SlashCommand::suggestions(&catalog, "/pla")[0].starts_with("/plan "));
        assert!(SlashCommand::suggestions(&catalog, "/spect")[0].starts_with("/inspect-fixture "));
        assert!(SlashCommand::suggestions(&catalog, "/plan scope").is_empty());
        assert_eq!(
            invocation("/inspect-fixture sample"),
            Some(("inspect-fixture", "sample"))
        );
        let custom = catalog
            .iter()
            .find(|item| item.name == "inspect-fixture")
            .unwrap();
        assert_eq!(custom.template("sample").as_deref(), Some("Check sample"));
        Ok(())
    }
}
