/// Redacts recognized credentials for layout while preserving character offsets.
pub(crate) fn mask(text: &str) -> Option<String> {
    let mut masked = None;
    let mut copied = 0;
    let delimiter = |ch: char| !(ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'));
    let mut offset = 0;
    for chunk in text.split_inclusive(delimiter) {
        let start = offset;
        offset += chunk.len();
        let token = chunk.trim_end_matches(delimiter);
        if !is_secret(token) {
            continue;
        }
        let display = masked.get_or_insert_with(|| String::with_capacity(text.len()));
        display.push_str(&text[copied..start]);
        display.extend(std::iter::repeat_n('•', token.len()));
        copied = start + token.len();
    }
    if let Some(display) = &mut masked {
        display.push_str(&text[copied..]);
    }
    masked
}

fn is_secret(token: &str) -> bool {
    const PREFIXES: &[(&str, usize)] = &[
        ("github_pat_", 30),
        ("glpat-", 20),
        ("npm_", 36),
        ("ghp_", 36),
        ("gho_", 36),
        ("ghu_", 36),
        ("ghs_", 36),
        ("ghr_", 36),
        ("sk-", 20),
        ("sk_live_", 20),
        ("sk_test_", 20),
        ("rk_live_", 20),
        ("rk_test_", 20),
        ("xoxb-", 20),
        ("xoxp-", 20),
        ("AIza", 35),
        ("ntn_", 20),
        ("lin_api_", 20),
        ("sntrys_", 20),
    ];
    PREFIXES.iter().any(|(prefix, minimum)| {
        token
            .strip_prefix(prefix)
            .is_some_and(|body| body.len() >= *minimum)
    }) || (token.len() == 20
        && (token.starts_with("AKIA") || token.starts_with("ASIA"))
        && token
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_multiple_keys_without_shifting_character_indices() {
        let tokens = [
            "ghp_012345678901234567890123456789012345",
            "sk-proj-example_key01234567890123456789",
            "AKIA0000000000000000",
            "xoxb-0000000000-0000000000-0000000000",
        ];
        for token in tokens {
            let text = format!("前: `{token}`, 🔑={token}\n後");
            let bullets = "•".repeat(token.len());
            let display = mask(&text).unwrap();
            assert_eq!(display, format!("前: `{bullets}`, 🔑={bullets}\n後"));
            assert_eq!(display.chars().count(), text.chars().count());
        }
    }

    #[test]
    fn leaves_prose_and_short_placeholders_visible() {
        assert!(mask("git checkout sk-feature\nKey: ghp_x").is_none());
    }
}
