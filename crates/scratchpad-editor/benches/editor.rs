//! Editing engine benchmarks (PLAN §38): opening, inserting into and deleting from large documents, searching,
//! and Markdown parsing and styling. Inputs are generated, so results are reproducible without fixture files.

use std::hint::black_box;
use std::ops::Range;

use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use scratchpad_editor::markdown::{MarkdownOptions, MarkdownState, Section};
use scratchpad_editor::search::{CaseSensitivity, adjust_matches, find_all};
use scratchpad_editor::{ByteOffset, Editor, Motion, Selection};

const KB: usize = 1024;
const MB: usize = 1024 * KB;

/// Markdown-like text of roughly `size` bytes with a mix of headings, list items, prose and some non-ASCII.
fn markdown(size: usize) -> String {
    let blocks = [
        "## Section heading\n\n",
        "- a list item with **bold** text and a [link](https://example.com)\n",
        "Plain prose that goes on for a while, much like a real note would, with café and 日本語 mixed in.\n",
        "\n",
        "```rust\nfn main() { println!(\"hello\"); }\n```\n",
    ];
    let mut text = String::with_capacity(size + 128);
    for block in blocks.iter().cycle() {
        if text.len() >= size {
            break;
        }
        text.push_str(block);
    }
    text
}

fn open(c: &mut Criterion) {
    let mut group = c.benchmark_group("open");
    for (name, size) in [
        ("1KB", KB),
        ("100KB", 100 * KB),
        ("1MB", MB),
        ("10MB", 10 * MB),
    ] {
        let text = markdown(size);
        group.bench_function(name, |b| b.iter(|| Editor::from_text(black_box(&text))));
    }
    let crlf = markdown(MB).replace('\n', "\r\n");
    group.bench_function("1MB_crlf", |b| {
        b.iter(|| Editor::from_text(black_box(&crlf)))
    });
    group.finish();
}

/// One keystroke at a given position of a 10 MB document, including history recording.
fn insert(c: &mut Criterion) {
    let mut group = c.benchmark_group("insert_10MB");
    let base = Editor::from_text(&markdown(10 * MB));
    for (name, fraction) in [("beginning", 0.0), ("middle", 0.5), ("end", 1.0)] {
        let mut editor = base.clone();
        let offset = ByteOffset((editor.buffer().len() as f64 * fraction) as usize);
        editor.move_to(offset, false);
        group.bench_function(name, |b| b.iter(|| editor.insert_text(black_box("x"))));
    }
    group.finish();
}

fn delete(c: &mut Criterion) {
    let mut group = c.benchmark_group("delete_10MB");
    let base = Editor::from_text(&markdown(10 * MB));
    let middle = base.buffer().len() / 2;
    for (name, len) in [("1KB", KB), ("1MB", MB)] {
        let range = ByteOffset(middle)..ByteOffset(middle + len);
        // Cloning a rope is O(1), so each iteration deletes from a fresh copy of the document.
        group.bench_function(name, |b| {
            b.iter_batched(
                || base.clone(),
                |mut editor| {
                    editor.replace_range(range.clone(), "");
                    editor
                },
                BatchSize::SmallInput,
            )
        });
    }
    group.finish();
}

/// What a save or crash recovery snapshot of a 10 MB document costs: serializing the text (what the writer does
/// off the UI thread, and the UI thread did before ADR 0111) versus taking a snapshot on the UI thread, which
/// makes the next keystroke copy the rope nodes it touches.
fn save(c: &mut Criterion) {
    let mut group = c.benchmark_group("save_10MB");
    let mut editor = Editor::from_text(&markdown(10 * MB));
    group.bench_function("to_text", |b| b.iter(|| black_box(&editor).to_text()));
    group.bench_function("snapshot", |b| {
        b.iter(|| black_box(editor.buffer()).snapshot())
    });
    group.bench_function("snapshot_and_keystroke", |b| {
        b.iter_with_large_drop(|| {
            let snapshot = editor.buffer().snapshot();
            editor.insert_text(black_box("x"));
            snapshot
        })
    });
    group.finish();
}

