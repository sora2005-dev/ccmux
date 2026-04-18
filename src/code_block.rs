//! Code-block detection for one-key copy (Phase 4).
//!
//! Claude Code CLI renders each code fence it emits with a leading
//! `●` (U+25CF) bullet on the first line and a small left-indent on
//! the continuation lines. When a single reply contains multiple
//! fences, only the first gets the bullet — the rest come back as
//! bare indented runs separated by a blank line. We key detection off
//! that convention so the live path sees `echo "hello"` and
//! `ls -la` as one block, `pwd\ndate` as another, and never confuses
//! either with the welcome banner or the `❯` user-input prompt.
//!
//! The detector is pure — it operates on a pre-materialised snapshot
//! of the terminal screen (one [`ColoredRow`] per row) so it can be
//! unit-tested without spawning a PTY.

/// Return `true` if the character is part of Unicode box-drawing (used
/// by Claude Code's UI panels: welcome banner, tips, prompt border).
/// Any row that contains one is treated as UI chrome, not code.
pub fn is_box_char(c: char) -> bool {
    matches!(
        c,
        '│' | '┃' | '╭' | '╰' | '╮' | '╯' | '┌' | '└' | '┐' | '┘' |
        '├' | '┤' | '┬' | '┴' | '┼' | '─' | '━' | '╌' | '╎' | '╏'
    )
}

/// One detected code block, carrying enough metadata to render a badge
/// next to it in the UI and to push the text to the clipboard on
/// demand.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeBlock {
    /// Index of the first content row within the screen that was
    /// scanned (0-based). Used by the UI to place the `[N]` badge.
    pub start_row: usize,
    /// Index of the last content row (inclusive). Equals `start_row`
    /// for a one-line block.
    pub end_row: usize,
    /// Inner text, one line per row, joined with `\n`. The leading
    /// bullet and per-row indent are stripped so the text is ready to
    /// paste into a shell.
    pub text: String,
}

/// One row's worth of structural metadata. The detector only needs
/// the text itself plus two booleans ("is this empty?" and "does this
/// contain box-drawing chars?"), so callers who materialise the
/// screen can skip per-cell colour tracking entirely.
#[derive(Debug, Clone)]
pub struct ColoredRow {
    /// The row's text content, one char per terminal cell, empty cells
    /// rendered as a single space.
    pub text: String,
    /// Count of non-whitespace characters in this row. Used to decide
    /// "is this a blank row?" without re-scanning the string.
    pub non_empty_count: usize,
    /// Whether the row contains any box-drawing chars, which indicate
    /// UI chrome (welcome banners, panels) rather than code content.
    pub has_box_char: bool,
}

