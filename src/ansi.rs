//! Small, safe ANSI SGR to HTML converter for Portage build logs.
//!
//! The input is escaped first (every character goes through [`escape_html`]
//! before it reaches the output), then only a fixed set of SGR codes (16
//! foreground colours, bold, reset) is mapped to `<span class="ansi-..">`.
//! Every other escape sequence (cursor movement, OSC, charset, ...) is
//! dropped. Malformed or truncated sequences never panic.

/// Longest CSI/OSC body inspected before the sequence is given up.
const MAX_SEQ: usize = 64;

/// Escape the five HTML-significant characters.
pub fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    push_escaped(&mut out, s);
    out
}

fn push_escaped(out: &mut String, s: &str) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
struct Style {
    fg: Option<u8>,
    bold: bool,
}

/// Parsed escape sequence.
enum Seq {
    /// SGR codes (`ESC [ .. m`).
    Sgr(Vec<u32>),
    /// Anything else: consumed and ignored.
    Skip,
}

/// Consume an escape sequence starting right after the ESC byte.
fn parse_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) -> Seq {
    match chars.next() {
        Some('[') => {
            let mut body = String::new();
            for c in chars.by_ref() {
                if ('\u{40}'..='\u{7e}').contains(&c) {
                    if c != 'm' {
                        return Seq::Skip;
                    }
                    let codes = if body.is_empty() {
                        vec![0]
                    } else {
                        body.split(';')
                            .map(|p| p.parse::<u32>().unwrap_or(0))
                            .collect()
                    };
                    return Seq::Sgr(codes);
                }
                // Parameter / intermediate bytes only; anything else aborts.
                if !('\u{20}'..='\u{3f}').contains(&c) || body.len() >= MAX_SEQ {
                    return Seq::Skip;
                }
                body.push(c);
            }
            Seq::Skip
        }
        Some(']') => {
            // OSC: ends at BEL or ESC \.
            let mut n = 0;
            while let Some(c) = chars.next() {
                n += 1;
                if c == '\u{7}' || n > 4096 {
                    break;
                }
                if c == '\u{1b}' {
                    chars.next_if_eq(&'\\');
                    break;
                }
            }
            Seq::Skip
        }
        // Two-character sequences such as `ESC ( B`: drop the next char.
        Some('(' | ')') => {
            chars.next();
            Seq::Skip
        }
        _ => Seq::Skip,
    }
}

fn apply_sgr(style: &mut Style, codes: &[u32]) {
    let mut i = 0;
    while i < codes.len() {
        match codes[i] {
            0 => *style = Style::default(),
            1 => style.bold = true,
            22 => style.bold = false,
            30..=37 => style.fg = Some((codes[i] - 30) as u8),
            90..=97 => style.fg = Some((codes[i] - 90 + 8) as u8),
            39 => style.fg = None,
            // Extended colours: skip their arguments, keep the style.
            38 | 48 => match codes.get(i + 1) {
                Some(5) => i += 2,
                Some(2) => i += 4,
                _ => {}
            },
            _ => {}
        }
        i += 1;
    }
}

fn open_span(out: &mut String, style: Style) {
    out.push_str("<span class=\"");
    let mut first = true;
    if let Some(n) = style.fg {
        out.push_str(&format!("ansi-c{n}"));
        first = false;
    }
    if style.bold {
        if !first {
            out.push(' ');
        }
        out.push_str("ansi-bold");
    }
    out.push_str("\">");
}

