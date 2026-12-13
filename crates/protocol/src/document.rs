//! The Markdown subset of the documents in `docs/` (the terms of use, the privacy policy
//! and the other policies), which the app and the discovery server both show.

#[derive(Debug, PartialEq)]
pub enum Block {
    Title(String),
    Heading(String),
    Paragraph(String),
    List(Vec<String>),
}

/// Parse the Markdown subset of the documents: a `# ` title, `## ` headings, paragraphs
/// and `- ` list items. A line indented below a list item continues the item.
pub fn parse(source: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut list: Option<Vec<String>> = None;
    let flush = |blocks: &mut Vec<Block>, paragraph: &mut Vec<&str>, list: &mut Option<_>| {
        if !paragraph.is_empty() {
            blocks.push(Block::Paragraph(paragraph.join(" ")));
            paragraph.clear();
        }
        if let Some(items) = list.take() {
            blocks.push(Block::List(items));
        }
    };
    for raw in source.split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            flush(&mut blocks, &mut paragraph, &mut list);
        } else if let Some(title) = line.strip_prefix("# ") {
            flush(&mut blocks, &mut paragraph, &mut list);
            blocks.push(Block::Title(title.to_string()));
        } else if let Some(heading) = line.strip_prefix("## ") {
            flush(&mut blocks, &mut paragraph, &mut list);
            blocks.push(Block::Heading(heading.to_string()));
        } else if let Some(item) = line.strip_prefix("- ") {
            if !paragraph.is_empty() {
                flush(&mut blocks, &mut paragraph, &mut list);
            }
            list.get_or_insert_default().push(item.to_string());
        } else if let Some(last) = list
            .as_mut()
            .filter(|_| raw.starts_with(char::is_whitespace))
            .and_then(|items| items.last_mut())
        {
            last.push(' ');
            last.push_str(line);
        } else {
            if list.is_some() {
                flush(&mut blocks, &mut paragraph, &mut list);
            }
            paragraph.push(line);
        }
    }
    flush(&mut blocks, &mut paragraph, &mut list);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn documents_are_parsed() {
        let source = "# Title\n\nLast updated: 2026-01-02\n\nFirst line\nsecond line.\n\
                      ## Heading\n- one\n  continued\n- two\nAfter the list.\n\n  \n## End\n";
        assert_eq!(
            parse(source),
            vec![
                Block::Title("Title".into()),
                Block::Paragraph("Last updated: 2026-01-02".into()),
                Block::Paragraph("First line second line.".into()),
                Block::Heading("Heading".into()),
                Block::List(vec!["one continued".into(), "two".into()]),
                Block::Paragraph("After the list.".into()),
                Block::Heading("End".into()),
            ]
        );
        // A list item ends a paragraph; an unindented line after a list starts one.
        assert_eq!(
            parse("Text\n- item\nmore"),
            vec![
                Block::Paragraph("Text".into()),
                Block::List(vec!["item".into()]),
                Block::Paragraph("more".into()),
            ]
        );
    }
}
