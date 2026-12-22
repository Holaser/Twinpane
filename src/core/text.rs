//! Names and titles for display.

/// Titles come from conversations, so partly from whatever a project contained: one line,
/// without characters that are invisible or reorder the text around them, of limited length.
pub fn clean(s: &str, max: usize) -> String {
    let hidden = |c: char| matches!(c, '\u{061C}' | '\u{200B}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}');
    let line = |c: char| if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') { ' ' } else { c };
    let out: String = s.trim().chars().filter(|c| !hidden(*c)).map(line).take(max).collect();
    out.trim().into()
}
