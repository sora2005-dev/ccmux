//! Code-block detection for one-click copy (Phase 4).
//!
//! A block is anything Claude explicitly marks as "copy this" by
//! placing a `[cc]` tag on the opening line of a markdown code fence.
//! The tag is a plain comment in the host language:
//!
//! ```text
//! ```bash
//! # [cc]
//! ls -la
//! ```
//! ```
//!
//! Claude Code CLI renders that as
//!
//! ```text
//! ●  # [cc]
//!    ls -la
//! ```
//!
//! The detector finds the `[cc]` row, collects the indented
//! continuation rows that follow, and returns them as a [`CodeBlock`]
//! with the marker itself stripped.
//!
//! No heuristics. No PascalCase / ASCII-ratio / punctuation sniffing.
//! If Claude doesn't mark a fence, ccmux doesn't put a badge on it —
//! we trade recall for zero false positives. The rule Claude follows
//! lives in `.company/CLAUDE.md` and is reinforced by the Claude Code
//! settings' `appendSystemPrompt`.

/// The marker string Claude is instructed to place inside a comment
/// on the first line of every code fence it wants the user to copy.
pub const COPY_MARKER: &str = "[cc]";

/// Return `true` if the character is part of Unicode box-drawing
/// (welcome banner, tips, prompt border). Rows with box chars end a
/// block — they're UI chrome, not content.
pub fn is_box_char(c: char) -> bool {
    matches!(
        c,
        '│' | '┃' | '╭' | '╰' | '╮' | '╯' | '┌' | '└' | '┐' | '┘' |
        '├' | '┤' | '┬' | '┴' | '┼' | '─' | '━' | '╌' | '╎' | '╏'
    )
}

/// One detected code block, carrying enough metadata to render a
/// badge next to it in the UI and to push the text to the clipboard.
#[derive(Debug, Clone, PartialEq)]
pub struct CodeBlock {
    /// Index of the first content row (0-based) — the marker row is
    /// intentionally not included, so badges render on the first
    /// actual code line.
    pub start_row: usize,
    /// Index of the last content row (inclusive). Equals `start_row`
    /// for a one-line block.
    pub end_row: usize,
    /// Concatenated content text, one line per row, separated by
    /// `\n`. The `[cc]` marker row and any leading indent are
    /// stripped so the text is ready to paste into a shell/editor.
    pub text: String,
}

/// Per-row snapshot metadata. The marker-based detector only needs
/// the row's raw text plus two booleans — "is this empty?" and "does
/// this contain box-drawing chars?".
#[derive(Debug, Clone)]
pub struct ColoredRow {
    /// The row's text content, one char per terminal cell; empty
    /// cells are rendered as a single space.
    pub text: String,
    /// Count of non-whitespace characters in this row. Zero means
    /// "blank" without re-scanning the string.
    pub non_empty_count: usize,
    /// Whether the row contains any box-drawing chars (welcome
    /// banners, panel borders).
    pub has_box_char: bool,
}