/// Cursor motions that walk a whole 1 MB line: vertical movement counts grapheme columns from the line start.
/// Flags are the worst case, as each one's extent depends on every regional indicator before it.
fn long_line_motion(c: &mut Criterion) {
    let mut group = c.benchmark_group("motion_1MB_line");
    for (name, unit) in [("ascii", "a"), ("flags", "🇩🇪")] {
        let line = unit.repeat(MB / unit.len());
        let mut base = Editor::from_text(&format!("{line}\n{line}"));
        base.move_cursor(Motion::LineEnd, false);
        group.bench_function(format!("down_{name}"), |b| {
            b.iter_batched(
                || base.clone(),
                |mut editor| editor.move_cursor(Motion::Down, false),
                BatchSize::SmallInput,
            )
        });
        group.bench_function(format!("word_left_{name}"), |b| {
            b.iter_batched(
                || base.clone(),
                |mut editor| editor.move_cursor(Motion::WordLeft, false),
                BatchSize::SmallInput,
            )
        });
    }
    group.finish();
}

fn search(c: &mut Criterion) {
    let mut group = c.benchmark_group("search_1MB");
    let editor = Editor::from_text(&markdown(MB));
    let text = editor.buffer().normalized_text();
    group.bench_function("rare_insensitive", |b| {
        b.iter(|| {
            find_all(
                black_box(&text),
                "NotInTheText",
                CaseSensitivity::Insensitive,
            )
        })
    });
    group.bench_function("common_insensitive", |b| {
        b.iter(|| find_all(black_box(&text), "Bold", CaseSensitivity::Insensitive))
    });
    group.bench_function("common_sensitive", |b| {
        b.iter(|| find_all(black_box(&text), "bold", CaseSensitivity::Sensitive))
    });
    group.bench_function("buffer_to_string", |b| {
        b.iter(|| black_box(editor.buffer()).normalized_text())
    });
    group.finish();
}

/// What the open find bar adds to a keystroke in a 10 MB document while it searches for "e": keeping about a
/// million matches in step with the edit.
fn search_keystroke(c: &mut Criterion) {
    let mut group = c.benchmark_group("find_adjust_matches_10MB");
    let base = Editor::from_text(&markdown(10 * MB));
    let matches = find_all(
        &base.buffer().normalized_text(),
        "e",
        CaseSensitivity::Insensitive,
    );
    for (name, fraction) in [("beginning", 0.0), ("end", 1.0)] {
        let mut editor = base.clone();
        editor.move_to(
            ByteOffset((editor.buffer().len() as f64 * fraction) as usize),
            false,
        );
        let version = editor.buffer().version();
        editor.insert_text("x");
        let change = *editor
            .buffer()
            .changes_since(version)
            .unwrap()
            .next()
            .unwrap();
        group.bench_function(name, |b| {
            b.iter_batched_ref(
                || matches.clone(),
                |matches| adjust_matches(matches, black_box(&change)),
                BatchSize::LargeInput,
            )
        });
    }
    group.finish();
}

/// Splitting a document into block regions (what opening costs) and parsing all of them (the worst case for
/// a renderer, which normally parses only visible regions).
fn markdown_parse(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_parse");
    for (name, size) in [("100KB", 100 * KB), ("1MB", MB), ("10MB", 10 * MB)] {
        let editor = Editor::from_text(&markdown(size));
        let buffer = editor.buffer();
        group.bench_function(format!("scan_{name}"), |b| {
            b.iter(|| MarkdownState::new(black_box(buffer)))
        });
        group.bench_function(format!("full_{name}"), |b| {
            b.iter(|| {
                MarkdownState::new(black_box(buffer))
                    .decorations(buffer, ByteOffset(0)..buffer.end())
            })
        });
    }
    group.finish();
}

