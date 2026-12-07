//! Markdown-aware Enter: continuing lists and quotes while typing.

mod common;

use common::{editor, state, type_chars};
use scratchpad_editor::markdown::MarkdownState;

/// Presses Enter on marked text and returns the resulting marked text.
fn enter(marked: &str) -> String {
    let mut ed = editor(marked);
    let mut markdown = MarkdownState::new(ed.buffer());
    ed.insert_markdown_newline(&mut markdown);
    state(&ed)
}

#[test]
fn typing_a_list_and_pressing_enter_repeatedly() {
    let mut ed = editor("|");
    let mut markdown = MarkdownState::new(ed.buffer());
    type_chars(&mut ed, "- one");
    ed.insert_markdown_newline(&mut markdown);
    assert_eq!(state(&ed), "- one\n- |");
    type_chars(&mut ed, "two");
    ed.insert_markdown_newline(&mut markdown);
    assert_eq!(state(&ed), "- one\n- two\n- |");
    // Enter on the empty item ends the list, leaving a blank line before the next paragraph.
    ed.insert_markdown_newline(&mut markdown);
    assert_eq!(state(&ed), "- one\n- two\n\n|");
    type_chars(&mut ed, "after");
    assert_eq!(state(&ed), "- one\n- two\n\nafter|");

    // Each Enter is one undo step.
    assert!(ed.undo());
    assert_eq!(state(&ed), "- one\n- two\n\n|");
    assert!(ed.undo());
    assert_eq!(state(&ed), "- one\n- two\n- |");
    assert!(ed.undo());
    assert_eq!(state(&ed), "- one\n- two|");
}

#[test]
fn ordered_items_count_up_and_keep_their_delimiter() {
    assert_eq!(enter("1. first|"), "1. first\n2. |");
    assert_eq!(enter("9) nine|"), "9) nine\n10) |");
    assert_eq!(enter("1.  wide|"), "1.  wide\n2.  |");
}

#[test]
fn task_items_continue_unchecked() {
    assert_eq!(enter("- [x] done|"), "- [x] done\n- [ ] |");
    assert_eq!(enter("* [ ] todo|"), "* [ ] todo\n* [ ] |");
    assert_eq!(enter("- [ ] |"), "\n|");
}

#[test]
fn quotes_and_nested_items_keep_their_prefix() {
    assert_eq!(enter("> quoted|"), "> quoted\n> |");
    assert_eq!(enter("> > deep|"), "> > deep\n> > |");
    assert_eq!(enter("> - item|"), "> - item\n> - |");
    assert_eq!(enter("- a\n  + sub|"), "- a\n  + sub\n  + |");
    assert_eq!(enter("> |"), "\n|");
}

#[test]
fn enter_in_the_middle_of_an_item_moves_the_rest_to_a_new_item() {
    assert_eq!(enter("- fo|o"), "- fo\n- |o");
}

#[test]
fn enter_before_the_marker_or_on_plain_text_is_a_plain_line_break() {
    assert_eq!(enter("|- item"), "\n|- item");
    assert_eq!(enter("-| item"), "-\n| item");
    assert_eq!(enter("hello|"), "hello\n|");
    assert_eq!(enter("  indented|"), "  indented\n|");
    assert_eq!(enter("* * *|"), "* * *\n|");
}

#[test]
fn no_continuation_inside_code_blocks() {
    assert_eq!(enter("```\n- item|\n```"), "```\n- item\n|\n```");
    assert_eq!(enter("- ```\n  > q|\n  ```"), "- ```\n  > q\n  |\n  ```");
}

#[test]
fn a_selection_is_replaced_first_in_the_same_undo_step() {
    let mut ed = editor("- a^bc|d");
    let mut markdown = MarkdownState::new(ed.buffer());
    ed.insert_markdown_newline(&mut markdown);
    assert_eq!(state(&ed), "- a\n- |d");
    assert!(ed.undo());
    assert_eq!(state(&ed), "- a^bc|d");
}

#[test]
fn the_markdown_state_follows_edits_made_between_enters() {
    let mut ed = editor("|");
    let mut markdown = MarkdownState::new(ed.buffer());
    type_chars(&mut ed, "```\n- x");
    ed.insert_markdown_newline(&mut markdown);
    assert_eq!(state(&ed), "```\n- x\n|");
    ed.select_all();
    type_chars(&mut ed, "- x");
    ed.insert_markdown_newline(&mut markdown);
    assert_eq!(state(&ed), "- x\n- |");
}