/// Convert text with ANSI escapes to escaped HTML with colour spans.
/// `\r` and other C0 controls (except `\n`, `\t`) are dropped.
pub fn ansi_to_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + input.len() / 4);
    let mut chars = input.chars().peekable();
    let mut style = Style::default();
    let mut open = Style::default();
    let mut buf = String::new();
    // Flush pending text under the style that was active when it arrived.
    let flush = |out: &mut String, buf: &mut String, style: Style, open: &mut Style| {
        if buf.is_empty() {
            return;
        }
        if style != *open {
            if *open != Style::default() {
                out.push_str("</span>");
            }
            if style != Style::default() {
                open_span(out, style);
            }
            *open = style;
        }
        push_escaped(out, buf);
        buf.clear();
    };
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                if let Seq::Sgr(codes) = parse_escape(&mut chars) {
                    flush(&mut out, &mut buf, style, &mut open);
                    apply_sgr(&mut style, &codes);
                }
            }
            '\n' | '\t' => buf.push(c),
            c if c.is_control() => {}
            c => buf.push(c),
        }
    }
    flush(&mut out, &mut buf, style, &mut open);
    if open != Style::default() {
        out.push_str("</span>");
    }
    out
}

/// Remove every escape sequence and control character (keeps `\n`, `\t`).
pub fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                parse_escape(&mut chars);
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_colours_and_reset() {
        let h = ansi_to_html("\u{1b}[32m * \u{1b}[39;49;00mPackage: x");
        assert_eq!(h, "<span class=\"ansi-c2\"> * </span>Package: x");
    }

    #[test]
    fn bold_and_bright() {
        assert_eq!(
            ansi_to_html("\u{1b}[1;31mE\u{1b}[0m"),
            "<span class=\"ansi-c1 ansi-bold\">E</span>"
        );
        assert_eq!(
            ansi_to_html("\u{1b}[92mG"),
            "<span class=\"ansi-c10\">G</span>"
        );
        assert_eq!(ansi_to_html("\u{1b}[mx"), "x");
    }

    #[test]
    fn escapes_html_before_anything() {
        let h = ansi_to_html("<script>alert(1)</script> & \"q\" '");
        assert!(!h.contains("<script"));
        assert!(h.contains("&lt;script&gt;"));
        assert!(h.contains("&amp;"));
        let h = ansi_to_html("\u{1b}[31m<b>x</b>\u{1b}[0m");
        assert!(!h.contains("<b>"));
    }

    #[test]
    fn unknown_escapes_are_stripped() {
        assert_eq!(ansi_to_html("a\u{1b}[2Jb\u{1b}[1;5Hc"), "abc");
        assert_eq!(ansi_to_html("a\u{1b}]0;title\u{7}b"), "ab");
        assert_eq!(ansi_to_html("a\u{1b}]0;t\u{1b}\\b"), "ab");
        assert_eq!(ansi_to_html("a\u{1b}(Bb"), "ab");
        assert_eq!(ansi_to_html("a\rb\u{0}c"), "abc");
        assert_eq!(ansi_to_html("\u{1b}[38;5;200mx"), "x");
        assert_eq!(strip_ansi("\u{1b}[32m * \u{1b}[39mok\r\n"), " * ok\n");
    }

    #[test]
    fn malformed_never_panics() {
        for s in [
            "\u{1b}",
            "\u{1b}[",
            "\u{1b}[3",
            "\u{1b}[31",
            "\u{1b}]",
            "\u{1b}]abc",
            "\u{1b}[;;;;m",
            "\u{1b}[99999999999999999999m",
            "\u{1b}[\u{e8}m",
            "\u{1b}\u{1b}\u{1b}[1m",
            "\u{1b}[38;5m",
            "\u{1b}[38;2;1m",
            "\u{1b}(",
        ] {
            let _ = ansi_to_html(s);
            let _ = strip_ansi(s);
        }
        let long = format!("\u{1b}[{}m", "1;".repeat(500));
        let _ = ansi_to_html(&long);
        assert_eq!(ansi_to_html("x\u{1b}[31"), "x");
    }

    #[test]
    fn spans_are_balanced() {
        let h = ansi_to_html("\u{1b}[31ma\u{1b}[32mb\u{1b}[0mc\u{1b}[1md");
        assert_eq!(h.matches("<span").count(), h.matches("</span>").count());
    }
}
