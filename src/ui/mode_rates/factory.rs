use super::Usage;

// Factory publishes each model's own multiplier. Speed options compare with the base model.
pub(super) fn lookup(id: &str) -> Usage {
    let (rate, modes): (&str, &[_]) = match id {
        "claude-fable-5.2" | "claude-opus-5-5-fast" => ("3.2×", &[]),
        "claude-fable-5.1"
        | "claude-fable-5"
        | "claude-opus-5-fast"
        | "claude-opus-4-8-fast"
        | "gpt-6-astra"
        | "gpt-5.6-sol-fast" => ("4×", &[]),
        "claude-opus-5-6" | "gpt-6.2-sol-fast" | "gpt-6-sol-fast" | "gemini-4-carbon" | "gemini-4-argon" => {
            ("1.6×", &[])
        }
        "claude-opus-5-5" => ("1.6×", &[("fast", "2×")]),
        "claude-opus-5" | "claude-opus-4-8" | "gpt-5.6-sol" => ("2×", &[("fast", "2×")]),
        "claude-opus-4-7" | "claude-opus-4-6" | "claude-opus-4-5-20251101" | "gpt-5.4-fast" => ("2×", &[]),
        "claude-sonnet-5-6"
        | "claude-sonnet-5-5"
        | "claude-sonnet-5"
        | "gpt-5.6-terra"
        | "gemini-3.1-pro-preview"
        | "grok-4.7"
        | "grok-4.6"
        | "grok-4.5"
        | "kimi-k3.1-pro"
        | "qwen3.8-max" => ("0.8×", &[]),
        "claude-sonnet-4-6" | "claude-sonnet-4-5-20250929" | "gemini-4-neon" | "kimi-k3" => ("1.2×", &[]),
        "claude-haiku-5-5" => ("0.04×", &[]),
        "claude-haiku-4-5-20251001" | "gpt-6.1-terra" | "inkling" | "ergo-1.0" => ("0.4×", &[]),
        "gpt-6.3-astra" => ("3.2×", &[("fast", "2×")]),
        "gpt-6.3-astra-fast" | "gpt-6.2-astra-fast" => ("6.4×", &[]),
        "gpt-6.2-astra" => ("3.2×", &[("fast", "2×"), ("ultrafast", "3×")]),
        "gpt-6.2-astra-ultrafast" => ("9.6×", &[]),
        "gpt-6.2-sol" => ("0.8×", &[("fast", "2×"), ("ultrafast", "3×")]),
        "gpt-6.2-sol-ultrafast" => ("2.4×", &[]),
        "gpt-6.1-sol" => ("0.8×", &[("ultrafast", "6×")]),
        "gpt-6.1-sol-ultrafast" => ("4.8×", &[]),
        "gpt-6-sol" => ("0.8×", &[("fast", "2×")]),
        "gpt-6-luna" => ("0.04×", &[("fast", "2×")]),
        "gpt-6-luna-fast" | "gpt-5.6-luna" | "nemotron-3.5-super" => ("0.08×", &[]),
        "gpt-5.5" => ("2×", &[("fast", "2.5×")]),
        "gpt-5.5-fast" => ("5×", &[]),
        "gpt-5.5-pro" => ("12×", &[]),
        "gpt-5.4" => ("1×", &[("fast", "2×")]),
        "gpt-5.4-mini" => ("0.3×", &[("fast", "2×")]),
        "gpt-5.4-mini-fast" | "gemini-helium" | "gemini-4-hydrogen" | "gemini-3.6-flash" | "gemini-3.5-flash"
        | "mistral-medium-3.5" => ("0.6×", &[]),
        "gpt-5.3-codex" => ("0.7×", &[("fast", "2×")]),
        "gpt-5.3-codex-fast" => ("1.4×", &[]),
        "gpt-5.2" => ("0.7×", &[]),
        "gemini-3.8-flash" | "gemini-3.7-flash" => ("0.3×", &[]),
        "gemini-3-flash-preview" => ("0.2×", &[]),
        "mistral-5-flash" => ("0.084×", &[]),
        "mistral-5-nano" => ("0.042×", &[]),
        "mistral-large-4" => ("0.544×", &[]),
        "glm-5.4" | "glm-5.3" => ("0.56×", &[]),
        "glm-5.3-flash" | "minimax-m3.1-flash" => ("0.06×", &[]),
        "glm-5.2" => ("0.56×", &[("fast", "1.5×")]),
        "glm-5.2-fast" => ("0.84×", &[]),
        "nemotron-3-ultra" => ("0.24×", &[]),
        "deepseek-v4.1-flash-1214" => ("0.1×", &[]),
        "deepseek-v4.1-flash-1017" | "deepseek-v4.1-flash" | "minimax-m3" | "minimax-m2.7" => ("0.12×", &[]),
        "deepseek-v4-flash-0731" => ("0.176×", &[]),
        "deepseek-v4-pro" => ("0.528×", &[]),
        "muse-spark-1.3" | "muse-spark-1.2" => ("0.5×", &[]),
        "beam-1.0" => ("0.52×", &[]),
        _ => return Usage::default(),
    };
    Usage::new(rate, "Factory model multiplier, across all reasoning levels.").with_modes(modes)
}