/// Detect code blocks in a Claude Code CLI screen by following its
/// bullet convention: a code fence always starts at a line prefixed by
/// `●` (U+25CF) and continues across any row whose indent exceeds the
/// bullet row's indent. Follow-on fences in the same reply come back
/// without a leading bullet — just a blank line gap and the same
/// indent — and are detected as bullet-less runs at that indent.
///
/// Block termination rules:
///
///   - a row holds box-drawing chars (UI panel border),
///   - the row is indented less than or equal to the bullet row
///     (de-dent → back to prose),
///   - the row begins with another bullet (`●` → next block) or with
///     `❯` (U+276F — the user-input prompt marker),
///   - a blank row appears (blanks no longer extend a block; they
///     separate runs).
pub fn detect_claude_blocks(rows: &[ColoredRow]) -> Vec<CodeBlock> {
    const BULLET: char = '●';
    const USER_PROMPT: char = '❯';

    let indent_of = |s: &str| s.chars().take_while(|c| *c == ' ').count();

    let mut out = Vec::new();
    let mut i = 0usize;
    // When Claude renders multiple fences in the same reply, only the
    // first one gets a `●` bullet — the rest come back as bare
    // indented runs separated by a blank line. We remember the
    // continuation indent of the most recent bullet block so those
    // "follow-on" fences can still be picked up as their own blocks.
    let mut follow_on_indent: Option<usize> = None;

    while i < rows.len() {
        let r = &rows[i];
        let trim = r.text.trim_start();
        if r.has_box_char || trim.starts_with(USER_PROMPT) {
            follow_on_indent = None;
            i += 1;
            continue;
        }
        let is_blank = r.non_empty_count == 0;
        if is_blank {
            i += 1;
            continue;
        }

        // Case 1: bullet-led block.
        if trim.starts_with(BULLET) {
            let start = i;
            let bullet_indent = indent_of(&r.text);
            let first = trim
                .trim_start_matches(BULLET)
                .trim_start()
                .trim_end()
                .to_string();
            let mut lines = vec![first];
            i += 1;
            while i < rows.len() {
                let r2 = &rows[i];
                if r2.has_box_char || r2.non_empty_count == 0 {
                    break;
                }
                let t2 = r2.text.trim_start();
                if t2.starts_with(BULLET) || t2.starts_with(USER_PROMPT) {
                    break;
                }
                let r2_indent = indent_of(&r2.text);
                if r2_indent <= bullet_indent {
                    break;
                }
                lines.push(t2.trim_end().to_string());
                i += 1;
            }
            let end = i.saturating_sub(1).max(start);
            // Only arm the follow-on indent (and emit this block) if
            // the bullet row itself looks like code. A prose bullet
            // must not enable follow-on detection — otherwise every
            // narrative paragraph would light up the next indented
            // run as if it were code.
            if looks_like_code(lines.first().map(|s| s.as_str()).unwrap_or("")) {
                // Only read the continuation indent from a row we
                // actually consumed as part of the block. For a
                // single-line bullet block we fall back to the
                // "bullet + 2" convention instead of reading an
                // arbitrary downstream row — otherwise the next
                // unrelated line could end up setting a bogus
                // follow-on target (e.g. indent 0 → swallowing
                // the next prose paragraph).
                let cont_indent = if lines.len() > 1 {
                    indent_of(&rows[start + 1].text)
                } else {
                    bullet_indent + 2
                };
                follow_on_indent = Some(cont_indent);
                out.push(CodeBlock {
                    start_row: start,
                    end_row: end,
                    text: lines.join("\n"),
                });
            } else {
                follow_on_indent = None;
            }
            continue;
        }

        // Case 2: bullet-less follow-on run. Only valid when we've
        // already seen a code bullet block above and this row's
        // indent matches its continuation indent.
        if let Some(target) = follow_on_indent {
            let r_indent = indent_of(&r.text);
            if r_indent == target {
                let start = i;
                let mut lines = vec![trim.trim_end().to_string()];
                i += 1;
                while i < rows.len() {
                    let r2 = &rows[i];
                    if r2.has_box_char || r2.non_empty_count == 0 {
                        break;
                    }
                    let t2 = r2.text.trim_start();
                    if t2.starts_with(BULLET) || t2.starts_with(USER_PROMPT) {
                        break;
                    }
                    if indent_of(&r2.text) != target {
                        break;
                    }
                    lines.push(t2.trim_end().to_string());
                    i += 1;
                }
                let end = i.saturating_sub(1).max(start);
                // Same sanity check as Case 1 — a non-code follow-on
                // run resets the context so downstream prose lines
                // don't keep inheriting it.
                if looks_like_code(lines.first().map(|s| s.as_str()).unwrap_or("")) {
                    out.push(CodeBlock {
                        start_row: start,
                        end_row: end,
                        text: lines.join("\n"),
                    });
                } else {
                    follow_on_indent = None;
                }
                continue;
            }
        }

        // Case 3: stand-alone indented run. An indented code-looking
        // row that follows a blank or a prose line gets its own
        // block, so the second fence in a reply ("\n  # comment\n
        // ccc\n") still becomes copyable when the preceding bullet
        // block was prose. Box-drawing rows are excluded as a
        // boundary — anything immediately abutting a UI panel is
        // either panel content (handled by Case 1 via the bullet) or
        // the welcome banner's tail, neither of which should light
        // up as code.
        let r_indent = indent_of(&r.text);
        if r_indent > 0 && looks_like_code(trim.trim_end()) {
            let prev_is_boundary = i == 0
                || rows[i - 1].non_empty_count == 0
                || (!rows[i - 1].has_box_char
                    && !looks_like_code(rows[i - 1].text.trim()));
            if prev_is_boundary {
                let start = i;
                let base_indent = r_indent;
                let mut lines = vec![trim.trim_end().to_string()];
                i += 1;
                while i < rows.len() {
                    let r2 = &rows[i];
                    if r2.has_box_char || r2.non_empty_count == 0 {
                        break;
                    }
                    let t2 = r2.text.trim_start();
                    if t2.starts_with(BULLET) || t2.starts_with(USER_PROMPT) {
                        break;
                    }
                    if indent_of(&r2.text) < base_indent {
                        break;
                    }
                    if !looks_like_code(t2.trim_end()) {
                        break;
                    }
                    lines.push(t2.trim_end().to_string());
                    i += 1;
                }
                let end = i.saturating_sub(1).max(start);
                follow_on_indent = Some(base_indent);
                out.push(CodeBlock {
                    start_row: start,
                    end_row: end,
                    text: lines.join("\n"),
                });
                continue;
            }
        }

        // Anything else is prose — reset follow-on context so we
        // don't spuriously glue a later indented run to a prior
        // bullet block that's already been closed.
        follow_on_indent = None;
        i += 1;
    }

    out
}