/// Keystrokes in a parsed 10 MB document, each followed by what the view does next: styling the edited line,
/// which syncs the Markdown state and reparses the edited region. Each iteration types a char and deletes it
/// again (two keystrokes), so the document does not grow during the measurement.
fn markdown_keystroke(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_two_keystrokes_10MB");
    let base = Editor::from_text(&markdown(10 * MB));
    for (name, fraction) in [("beginning", 0.0), ("middle", 0.5), ("end", 1.0)] {
        let mut editor = base.clone();
        let offset = ByteOffset((editor.buffer().len() as f64 * fraction) as usize);
        editor.move_to(offset, false);
        let mut markdown = MarkdownState::new(editor.buffer());
        markdown.decorations(editor.buffer(), ByteOffset(0)..editor.buffer().end());
        let line = editor.buffer().line_of(offset);
        group.bench_function(name, |b| {
            b.iter(|| {
                editor.insert_text(black_box("x"));
                markdown.styled_lines(editor.buffer(), line..line + 1, Some(editor.selection()));
                editor.backspace();
                markdown.styled_lines(editor.buffer(), line..line + 1, Some(editor.selection()))
            })
        });
    }
    group.finish();
}

/// Styling a screenful of lines in the middle of a parsed 1 MB document, as the view does every frame.
fn markdown_styled_screen(c: &mut Criterion) {
    let editor = Editor::from_text(&markdown(MB));
    let buffer = editor.buffer();
    let mut markdown = MarkdownState::new(buffer);
    markdown.decorations(buffer, ByteOffset(0)..buffer.end());
    let first = buffer.line_count() / 2;
    let selection = Selection::cursor(buffer.line_start(first + 10));
    c.bench_function("markdown_styled_lines_50", |b| {
        b.iter(|| markdown.styled_lines(buffer, black_box(first..first + 50), Some(selection)))
    });
}

/// Styling one 96 KB line of 16k bold words: the cost must grow linearly with the spans on a line.
fn markdown_styled_long_line(c: &mut Criterion) {
    let editor = Editor::from_text(&"**a** ".repeat(16_000));
    let buffer = editor.buffer();
    let mut markdown = MarkdownState::new(buffer);
    c.bench_function("markdown_styled_long_line", |b| {
        b.iter(|| {
            markdown.styled_lines(
                buffer,
                black_box(0..1),
                Some(Selection::cursor(ByteOffset(0))),
            )
        })
    });
}

/// Parsing all of a 1 MB document of prose, which is all text to scan for bare addresses (ADR 0187): without
/// any (only the quick check runs on each text event) and with an address or two in most paragraphs.
fn markdown_parse_prose(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_parse_prose_1MB");
    let prose = "A long paragraph of prose, the kind a note is mostly made of. It has sentences, commas and \
                 full stops; some words are *emphasised* and some café or 日本語 mixed in.\n\n";
    let addresses = "A paragraph that cites https://example.com/a/b?c=d (and www.example.org/x) or writes to \
                     someone@example.net, with time: 10:30 and a ratio 1:2 for the quick check to pass.\n\n";
    for (name, block) in [("plain", prose), ("addresses", addresses)] {
        let editor = Editor::from_text(&block.repeat(MB / block.len()));
        let buffer = editor.buffer();
        group.bench_function(name, |b| {
            b.iter(|| {
                MarkdownState::new(black_box(buffer))
                    .decorations(buffer, ByteOffset(0)..buffer.end())
            })
        });
    }
    group.finish();
}

/// Parsing all of a 1 MB document of prose with every option on (ADR 0190): without any `==`, `$` or `:` (only
/// the quick checks run on each text event), and with highlights, math, emoji shortcodes and their lookalikes
/// (unknown shortcodes, times, prices, `===`) in every paragraph. Styling a screenful of the latter is the
/// per-frame cost.
fn markdown_parse_extensions(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_parse_extensions_1MB");
    let prose = "A long paragraph of prose, the kind a note is mostly made of. It has sentences, commas and \
                 full stops; some words are *emphasised* and some café or 日本語 mixed in.\n\n";
    let marked = "A paragraph with ==highlighted words== and ==*more*== of them, math $x^2 + y^2$ and \
                  $$\\sum_i i$$, emoji :smile: :+1: :tada: and :not_one:, at 10:30:45 for $5, a == b, ===.\n\n";
    for (name, block) in [("none", prose), ("many", marked)] {
        let editor = Editor::from_text(&block.repeat(MB / block.len()));
        let buffer = editor.buffer();
        group.bench_function(name, |b| {
            b.iter(|| {
                MarkdownState::with_options(black_box(buffer), MarkdownOptions::ALL)
                    .decorations(buffer, ByteOffset(0)..buffer.end())
            })
        });
    }
    let editor = Editor::from_text(&marked.repeat(MB / marked.len()));
    let buffer = editor.buffer();
    let mut markdown = MarkdownState::with_options(buffer, MarkdownOptions::ALL);
    markdown.decorations(buffer, ByteOffset(0)..buffer.end());
    let first = buffer.line_count() / 2;
    let selection = Selection::cursor(buffer.line_start(first + 10));
    group.bench_function("styled_lines_50_many", |b| {
        b.iter(|| markdown.styled_lines(buffer, black_box(first..first + 50), Some(selection)))
    });
    group.finish();
}

