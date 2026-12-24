use super::{MAX_DEPTH, Node, parse};
use crate::markdown::Block;
fn parsed(source: &str) -> Option<Vec<Node>> {
    parse(source, super::super::OPTIONS)
}

#[test]
fn only_documents_it_can_draw_whole_are_taken() {
    assert!(parsed("# Title\n\n- one\n  > two\n\n| a |\n|-|\n| b |").is_some());
    for source in [
        "![Chart](chart.png)",
        "| a |\n|-|\n| ![x](y) |",
        "Claim[^1]\n\n[^1]: Source",
        "Term\n: Definition",
        "> [!WARNING]\n> Careful",
    ] {
        assert!(parsed(source).is_none(), "{source:?}");
    }
}

#[test]
fn hostile_nesting_is_refused_before_it_recurses() {
    assert!(parsed(&"> ".repeat(MAX_DEPTH)).is_some());
    assert!(parsed(&format!("{}x", "> ".repeat(100_000))).is_none());
}

#[test]
fn items_keep_their_task_code_and_nested_lists() {
    let nodes = parsed("3. [x] Run:\n\n   ```sh\n   ls\n   ```\n\n   - inner").unwrap();
    let [Node::List(Some(3), items)] = nodes.as_slice() else {
        panic!("expected one numbered list");
    };
    assert_eq!(items[0].task, Some(true));
    assert!(matches!(
        items[0].nodes.as_slice(),
        [Node::Text(_), Node::Block(Block::Code { text, .. }), Node::List(None, _)]
            if text == "ls\n"
    ));
}