/// Heuristic check: does this line look like a shell command (or
/// similar code) rather than prose or a Claude Code tool-call header?
///
/// The rules are intentionally permissive — we'd rather keep an
/// odd-looking command than drop it — but they need to reject:
///   - narrative bullets ("Press Ctrl+C to cancel.")
///   - tool-call headers ("Bash(cargo test)", "Update(path)")
///   - non-ASCII prose ("これは日本語の説明です")
fn looks_like_code(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return false;
    }
    if starts_with_tool_call(t) {
        return false;
    }
    if !is_mostly_ascii(t) {
        return false;
    }
    // Sentence-ending punctuation is a strong prose signal. Shell
    // pipelines and commands rarely end in these characters. `:` gets
    // caught too because section headings ("現 heuristic:",
    // "Summary:") use it and they trip the ASCII ratio check.
    if let Some(last) = t.chars().last() {
        if matches!(
            last,
            '.' | '?' | '!' | ':' | '。' | '、' | '？' | '！' | '：'
        ) {
            return false;
        }
    }
    // Markdown-style bullet list items — not shell commands.
    if t.starts_with("- ") || t.starts_with("* ") {
        return false;
    }
    // Claude Code CLI status banners (slash commands printed on the
    // transcript). Hardcoded because they collide with `/path/…`
    // absolute-path commands and would require an unbounded list.
    const CLI_STATUS_PREFIXES: &[&str] = &[
        "/remote-control",
        "/init is active",
        "/compact",
        "/status",
    ];
    for p in CLI_STATUS_PREFIXES {
        if t.starts_with(p) {
            return false;
        }
    }
    true
}

/// Strip leading comment lines from a block's text. The CLAUDE.md
/// "2-line rule" has Claude pad single-command fences with a comment
/// header so the box is drawn around them — the comment is there for
/// the detector's sake, not for the user, so we drop it on copy so
/// the shell only sees the actual command.
pub fn strip_leading_comments(text: &str) -> String {
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.peek() {
        let trimmed = line.trim_start();
        if trimmed.starts_with('#') || trimmed.starts_with("//") {
            lines.next();
        } else {
            break;
        }
    }
    lines.collect::<Vec<_>>().join("\n")
}

