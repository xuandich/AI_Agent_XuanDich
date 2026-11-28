//! Turn the model's Markdown-ish output into Telegram HTML (code blocks, inline code, bold)
//! and split long replies into message-sized chunks.

pub fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

/// Fenced blocks become <pre><code>, `inline` becomes <code>, **bold** becomes <b>; everything
/// else is escaped. Unmatched markers are left as plain text so the result is always valid HTML.
pub fn to_html(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find("```") {
        let after = &rest[start + 3..];
        let Some(end) = after.find("```") else { break };
        out.push_str(&inline(&rest[..start]));
        out.push_str("<pre><code>");
        out.push_str(&escape(strip_lang(&after[..end]).trim_end_matches('\n')));
        out.push_str("</code></pre>");
        rest = &after[end + 3..];
    }
    out.push_str(&inline(rest));
    out
}

/// A first line such as "rust" or "c++" right after the opening fence is a language tag.
fn strip_lang(block: &str) -> &str {
    match block.split_once('\n') {
        Some((first, body)) if is_lang_tag(first) => body,
        _ => block,
    }
}

fn is_lang_tag(s: &str) -> bool {
    let s = s.trim();
    s.chars().count() <= 20
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "+#._-".contains(c))
}

/// Try to read an inline span starting at `rest`; returns (html, bytes consumed).
fn span(rest: &str) -> Option<(String, usize)> {
    if let Some(r) = rest.strip_prefix('`') {
        let end = r.find(['`', '\n'])?;
        if end > 0 && r.as_bytes()[end] == b'`' {
            return Some((format!("<code>{}</code>", escape(&r[..end])), end + 2));
        }
    } else if let Some(r) = rest.strip_prefix("**") {
        let end = r.find("**")?;
        let inner = &r[..end];
        if !inner.is_empty() && !inner.contains('\n') {
            return Some((format!("<b>{}</b>", escape(inner)), end + 4));
        }
    }
    None
}

fn inline(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        if let Some((html, used)) = span(rest) {
            out.push_str(&html);
            i += used;
        } else {
            let c = rest.chars().next().unwrap();
            out.push_str(&escape(c.encode_utf8(&mut [0; 4])));
            i += c.len_utf8();
        }
    }
    out
}

/// Shown in place of the first removed code block.
pub const CODE_OMITTED_NOTE: &str =
    "(đã lược bỏ đoạn code — nhắn \"cho mình code\" nếu bạn muốn xem)";

