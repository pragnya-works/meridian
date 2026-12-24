use super::{Block, Cell, CodeBlocks};
use egui::cache::ComputerMut as _;
use pulldown_cmark::{Alignment, Event, Parser, Tag};

#[test]
fn code_markers_preserve_markdown_around_open_and_nested_blocks() {
    let source = concat!(
        "[See the guide][guide]\n\n",
        "    printf '  indented  '\n\n",
        "- Run the command:\n\n  ~~~sh\n  cargo fmt --all\n  ~~~\n\n",
        "> ```text\n> keep this\n> ```\n\n",
        "[guide]: https://example.org\n\n",
        "<!--meridian-code:0-->\n\n",
        "```\nunclosed"
    );
    let document = CodeBlocks.compute(source).unwrap();
    let parsed = Parser::new(&document.markdown).collect::<Vec<_>>();
    let markers = parsed
        .iter()
        .filter(|event| matches!(event, Event::Html(text) if text.starts_with(&document.marker)));
    assert_eq!(markers.count(), 4, "{}", document.markdown);
    assert!(parsed.iter().any(|event| matches!(event,
        Event::Start(Tag::Link { dest_url, .. }) if dest_url.as_ref() == "https://example.org"
    )));
    let text = document
        .blocks
        .iter()
        .filter_map(|block| match block {
            Block::Code { text, .. } => Some(text.as_str()),
            Block::Table(_) => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        text,
        [
            "printf '  indented  '\n",
            "cargo fmt --all\n",
            "keep this\n",
            "unclosed"
        ]
    );
}

#[test]
fn only_a_block_at_the_end_of_the_document_is_terminal() {
    let terminal = CodeBlocks
        .compute("Run:\n\n```sh\ncargo test\n```")
        .unwrap();
    assert_eq!(terminal.terminal, [true]);

    let followed = CodeBlocks
        .compute("Run:\n\n```sh\ncargo test\n```\n\nThen check the result.")
        .unwrap();
    assert_eq!(followed.terminal, [false]);

    let adjacent = CodeBlocks
        .compute("```sh\none\n```\n\n```sh\ntwo\n```")
        .unwrap();
    assert_eq!(adjacent.terminal, [false, true]);

    let reference_only = CodeBlocks
        .compute("```sh\none\n```\n\n[guide]: https://example.org")
        .unwrap();
    assert_eq!(reference_only.terminal, [true]);
}

#[test]
fn tables_become_blocks_with_inline_styles_per_cell() {
    let source = "Intro\n\n| Crate | Role |\n|:--|--:|\n| `core` | **pure** [docs](https://example.org) |\n\nAfter";
    let document = CodeBlocks.compute(source).unwrap();
    assert!(
        document
            .markdown
            .starts_with("Intro\n\n<!--meridian-code:0-->")
    );
    assert!(document.markdown.ends_with("\nAfter"));
    let [Block::Table(table)] = document.blocks.as_slice() else {
        panic!("expected one table block");
    };
    assert_eq!(table.alignments, [Alignment::Left, Alignment::Right]);
    let text = |cell: &Cell| {
        cell.iter()
            .map(|span| span.text.as_str())
            .collect::<String>()
    };
    assert_eq!(
        table.header.iter().map(text).collect::<Vec<_>>(),
        ["Crate", "Role"]
    );
    let row = &table.rows[0];
    assert!(row[0][0].code);
    assert!(row[1][0].strong && row[1][0].text == "pure");
    assert_eq!(
        row[1].last().unwrap().link.as_deref(),
        Some("https://example.org")
    );
}