/// Scan the screen snapshot and return one [`CodeBlock`] per `[cc]`
/// marker found. The marker row can be either a bullet-led Claude
/// line (`●  # [cc]`) or a plain indented comment (`   # [cc]`) —
/// we only look for the literal `[cc]` substring.
///
/// A block's content is the run of non-empty, non-box,
/// non-bullet/prompt rows that follow the marker, stopping at any of:
///
///   - a blank row,
///   - a row that holds a box-drawing char,
///   - a row that starts with `●` or `❯`,
///   - another `[cc]` marker (end marker or next block start).
///
/// The marker row itself is not included in the text so a single
/// badge click pastes just the command.
pub fn detect_claude_blocks(rows: &[ColoredRow]) -> Vec<CodeBlock> {
    const BULLET: char = '●';
    const USER_PROMPT: char = '❯';

    let mut out = Vec::new();
    let mut i = 0usize;

    while i < rows.len() {
        let r = &rows[i];
        // Only marker rows open a block. Everything else is prose or
        // chrome and we just advance past it.
        if r.has_box_char || !r.text.contains(COPY_MARKER) {
            i += 1;
            continue;
        }
        i += 1;
        // Consume consecutive marker rows — the user might put both
        // an open and a close marker and we don't want the close one
        // to start a phantom block.
        while i < rows.len() && !rows[i].has_box_char && rows[i].text.contains(COPY_MARKER) {
            i += 1;
        }
        // The first content row is where badges land.
        let content_start = i;
        let mut lines: Vec<String> = Vec::new();
        while i < rows.len() {
            let r2 = &rows[i];
            // Blank row, UI chrome, or the next Claude bullet / user
            // prompt all end the block. Indentation intentionally not
            // checked — Claude Code CLI renders codefence content with
            // variable indent across versions.
            if r2.has_box_char || r2.non_empty_count == 0 {
                break;
            }
            let t2 = r2.text.trim_start();
            if t2.starts_with(BULLET) || t2.starts_with(USER_PROMPT) {
                break;
            }
            if r2.text.contains(COPY_MARKER) {
                break;
            }
            lines.push(t2.trim_end().to_string());
            i += 1;
        }
        if lines.is_empty() {
            continue;
        }
        let end = i.saturating_sub(1).max(content_start);
        out.push(CodeBlock {
            start_row: content_start,
            end_row: end,
            text: lines.join("\n"),
        });
    }
    out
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
    fn detects_marked_block() {
        let rows = vec![
            row("●  Some narrative."),
            row("●  # [cc]"),
            row("  ls -la"),
            row("  echo hi"),
            row("●  Back to narrative."),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].start_row, 2);
        assert_eq!(blocks[0].end_row, 3);
        assert_eq!(blocks[0].text, "ls -la\necho hi");
    }

    #[test]
    fn ignores_unmarked_bullet_blocks() {
        // No marker, no badge — that's the whole point. This prose
        // bullet would previously trip the heuristics.
        let rows = vec![
            row("●  Press Ctrl+C to cancel."),
            row("  Something indented that is still prose."),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert!(blocks.is_empty());
    }

    #[test]
    fn ignores_claude_cli_status_lines() {
        let rows = vec![
            row("●  Thinking"),
            row("Searched for 3 patterns, read 2 files (ctrl+o to expand)"),
            row("ccc / 28 seconds ago · HEAD · 326.8KB"),
            row("/remote-control is active · Code in CLI or at https://…"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert!(blocks.is_empty());
    }

    #[test]
    fn detects_multiple_marked_blocks() {
        let rows = vec![
            row("●  # [cc]"),
            row("  ls -la"),
            empty_row(),
            row("●  # [cc]"),
            row("  git status"),
            row("  git log --oneline -5"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "ls -la");
        assert_eq!(blocks[1].text, "git status\ngit log --oneline -5");
    }

    #[test]
    fn stops_on_box_char() {
        let rows = vec![
            row("●  # [cc]"),
            row("  echo hi"),
            box_ui_row("│ panel content │"),
            row("  echo ignored"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "echo hi");
    }

    #[test]
    fn stops_on_user_prompt() {
        let rows = vec![
            row("●  # [cc]"),
            row("  echo hi"),
            row("❯ user typed something"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].text, "echo hi");
    }

    #[test]
    fn language_agnostic_markers() {
        // Rust-style `// [cc]`, SQL-style `-- [cc]` work too.
        let rows = vec![
            row("●  // [cc]"),
            row("  fn main() {}"),
            row("  let x = 1;"),
            empty_row(),
            row("●  -- [cc]"),
            row("  SELECT * FROM t;"),
        ];
        let blocks = detect_claude_blocks(&rows);
        assert_eq!(blocks.len(), 2);
        assert_eq!(blocks[0].text, "fn main() {}\nlet x = 1;");
        assert_eq!(blocks[1].text, "SELECT * FROM t;");
    }

    #[test]
    fn empty_block_after_marker_is_dropped() {
        // If the marker row isn't followed by any content rows we
        // silently ignore it — no empty clipboard surprises.
        let rows = vec![row("●  # [cc]"), empty_row(), row("prose again")];
        let blocks = detect_claude_blocks(&rows);
        assert!(blocks.is_empty());
    }

    #[test]
    fn empty_screen_returns_nothing() {
        let blocks = detect_claude_blocks(&[]);
        assert!(blocks.is_empty());
    }
}