/// Remove fenced code blocks from a reply the user did not ask code for. The first block is
/// replaced by a short note, later ones vanish; an unclosed fence (reply cut off mid-code)
/// removes the rest. Returns the cleaned text and whether anything was removed.
pub fn strip_code_blocks(text: &str) -> (String, bool) {
    let mut out = String::new();
    let mut rest = text;
    let mut removed = false;
    while let Some(start) = rest.find("```") {
        out.push_str(&rest[..start]);
        if !removed {
            out.push_str(CODE_OMITTED_NOTE);
            removed = true;
        }
        let after = &rest[start + 3..];
        match after.find("```") {
            Some(end) => rest = &after[end + 3..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    if !removed {
        return (text.to_string(), false);
    }
    // tidy up the blank lines the removal leaves behind
    let tidy = out
        .split("\n\n\n")
        .collect::<Vec<_>>()
        .join("\n\n")
        .trim()
        .to_string();
    (tidy, true)
}

/// Split into chunks of at most `max` chars, preferring to cut after a newline.
pub fn split_chunks(text: &str, max: usize) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = vec![];
    let mut i = 0;
    while i < chars.len() {
        let mut end = (i + max).min(chars.len());
        if end < chars.len() {
            if let Some(p) = chars[i + max / 2..end].iter().rposition(|&c| c == '\n') {
                end = i + max / 2 + p + 1;
            }
        }
        out.push(chars[i..end].iter().collect());
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_escaped() {
        assert_eq!(to_html("a < b && c > d"), "a &lt; b &amp;&amp; c &gt; d");
    }

    #[test]
    fn fenced_code_block_with_language_tag() {
        let h = to_html("Đây:\n```rust\nfn main() { 1 < 2 }\n```\nxong");
        assert_eq!(
            h,
            "Đây:\n<pre><code>fn main() { 1 &lt; 2 }</code></pre>\nxong"
        );
    }

    #[test]
    fn fenced_block_without_language_keeps_first_line() {
        let h = to_html("```\nls -la\n```");
        assert_eq!(h, "<pre><code>ls -la</code></pre>");
        let h = to_html("```echo hi```");
        assert_eq!(h, "<pre><code>echo hi</code></pre>");
    }

    #[test]
    fn inline_code_and_bold() {
        assert_eq!(
            to_html("dùng `opkg` để **cài** gói <x>"),
            "dùng <code>opkg</code> để <b>cài</b> gói &lt;x&gt;"
        );
    }

    #[test]
    fn unmatched_markers_stay_plain_and_html_stays_valid() {
        assert_eq!(to_html("```\nchưa đóng <b>"), "```\nchưa đóng &lt;b&gt;");
        assert_eq!(to_html("a ` b"), "a ` b");
        assert_eq!(to_html("2 ** 3"), "2 ** 3");
        assert_eq!(to_html("`dòng 1\ndòng 2`"), "`dòng 1\ndòng 2`");
        assert_eq!(to_html("``"), "``"); // empty code span is not a span
    }

    #[test]
    fn markup_inside_code_is_not_interpreted() {
        assert_eq!(to_html("`**x**`"), "<code>**x**</code>");
        assert_eq!(
            to_html("```\n**x** `y`\n```"),
            "<pre><code>**x** `y`</code></pre>"
        );
    }

    #[test]
    fn split_chunks_respects_limit_and_loses_nothing() {
        let text = format!("{}\n{}\n{}", "a".repeat(30), "b".repeat(30), "ệ".repeat(70));
        let chunks = split_chunks(&text, 40);
        assert!(chunks.iter().all(|c| c.chars().count() <= 40));
        assert_eq!(chunks.concat(), text);
        assert!(chunks.len() >= 4);
    }

    #[test]
    fn split_chunks_prefers_newline_boundaries() {
        let text = format!("{}\n{}", "a".repeat(30), "b".repeat(30));
        let chunks = split_chunks(&text, 40);
        assert_eq!(chunks[0], format!("{}\n", "a".repeat(30)));
    }

    #[test]
    fn strip_code_blocks_replaces_first_block_with_a_note() {
        let (t, removed) =
            strip_code_blocks("Cách làm:\n```sh\nuci set a=b\n```\nRồi khởi động lại.");
        assert!(removed);
        assert!(!t.contains("uci set"));
        assert!(t.starts_with("Cách làm:") && t.ends_with("Rồi khởi động lại."));
        assert!(t.contains(CODE_OMITTED_NOTE));
    }

    #[test]
    fn strip_code_blocks_notes_once_and_drops_the_rest() {
        let (t, _) = strip_code_blocks("a\n```x```\nb\n```y```\nc");
        assert_eq!(t.matches(CODE_OMITTED_NOTE).count(), 1);
        assert!(!t.contains('x') || !t.contains("```"));
        assert!(t.contains('b') && t.contains('c'));
    }

    #[test]
    fn strip_code_blocks_handles_unclosed_fence_and_plain_text() {
        let (t, removed) = strip_code_blocks("giải thích\n```rust\nfn main() {");
        assert!(removed && !t.contains("fn main") && t.starts_with("giải thích"));
        let (t, removed) = strip_code_blocks("không có code, chỉ `inline` thôi");
        assert!(!removed);
        assert_eq!(t, "không có code, chỉ `inline` thôi");
    }

    #[test]
    fn short_and_empty_text() {
        assert_eq!(split_chunks("hi", 100), vec!["hi"]);
        assert!(split_chunks("", 100).is_empty());
    }
}
