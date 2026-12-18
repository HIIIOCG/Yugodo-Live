/// Exact conversation links that the user's local "Talk to AI" action may open.
pub fn valid(url: &str) -> bool {
    let Some(id) = ["codex://threads/", "https://chatgpt.com/c/", "https://claude.ai/chat/"]
        .iter().find_map(|prefix| url.strip_prefix(prefix))
    else { return false };
    id.len() == 36 && id.bytes().enumerate().all(|(i, c)| {
        if matches!(i, 8 | 13 | 18 | 23) { c == b'-' } else { c.is_ascii_hexdigit() }
    }) && id.bytes().any(|c| c.is_ascii_hexdigit() && c != b'0')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_exact_conversation_links_only() {
        let id = "fedcba98-1234-4567-89ab-0123456789ab";
        for prefix in ["codex://threads/", "https://chatgpt.com/c/", "https://claude.ai/chat/"] {
            assert!(valid(&format!("{prefix}{id}")));
            for suffix in ["?next=x", "#other", "/extra", " "] {
                assert!(!valid(&format!("{prefix}{id}{suffix}")));
            }
        }
        for link in ["https://other.example/chat/", "file:///tmp/", "https://claude.ai@other.example/chat/"] {
            assert!(!valid(&format!("{link}{id}")));
        }
        assert!(!valid("codex://threads/00000000-0000-0000-0000-000000000000"));
    }
}
