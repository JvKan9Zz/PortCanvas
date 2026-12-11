use portcanvas_core::ai::{Config, Permission, Session};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use unicode_width::UnicodeWidthStr;
use uuid::Uuid;

pub fn permission(index: i32) -> Permission {
    match index {
        0 => Permission::ReadOnly,
        1 => Permission::AskAll,
        3 => Permission::Full,
        _ => Permission::Smart,
    }
}

pub fn permission_index(permission: Permission) -> i32 {
    match permission {
        Permission::ReadOnly => 0,
        Permission::AskAll => 1,
        Permission::Smart => 2,
        Permission::Full => 3,
    }
}

pub fn model_options(config: &Config, session: Option<&Session>) -> Vec<(Uuid, String)> {
    let mut options = Vec::new();
    for channel in &config.channels {
        let selected = session
            .filter(|session| session.channel_id == Some(channel.id))
            .map(|session| session.model.as_str());
        for model in std::iter::once(channel.model.as_str())
            .chain(selected)
            .chain(channel.enabled_models.iter().map(String::as_str))
        {
            if !model.is_empty()
                && !options
                    .iter()
                    .any(|(id, existing)| *id == channel.id && existing == model)
            {
                options.push((channel.id, model.to_owned()));
            }
        }
    }
    options
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Paragraph {
        lead: String,
        body: String,
    },
    Code {
        language: String,
        body: String,
    },
    Heading {
        level: i32,
        body: String,
    },
    ListItem {
        marker: String,
        level: i32,
        lead: String,
        body: String,
    },
    Table {
        header: String,
        body: String,
    },
    Quote(String),
    Rule,
}

pub fn assistant_blocks(text: &str) -> Vec<Block> {
    let mut lines = text.split_inclusive('\n').peekable();
    let mut blocks = Vec::new();
    let mut paragraph = String::new();
    while let Some(line) = lines.next() {
        let marker = line.trim();
        let block = if marker.is_empty() {
            flush_paragraph(&mut blocks, &mut paragraph);
            continue;
        } else if let Some((language, width)) = code_fence(marker) {
            let mut body = String::new();
            for line in lines.by_ref() {
                let end = line.trim();
                if end.len() >= width && end.bytes().all(|byte| byte == b'`') {
                    break;
                }
                body.push_str(line);
            }
            Block::Code {
                language: language.into(),
                body,
            }
        } else if let Some((level, body)) = heading(marker) {
            Block::Heading {
                level,
                body: inline_text(body),
            }
        } else if is_rule(marker) {
            Block::Rule
        } else if let Some(first) = marker.strip_prefix('>') {
            let mut body = vec![inline_text(first.trim_start())];
            while let Some(quote) = lines
                .peek()
                .and_then(|line| line.trim_start().strip_prefix('>'))
            {
                body.push(inline_text(quote.trim()));
                lines.next();
            }
            Block::Quote(body.join("\n"))
        } else if let Some((bullet, rest)) = list_marker(marker) {
            let level = i32::from(line.starts_with([' ', '\t']));
            let (lead, body) = split_lead(rest, false);
            Block::ListItem {
                marker: bullet.into(),
                level,
                lead,
                body,
            }
        } else if let Some(header) = table_cells(marker).filter(|header| {
            lines
                .peek()
                .and_then(|line| table_cells(line))
                .is_some_and(|row| {
                    row.len() == header.len() && row.iter().all(|cell| is_table_alignment(cell))
                })
        }) {
            lines.next();
            let mut rows = vec![header];
            while let Some(row) = lines.peek().and_then(|line| table_cells(line)) {
                rows.push(row);
                lines.next();
            }
            table_block(rows)
        } else {
            paragraph.push_str(line);
            continue;
        };
        flush_paragraph(&mut blocks, &mut paragraph);
        blocks.push(block);
    }
    flush_paragraph(&mut blocks, &mut paragraph);
    blocks
}

fn flush_paragraph(blocks: &mut Vec<Block>, paragraph: &mut String) {
    if !paragraph.trim().is_empty() {
        let (lead, body) = split_lead(paragraph.trim(), true);
        blocks.push(Block::Paragraph { lead, body });
    }
    paragraph.clear();
}

fn code_fence(line: &str) -> Option<(&str, usize)> {
    let width = line.bytes().take_while(|&byte| byte == b'`').count();
    let language = line[width..].trim();
    (width >= 3 && !language.contains('`')).then_some((language, width))
}