#[test]
fn a_new_ordered_item_renumbers_the_items_after_it() {
    assert_eq!(
        enter("1. a|\n2. b\n   more b\n   - nested\n3. c\n\nafter\n4. x"),
        "1. a\n2. |\n3. b\n   more b\n   - nested\n4. c\n\nafter\n4. x"
    );
    assert_eq!(enter("> 9. a|\n> 10. b"), "> 9. a\n> 10. |\n> 11. b");
    // Lists numbered 1. throughout, other delimiters and other lists are left alone.
    assert_eq!(enter("1. a|\n1. b"), "1. a\n2. |\n1. b");
    assert_eq!(enter("1. a|\n2) b"), "1. a\n2. |\n2) b");
}

#[test]
fn enter_on_an_empty_nested_item_moves_it_out_to_the_parent_list() {
    assert_eq!(enter("- a\n  - b\n  - |"), "- a\n  - b\n- |");
    assert_eq!(
        enter("1. a\n   - b\n   - |\n2. c"),
        "1. a\n   - b\n2. |\n3. c"
    );
    assert_eq!(enter("> - [x] a\n>   - |"), "> - [x] a\n> - [ ] |");
    // Without a parent item it ends the list as at the top level.
    assert_eq!(enter("text\n  - |"), "text\n\n|");
}

#[test]
fn enter_in_a_code_block_keeps_the_indentation_and_enclosing_quotes() {
    assert_eq!(
        enter("```\n    let a;|\n```"),
        "```\n    let a;\n    |\n```"
    );
    assert_eq!(enter("> ```\n> x|\n> ```"), "> ```\n> x\n> |\n> ```");
    assert_eq!(enter("- ```\n  x|\n  ```"), "- ```\n  x\n  |\n  ```");
    // Code that only looks like a quote is not one.
    assert_eq!(enter("```\n>>> x|\n```"), "```\n>>> x\n|\n```");
}

/// Presses Tab (`deeper`) or Shift+Tab on marked text; `None` if it was not taken as list nesting.
fn nest(marked: &str, deeper: bool) -> Option<String> {
    let mut ed = editor(marked);
    let mut markdown = MarkdownState::new(ed.buffer());
    let nested = if deeper {
        ed.indent_list_items(&mut markdown)
    } else {
        ed.outdent_list_items(&mut markdown)
    };
    nested.then(|| state(&ed))
}

#[test]
fn tab_nests_a_list_item_under_the_one_above_and_shift_tab_moves_it_back() {
    assert_eq!(nest("- a\n- b|", true).as_deref(), Some("- a\n  - b|"));
    assert_eq!(nest("- a\n  - b|", false).as_deref(), Some("- a\n- b|"));
    // By the width of the item's own marker; the cursor can be anywhere on the line. A new nested
    // ordered list starts at 1.
    assert_eq!(nest("1. a\n2. |b", true).as_deref(), Some("1. a\n   1. |b"));
    assert_eq!(
        nest("> - [ ] a\n> - [ ] |b", true).as_deref(),
        Some("> - [ ] a\n>   - [ ] |b")
    );
    // Shift+Tab goes to the parent's indentation, or at the top level to none.
    assert_eq!(nest("- a\n    - b|", false).as_deref(), Some("- a\n- b|"));
    assert_eq!(nest("  - a|", false).as_deref(), Some("- a|"));
    assert_eq!(nest("- a|", false).as_deref(), Some("- a|"));
}

#[test]
fn nesting_moves_the_item_with_its_children_and_keeps_the_selection() {
    let mut ed = editor("- a\n- b|\n  - c\n    d\n- e");
    let mut markdown = MarkdownState::new(ed.buffer());
    assert!(ed.indent_list_items(&mut markdown));
    assert_eq!(state(&ed), "- a\n  - b|\n    - c\n      d\n- e");
    assert!(ed.undo());
    assert_eq!(state(&ed), "- a\n- b|\n  - c\n    d\n- e", "one undo step");

    // Selected items move together; a selected child moves once, with its parent.
    assert_eq!(
        nest("- a\n- ^b\n  - c\n- d|\n", true).as_deref(),
        Some("- a\n  - ^b\n    - c\n  - d|\n")
    );
    assert_eq!(
        nest("- a\n  - ^b\n    - c\n  - d|", false).as_deref(),
        Some("- a\n- ^b\n  - c\n- d|")
    );
    // A selection of whole lines ends at the start of the next one, which is not touched.
    assert_eq!(
        nest("- a\n^- b\n|text", true).as_deref(),
        Some("- a\n  ^- b\n|text")
    );
    // Blank lines between selected items are left alone.
    assert_eq!(
        nest("- ^a\n\n- b|", true).as_deref(),
        Some("  - ^a\n\n  - b|")
    );
}

