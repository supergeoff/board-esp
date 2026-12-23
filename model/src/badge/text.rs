//! Cleans the texts of the phone before the scene draws them.

use alloc::string::String;
use alloc::vec::Vec;

/// Every character that the badge font embeds. `ui/badge.slint` repeats it, and a test
/// keeps both equal, because Slint only embeds the characters of its own strings.
pub const CHARSET: &str = concat!(
    " !\"#$%&'()*+,-./0123456789:;<=>?@ABCDEFGHIJKLMNOPQRSTUVWXYZ[\\]^_`",
    "abcdefghijklmnopqrstuvwxyz{|}~",
    "àâäáãçéèêëíîïñóôöõúùûüÿœæÀÂÄÁÇÉÈÊËÍÎÏÑÓÔÖÚÙÛÜŸŒÆ",
    "«»‘’“”€£…°–—•·×÷±µ§²³",
);

/// What stands for a title with nothing to show.
const UNTITLED: &str = "Sans titre";

/// Keeps what the font can draw, drops the simple Markdown and joins the spaces.
// The estimate comes from the string iterators; no large buffer lives on the stack.
#[allow(clippy::large_stack_frames)]
pub fn printable(text: &str) -> String {
    let mut out = String::new();
    let mut blank = false;
    for line in text.lines() {
        let line = clean_line(line);
        if line.is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        if core::mem::take(&mut blank) {
            out.push('\n');
        }
        out.push_str(&line);
    }
    out
}

/// A title on one line, never empty.
pub fn title(text: &str) -> String {
    let title = printable(text).replace('\n', " ");
    if title.is_empty() {
        String::from(UNTITLED)
    } else {
        title
    }
}

// Same estimate as `printable`.
#[allow(clippy::large_stack_frames)]
fn clean_line(line: &str) -> String {
    let line = line.trim().trim_start_matches('#').trim_start();
    let (bullet, line) = match line.strip_prefix("* ") {
        Some(item) => ("- ", item),
        None => ("", line),
    };
    let line = unlink(line).replace("**", "").replace("__", "");
    let line = spell(&line);
    let mut kept = String::from(bullet);
    for word in drop_emphasis(&line).split_whitespace() {
        let word: String = word.chars().filter_map(drawable).collect();
        if word.is_empty() {
            continue;
        }
        if kept.len() > bullet.len() {
            kept.push(' ');
        }
        kept.push_str(&word);
    }
    kept
}

fn drawable(c: char) -> Option<char> {
    match c {
        '`' => None,
        '→' | '⇒' | '←' | '‐' | '‑' | '−' => Some('-'),
        c => CHARSET.contains(c).then_some(c),
    }
}

/// The signs the font lacks, written with those it has.
fn spell(line: &str) -> String {
    let mut out = String::new();
    for c in line.chars() {
        match c {
            '≤' => out.push_str("<="),
            '≥' => out.push_str(">="),
            '≠' => out.push_str("!="),
            '½' => {
                // "2½" is not "21/2".
                if out.ends_with(|c: char| c.is_ascii_digit()) {
                    out.push(' ');
                }
                out.push_str("1/2");
            }
            c => out.push(c),
        }
    }
    out
}

/// `[label](address)` becomes `label`.
fn unlink(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some((before, label, after)) = next_link(rest) {
        out.push_str(before);
        out.push_str(label);
        rest = after;
    }
    out.push_str(rest);
    out
}

fn next_link(text: &str) -> Option<(&str, &str, &str)> {
    let middle = text.find("](")?;
    let open = text[..middle].rfind('[')?;
    let close = middle + text[middle..].find(')')?;
    Some((&text[..open], &text[open + 1..middle], &text[close + 1..]))
}

/// An asterisk alone between two spaces, or between two digits, is a multiplication; any
/// other one is emphasis.
fn drop_emphasis(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let spaced = |i: usize| chars.get(i).is_some_and(|c| c.is_whitespace());
    let digit = |i: usize| chars.get(i).is_some_and(char::is_ascii_digit);
    let keeps =
        |i: usize| i > 0 && (spaced(i - 1) && spaced(i + 1) || digit(i - 1) && digit(i + 1));
    chars
        .iter()
        .enumerate()
        .filter(|&(i, &c)| c != '*' || keeps(i))
        .map(|(_, &c)| c)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_goes_and_french_stays() {
        assert_eq!(
            printable("**Oui**, l'œuf coûte 3 €"),
            "Oui, l'œuf coûte 3 €"
        );
        assert_eq!(
            printable("## Titre\n`code` *ici* __là__"),
            "Titre\ncode ici là"
        );
        assert_eq!(
            printable("2 * 3, voir [le guide](http://x)"),
            "2 * 3, voir le guide"
        );
    }

    #[test]
    fn a_multiplication_keeps_its_asterisk() {
        assert_eq!(printable("3*4 = 12"), "3*4 = 12");
        assert_eq!(printable("2*3*4"), "2*3*4");
        assert_eq!(printable("*3* et a*b"), "3 et ab");
        assert_eq!(printable("a*4"), "a4");
        // Once the underscores are gone, the asterisk stands alone near the start.
        assert_eq!(printable("__ * b"), "* b");
    }

    #[test]
    fn missing_signs_are_spelled_out() {
        assert_eq!(printable("a ≤ b ≥ c ≠ d"), "a <= b >= c != d");
        assert_eq!(printable("½ litre, 2½ h"), "1/2 litre, 2 1/2 h");
        assert!("<=>!/12".chars().all(|c| CHARSET.contains(c)));
    }

    #[test]
    fn unknown_characters_go() {
        assert_eq!(printable("a → b 🙂"), "a - b");
        assert_eq!(printable("12\u{a0}h\u{202f}?\tOui"), "12 h ? Oui");
    }

    #[test]
    fn lines_stay_and_blanks_shrink() {
        assert_eq!(printable("- un\n- deux"), "- un\n- deux");
        assert_eq!(printable("* un\r\n\n\n\n  deux  \n"), "- un\n\ndeux");
    }

    #[test]
    fn an_empty_title_has_a_name() {
        assert_eq!(title(" 🙂 "), "Sans titre");
        assert_eq!(title("Un\ntitre"), "Un titre");
    }
}