fn heading(line: &str) -> Option<(i32, &str)> {
    let level = line.bytes().take_while(|&byte| byte == b'#').count();
    let text = line[level..].strip_prefix([' ', '\t'])?;
    if !(1..=6).contains(&level) {
        return None;
    }
    let text = text.trim();
    let without_hashes = text.trim_end_matches('#');
    let body = if without_hashes.ends_with([' ', '\t']) {
        without_hashes.trim_end()
    } else {
        text
    };
    Some((level.min(3) as i32, body))
}

fn is_rule(line: &str) -> bool {
    line.len() >= 3
        && matches!(line.as_bytes()[0], b'-' | b'*')
        && line.bytes().all(|byte| byte == line.as_bytes()[0])
}

fn list_marker(line: &str) -> Option<(&str, &str)> {
    if let Some(body) = line
        .strip_prefix(['-', '*', '+'])
        .and_then(|rest| rest.strip_prefix([' ', '\t']))
    {
        return Some(("•", body.trim_start()));
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let body = line[digits..]
        .strip_prefix('.')?
        .strip_prefix([' ', '\t'])?;
    Some((&line[..=digits], body.trim_start()))
}

fn split_lead(text: &str, paragraph: bool) -> (String, String) {
    if let Some((lead, rest)) = text
        .strip_prefix("**")
        .and_then(|body| body.split_once("**"))
    {
        let remaining = rest.trim_start();
        if let Some(body) = remaining.strip_prefix([':', '：']) {
            return (inline_text(lead), inline_text(body.trim_start()));
        }
        if paragraph && (remaining.is_empty() || rest.starts_with(char::is_whitespace)) {
            return (inline_text(lead), inline_text(remaining));
        }
    }
    (String::new(), inline_text(text))
}

fn inline_text(text: &str) -> String {
    if !text.as_bytes().iter().any(|b| {
        matches!(
            b,
            b'*' | b'_' | b'`' | b'[' | b']' | b'<' | b'>' | b'\\' | b'~' | b'&' | b'\n' | b'\r'
        )
    }) {
        return text.trim().to_owned();
    }
    // Parse inline formatting even when a table cell or list label starts with a block marker.
    let source = format!("\u{200b} {text}");
    let mut body = String::new();
    let mut links = Vec::new();
    for event in Parser::new(&source) {
        match event {
            Event::Text(text) | Event::Code(text) | Event::InlineHtml(text) | Event::Html(text) => {
                body.push_str(&text)
            }
            Event::SoftBreak | Event::HardBreak => body.push('\n'),
            Event::Start(Tag::Link { dest_url, .. }) => links.push(dest_url),
            Event::End(TagEnd::Link) => {
                if let Some(url) = links.pop().filter(|url| !url.is_empty()) {
                    body.push_str(" (");
                    body.push_str(&url);
                    body.push(')');
                }
            }
            _ => {}
        }
    }
    body.strip_prefix('\u{200b}').unwrap_or(&body).trim().into()
}

fn table_cells(line: &str) -> Option<Vec<String>> {
    let line = line.trim();
    if !line.contains('|') {
        return None;
    }
    let mut cells = Vec::new();
    let mut cell = String::new();
    let mut chars = line.strip_prefix('|').unwrap_or(line).chars().peekable();
    while let Some(character) = chars.next() {
        match character {
            '\\' if chars.peek() == Some(&'|') => {
                chars.next();
                cell.push('|');
            }
            '\\' if chars.peek() == Some(&'\\') => {
                chars.next();
                cell.push_str("\\\\");
            }
            '|' => {
                cells.push(std::mem::take(&mut cell));
            }
            _ => cell.push(character),
        }
    }
    if !cell.is_empty() || !line.ends_with('|') {
        cells.push(cell);
    }
    (!cells.is_empty()).then_some(cells)
}

fn is_table_alignment(cell: &str) -> bool {
    let marks = cell.trim().trim_matches(':');
    marks.len() >= 3 && marks.bytes().all(|byte| byte == b'-')
}

fn table_block(mut rows: Vec<Vec<String>>) -> Block {
    let columns = rows[0].len();
    let mut widths = vec![0; columns];
    for row in &mut rows {
        row.resize(columns, String::new());
        for (cell, width) in row.iter_mut().zip(&mut widths) {
            *cell = inline_text(cell.trim());
            *width = (*width).max(cell.as_str().width());
        }
    }
    let mut lines = rows.into_iter().map(|row| {
        row.into_iter()
            .zip(&widths)
            .map(|(cell, width)| {
                let spaces = width - cell.as_str().width();
                cell + &" ".repeat(spaces)
            })
            .collect::<Vec<_>>()
            .join(" │ ")
    });
    Block::Table {
        header: lines.next().unwrap_or_default().trim_end().into(),
        body: lines
            .map(|line| line.trim_end().to_owned())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_fences_render_as_separate_code_blocks() {
        let blocks =
            assistant_blocks("Intro\n````rust\n```\nfn main() {}\n````\nAfter\n```python\nprint(");
        assert!(
            matches!(&blocks[0], Block::Paragraph { lead, body } if lead.is_empty() && body == "Intro")
        );
        assert!(
            matches!(&blocks[1], Block::Code { language, body } if language == "rust" && body == "```\nfn main() {}\n")
        );
        assert!(
            matches!(&blocks[2], Block::Paragraph { lead, body } if lead.is_empty() && body == "After")
        );
        assert!(
            matches!(&blocks[3], Block::Code { language, body } if language == "python" && body == "print(")
        );
    }

    #[test]
    fn parses_headings_paragraph_leads_lists_quotes_and_rules() {
        let markdown = "# **概览**\n## 二级\n### `三级` ###\n\n**建议**：用 *原生* 控件打开 [说明](https://example.test/doc)。\n\n**小标题**\n\n- **条目**: __正文__\n  * 子项\n2. `代码`\n\n> 第一行\n> 第二行\n---\n***";
        assert_eq!(
            assistant_blocks(markdown),
            [
                Block::Heading {
                    level: 1,
                    body: "概览".into()
                },
                Block::Heading {
                    level: 2,
                    body: "二级".into()
                },
                Block::Heading {
                    level: 3,
                    body: "三级".into()
                },
                Block::Paragraph {
                    lead: "建议".into(),
                    body: "用 原生 控件打开 说明 (https://example.test/doc)。".into()
                },
                Block::Paragraph {
                    lead: "小标题".into(),
                    body: String::new()
                },
                Block::ListItem {
                    marker: "•".into(),
                    level: 0,
                    lead: "条目".into(),
                    body: "正文".into()
                },
                Block::ListItem {
                    marker: "•".into(),
                    level: 1,
                    lead: String::new(),
                    body: "子项".into()
                },
                Block::ListItem {
                    marker: "2.".into(),
                    level: 0,
                    lead: String::new(),
                    body: "代码".into()
                },
                Block::Quote("第一行\n第二行".into()),
                Block::Rule,
                Block::Rule,
            ]
        );
    }

    #[test]
    fn tables_pad_cjk_columns_by_display_width_and_keep_escaped_pipes() {
        let rows =
            assistant_blocks("| 项目 | **状态** |\n| :--- | ---: |\n| A | `OK` |\n| Ｂ | x\\|y |");
        assert_eq!(
            rows,
            [Block::Table {
                header: "项目 │ 状态".into(),
                body: "A    │ OK\nＢ   │ x|y".into(),
            }]
        );
        assert!(matches!(
            &assistant_blocks("| optional | heading |")[0],
            Block::Paragraph { .. }
        ));
    }

    #[test]
    fn options_keep_active_override_and_remove_duplicate_ids_within_a_channel() {
        let mut channel = portcanvas_core::ai::Channel::new(0);
        channel.model = "chat".into();
        channel.models = vec![
            "chat".into(),
            "code".into(),
            "hidden-1".into(),
            "hidden-2".into(),
        ];
        channel.enabled_models = vec!["chat".into(), "code".into()];
        let id = channel.id;
        let config = Config {
            channels: vec![channel],
            ..Config::default()
        };
        let mut session = Session::new(&config);
        session.model = "custom".into();
        assert_eq!(
            model_options(&config, Some(&session)),
            vec![
                (id, "chat".into()),
                (id, "custom".into()),
                (id, "code".into())
            ]
        );
    }
}

#[test]
fn permission_modes_round_trip_all_dropdown_indices() {
    for (index, mode) in [Permission::ReadOnly, Permission::AskAll, Permission::Smart, Permission::Full].into_iter().enumerate() {
        assert_eq!(permission(index as i32), mode);
        assert_eq!(permission_index(mode), index as i32);
    }
}