/// A note with a 200-row table of three columns between paragraphs (ADR 0186).
fn table_note() -> String {
    table_note_of(200)
}

/// A note with a table of `rows` rows of three columns between paragraphs.
fn table_note_of(rows: usize) -> String {
    let mut text = String::from(
        "Some prose before the table.\n\n| Name | **Status** | Notes |\n|:--|:-:|--:|\n",
    );
    for row in 0..rows {
        text.push_str(&format!(
            "| item {row} | *open* | a `note` with \\| a pipe |\n"
        ));
    }
    text.push_str("\nSome prose after the table.\n");
    text
}

/// Typing in the middle of a 200-row table, each keystroke followed by what the view does next for a
/// screen of the table's lines: style each line and look up its table (two keystrokes per iteration, as
/// above). And styling all of its rows away from the cursor, which is what measuring its grid costs the
/// engine.
fn markdown_table(c: &mut Criterion) {
    let mut editor = Editor::from_text(&table_note());
    let row = 100;
    editor.move_to(ByteOffset(editor.buffer().line_start(row).0 + 4), false);
    let mut markdown = MarkdownState::new(editor.buffer());
    markdown.decorations(editor.buffer(), ByteOffset(0)..editor.buffer().end());
    let screen = row - 25..row + 25;
    let restyle = |editor: &Editor, markdown: &mut MarkdownState| {
        for line in screen.clone() {
            let selection = Some(editor.selection());
            markdown.styled_lines(editor.buffer(), line..line + 1, selection);
            markdown.table(editor.buffer(), line, selection);
        }
    };
    c.bench_function("markdown_table_two_keystrokes_200_rows", |b| {
        b.iter(|| {
            editor.insert_text(black_box("x"));
            restyle(&editor, &mut markdown);
            editor.backspace();
            restyle(&editor, &mut markdown);
        })
    });
    let away = Some(Selection::cursor(ByteOffset(0)));
    let lines = editor.buffer().line_count();
    c.bench_function("markdown_table_style_200_rows", |b| {
        b.iter(|| {
            for start in (2..lines).step_by(64) {
                markdown.styled_lines(editor.buffer(), start..(start + 64).min(lines), away);
            }
        })
    });
}

/// How the cost of a table grows with its length (ADR 0186): a keystroke in its middle (which reparses the
/// table, one region), then styling 50 of its lines one at a time and looking up their table, as the view does;
/// and the styling and lookups alone, with the table parsed.
fn markdown_table_lengths(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_table_rows");
    group.sample_size(20);
    for rows in [200, 2_000, 10_000] {
        let mut editor = Editor::from_text(&table_note_of(rows));
        let row = 4 + rows / 2;
        editor.move_to(ByteOffset(editor.buffer().line_start(row).0 + 4), false);
        let mut markdown = MarkdownState::new(editor.buffer());
        markdown.decorations(editor.buffer(), ByteOffset(0)..editor.buffer().end());
        let screen = row - 25..row + 25;
        let restyle = |editor: &Editor, markdown: &mut MarkdownState| {
            for line in screen.clone() {
                let selection = Some(editor.selection());
                markdown.styled_lines(editor.buffer(), line..line + 1, selection);
                markdown.table(editor.buffer(), line, selection);
            }
        };
        group.bench_function(format!("keystroke_and_restyle_50_lines_{rows}"), |b| {
            b.iter(|| {
                editor.insert_text(black_box("x"));
                restyle(&editor, &mut markdown);
                editor.backspace();
            })
        });
        markdown.decorations(editor.buffer(), ByteOffset(0)..editor.buffer().end());
        group.bench_function(format!("restyle_50_lines_{rows}"), |b| {
            b.iter(|| restyle(&editor, &mut markdown))
        });
    }
    group.finish();
}