fn starts_with_tool_call(text: &str) -> bool {
    // Claude Code CLI renders tool use with a `PascalCase(…)` header —
    // `Bash(cargo test …)`, `Update(path/to/file)`, `WebFetch(url)`,
    // etc. The name is pure ASCII letters and starts uppercase, which
    // cleanly separates it from shell commands (`echo`, `touch` —
    // lowercase) and user symbols (`my_fn`, `Foo2` — non-letter).
    let paren = match text.find('(') {
        Some(i) => i,
        None => return false,
    };
    let name = &text[..paren];
    if name.len() < 2 {
        return false;
    }
    let first = match name.chars().next() {
        Some(c) => c,
        None => return false,
    };
    first.is_ascii_uppercase() && name.chars().all(|c| c.is_ascii_alphabetic())
}

fn is_mostly_ascii(text: &str) -> bool {
    let total = text.chars().filter(|c| !c.is_whitespace()).count();
    if total == 0 {
        return false;
    }
    let ascii = text
        .chars()
        .filter(|c| c.is_ascii() && !c.is_whitespace())
        .count();
    // Require 70 % ASCII. An English sentence would sit at 100 %, a
    // Japanese paragraph sprinkled with a few ASCII tokens would sit
    // well below 70 %.
    ascii * 10 >= total * 7
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(text: &str) -> ColoredRow {
        let non_empty = text.chars().filter(|c| !c.is_whitespace()).count();
        ColoredRow {
            text: text.to_string(),
            non_empty_count: non_empty,
            has_box_char: false,
        }
    }

    fn empty_row() -> ColoredRow {
        ColoredRow {
            text: String::new(),
            non_empty_count: 0,
            has_box_char: false,
        }
    }

    fn box_ui_row(text: &str) -> ColoredRow {
        let non_empty = text.chars().filter(|c| !c.is_whitespace()).count();
        ColoredRow {
            text: text.to_string(),
            non_empty_count: non_empty,
            has_box_char: true,
        }
    }

    #[test]
    fn detects_bullet_block() {
        let rows = vec![
            row("Some narrative"),
            row("●  echo \"hello\""),
            row("  echo \"world\""),
            row("Back to narrative"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].start_row, 1);
        assert_eq!(blocks[0].end_row, 2);
        assert_eq!(blocks[0].text, "echo \"hello\"\necho \"world\"");
    }

    #[test]
    fn keeps_uncolored_rows_in_bullet_block() {
        // Continuation rows like `ls -la` come back with zero
        // foreground color. The bullet detector must keep them —
        // that's the whole reason we moved off a color-ratio rule.
        let rows = vec![
            row("●  echo first"),
            row("  ls -la"),
            row("  echo second"),
            row("Back to narrative"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "echo first\nls -la\necho second");
    }

    #[test]
    fn detects_follow_on_fence_without_bullet() {
        // Claude renders a second fence in the same reply without a
        // leading bullet — just a blank line gap and the same indent.
        // Both runs must come back as separate blocks.
        let rows = vec![
            row("●  echo hello"),
            row("  ls -la"),
            empty_row(),
            row("  pwd"),
            row("  date"),
            row("Back to narrative"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "echo hello\nls -la");
        assert_eq!(blocks[0].start_row, 0);
        assert_eq!(blocks[0].end_row, 1);
        assert_eq!(blocks[1].text, "pwd\ndate");
        assert_eq!(blocks[1].start_row, 3);
        assert_eq!(blocks[1].end_row, 4);
    }

    #[test]
    fn follow_on_resets_after_prose() {
        let rows = vec![
            row("●  echo first"),
            row("  echo second"),
            row("Some narrative sentence"),
            row("  echo third"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "echo first\necho second");
    }

    #[test]
    fn stops_on_box_char() {
        let rows = vec![
            row("●  echo hi"),
            row("  echo there"),
            box_ui_row("│ panel content │"),
            row("  echo ignored"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "echo hi\necho there");
    }

    #[test]
    fn stops_on_user_prompt_marker() {
        let rows = vec![
            row("●  first"),
            row("  second"),
            row("❯ user typed something"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "first\nsecond");
    }

    #[test]
    fn splits_on_next_bullet() {
        let rows = vec![
            row("●  first-a"),
            row("  first-b"),
            row("●  second-a"),
            row("  second-b"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "first-a\nfirst-b");
        assert_eq!(blocks[1].text, "second-a\nsecond-b");
    }

    #[test]
    fn rejects_bulletless_colored_rows() {
        // The old false-positive: `/remote-control is active …` is
        // colored prose with no bullet. It must never come back as a
        // code block under the bullet detector.
        let rows = vec![
            row("  /remote-control is active · Code in CLI or at https://…"),
            empty_row(),
            row("Some narrative text here"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert!(blocks.is_empty());
    }

    #[test]
    fn single_line_command_is_kept() {
        // A single-line shell command at the bullet (no continuation
        // row) is still a valid one-click-copy target under the new
        // heuristic.
        let rows = vec![row("●  echo hi"), row("echo not-indented")];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "echo hi");
    }

    #[test]
    fn single_line_prose_with_period_is_dropped() {
        // A bullet paragraph ending in a period is prose, not code.
        let rows = vec![
            row("●  Press Ctrl+C to cancel."),
            empty_row(),
            row("Regular prose on the next line."),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert!(blocks.is_empty());
    }

    #[test]
    fn drops_tool_call_headers() {
        // Claude Code CLI renders tool invocations with a bullet and
        // two-line blurb, e.g. `Bash(cargo test …)` + path. These
        // look like code but are not meant to be copied. The same
        // applies to `Update(path)`, `Read(path)`, etc.
        let rows = vec![
            row("●  Bash(cargo test code_block 2>&1 | tail -5)"),
            row("   running target/release/ccmux.exe"),
        ];
        assert!(detect_claude_blocks(&rows).is_empty());

        let rows = vec![
            row("●  Update(.company/engineering/prototypes/ccmux/src/code_block.rs)"),
            row("   Added 48 lines"),
        ];
        assert!(detect_claude_blocks(&rows).is_empty());
    }

    #[test]
    fn tool_call_heuristic_keeps_lowercase_commands() {
        // A genuine shell fence whose first word happens to look
        // parenthesis-adjacent (e.g. `touch(foo)` — unlikely but
        // possible) is still lowercase and therefore not a tool call.
        let rows = vec![
            row("●  touch /tmp/file"),
            row("  echo done"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "touch /tmp/file\necho done");
    }

    #[test]
    fn strip_leading_comments_drops_header() {
        let text = "# run the build\ncargo build --release";
        assert_eq!(strip_leading_comments(text), "cargo build --release");
    }

    #[test]
    fn strip_leading_comments_drops_multiple_headers() {
        let text = "# step 1\n# step 2\nmake test\nmake install";
        assert_eq!(
            strip_leading_comments(text),
            "make test\nmake install"
        );
    }

    #[test]
    fn strip_leading_comments_keeps_inline_comments() {
        // Comments that appear after the first real command line are
        // kept — they might be meaningful code annotations.
        let text = "cargo build\n# a note in the middle\ncargo test";
        assert_eq!(
            strip_leading_comments(text),
            "cargo build\n# a note in the middle\ncargo test"
        );
    }

    #[test]
    fn strip_leading_comments_handles_slash_slash() {
        let text = "// explanation\nlet x = 1;";
        assert_eq!(strip_leading_comments(text), "let x = 1;");
    }

    #[test]
    fn drops_japanese_prose_bullet_paragraph() {
        // A Japanese paragraph that happened to wrap with `●` at the
        // start of a later row must not come back as code.
        let rows = vec![
            row("●  これはコードではなく日本語の説明文です"),
            row("  バッジは付くべきではない"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert!(blocks.is_empty());
    }
}