#[test]
fn the_text_of_an_item_after_a_blank_line_moves_with_it() {
    // In a loose list an item's later paragraphs and children follow a blank line, indented to its text.
    assert_eq!(
        nest("- a\n- b|\n\n  more of b\n\n  - c\n- d", true).as_deref(),
        Some("- a\n  - b|\n\n    more of b\n\n    - c\n- d")
    );
    assert_eq!(
        nest("- a\n  - b|\n\n    more of b\n- c", false).as_deref(),
        Some("- a\n- b|\n\n  more of b\n- c")
    );
    // Indented less than its text, a line after a blank one is not part of the item.
    assert_eq!(
        nest("1. a|\n\n  - b", true).as_deref(),
        Some("   1. a|\n\n  - b")
    );
}

#[test]
fn shift_tab_gives_an_item_the_marker_of_the_list_it_moves_to() {
    // A bullet moved out under a numbered item continues the numbering, and the items after it follow.
    assert_eq!(
        nest("1. a\n   - b\n   - |\n2. c", false).as_deref(),
        Some("1. a\n   - b\n2. |\n3. c")
    );
    assert_eq!(
        nest("- a\n  1. b|\n- c", false).as_deref(),
        Some("- a\n- b|\n- c")
    );
    assert_eq!(
        nest("1. a\n   1. b|\n2. c", false).as_deref(),
        Some("1. a\n2. b|\n3. c")
    );
    // The task box stays; quotes and selections of several items work alike.
    assert_eq!(
        nest("1. a\n   - [ ] b|", false).as_deref(),
        Some("1. a\n2. [ ] b|")
    );
    assert_eq!(
        nest("> 1. a\n>    - b|\n> 2. c", false).as_deref(),
        Some("> 1. a\n> 2. b|\n> 3. c")
    );
    assert_eq!(
        nest("1. a\n   - ^b\n   - c|\n2. d", false).as_deref(),
        Some("1. a\n2. ^b\n3. c|\n4. d")
    );
    // Its children line up with the wider marker.
    assert_eq!(
        nest("1. a\n   - b|\n     - x\n2. c", false).as_deref(),
        Some("1. a\n2. b|\n   - x\n3. c")
    );
    // The items after it in its old list become its children, numbered from 1.
    assert_eq!(
        nest("1. a\n   1. b\n   2. c|\n   3. d\n2. e", false).as_deref(),
        Some("1. a\n   1. b\n2. c|\n   1. d\n3. e")
    );
    // A list numbered 1. throughout stays so.
    assert_eq!(
        nest("1. a\n1. b\n   - c|", false).as_deref(),
        Some("1. a\n1. b\n1. c|")
    );
}

#[test]
fn tab_gives_an_item_the_marker_of_the_list_it_moves_to() {
    // A new nested list starts at 1, and the list it left is renumbered.
    assert_eq!(
        nest("1. a\n2. b|\n3. c", true).as_deref(),
        Some("1. a\n   1. b|\n2. c")
    );
    // Under an item with children it joins their list, with their kind of marker.
    assert_eq!(
        nest("1. a\n   - x\n2. b|\n   more", true).as_deref(),
        Some("1. a\n   - x\n   - b|\n     more")
    );
    assert_eq!(
        nest("1. a\n   1. x\n2. b|", true).as_deref(),
        Some("1. a\n   1. x\n   2. b|")
    );
    assert_eq!(
        nest("- a\n  1. x\n- b|", true).as_deref(),
        Some("- a\n  1. x\n  2. b|")
    );
    assert_eq!(
        nest("1. a\n2. ^b\n3. c|\n4. d", true).as_deref(),
        Some("1. a\n   1. ^b\n   2. c|\n2. d")
    );
}

#[test]
fn tab_outside_list_items_is_left_to_the_caller() {
    assert_eq!(nest("text|", true), None);
    assert_eq!(nest("- a\n^text|", true), None, "not every line is an item");
    assert_eq!(nest("^\n\n|", true), None, "blank lines are no items");
    assert_eq!(nest("```\n- a|\n```", true), None, "code is not a list");
    assert_eq!(nest("* * *|", true), None);
}