/// Folding (ADR 0194) in a parsed 10 MB note under one `#` heading: the section of that heading runs to the
/// end, the longest scan there is; listing every section heading (Fold all); and a keystroke followed by what
/// the view does with that section folded: styling the edited line and working out the fold again.
fn markdown_sections(c: &mut Criterion) {
    let mut group = c.benchmark_group("markdown_sections_10MB");
    let mut editor = Editor::from_text(&format!("# Title\n\n{}", markdown(10 * MB)));
    let mut markdown = MarkdownState::new(editor.buffer());
    markdown.decorations(editor.buffer(), ByteOffset(0)..editor.buffer().end());
    group.bench_function("whole_note_section", |b| {
        b.iter(|| markdown.section_body(editor.buffer(), black_box(0)))
    });
    group.bench_function("all_headings", |b| {
        b.iter(|| markdown.section_headings(black_box(editor.buffer())))
    });
    let headings = markdown.section_headings(editor.buffer());
    group.bench_function("every_section_body", |b| {
        b.iter(|| {
            for &heading in &headings {
                black_box(markdown.section_body(editor.buffer(), heading));
            }
        })
    });
    let offset = ByteOffset(editor.buffer().len() / 2);
    editor.move_to(offset, false);
    let line = editor.buffer().line_of(offset);
    group.bench_function("two_keystrokes_with_the_note_folded", |b| {
        b.iter(|| {
            editor.insert_text(black_box("x"));
            markdown.styled_lines(editor.buffer(), line..line + 1, Some(editor.selection()));
            markdown.section_body(editor.buffer(), 0);
            editor.backspace();
            markdown.styled_lines(editor.buffer(), line..line + 1, Some(editor.selection()));
            markdown.section_body(editor.buffer(), 0)
        })
    });
    // As the view's folds do with every section folded (Fold all): after each keystroke, work out again only
    // the sections that meet the text whose structure changed, then list the lines hidden.
    let mut folds: Vec<(usize, Section)> = headings
        .iter()
        .filter_map(|&heading| Some((heading, markdown.section(editor.buffer(), heading)?)))
        .collect();
    let mut since = editor.buffer().version();
    markdown.sections_changed_since(editor.buffer(), since);
    group.bench_function("two_keystrokes_with_every_section_folded", |b| {
        b.iter(|| {
            for backspace in [false, true] {
                if backspace {
                    editor.backspace();
                } else {
                    editor.insert_text(black_box("x"));
                }
                let buffer = editor.buffer();
                let changed = markdown.sections_changed_since(buffer, since).unwrap();
                since = buffer.version();
                let first = buffer.line_of(changed.start);
                let last = buffer.line_of(ByteOffset(changed.end.0 - 1));
                for (heading, section) in
                    folds.iter_mut().take_while(|(heading, _)| *heading <= last)
                {
                    if section.end >= first {
                        *section = markdown.section(buffer, *heading).unwrap();
                    }
                }
                let hidden: Vec<Range<usize>> = folds
                    .iter()
                    .map(|(_, section)| section.body.clone())
                    .collect();
                black_box(hidden);
            }
        })
    });
    group.finish();
}

criterion_group!(
    benches,
    open,
    insert,
    delete,
    save,
    long_line_motion,
    search,
    search_keystroke,
    markdown_parse,
    markdown_keystroke,
    markdown_styled_screen,
    markdown_styled_long_line,
    markdown_parse_prose,
    markdown_parse_extensions,
    markdown_table,
    markdown_table_lengths,
    markdown_sections
);
criterion_main!(benches);
