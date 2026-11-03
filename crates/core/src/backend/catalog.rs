pub fn context_window(model: &str) -> Option<u64> {
    let m = model.to_lowercase();
    let has = |pats: &[&str]| pats.iter().any(|p| m.contains(p));
    Some(if has(&["gemini-1.5-pro", "gemini-2.5-pro"]) {
        2_000_000
    } else if has(&["gemini"]) {
        1_000_000
    } else if has(&["gpt-4.1", "gpt-4o", "chatgpt-4o", "o1", "o3", "o4"]) {
        if has(&["mini", "nano"]) && has(&["o1", "o3", "o4"]) {
            200_000
        } else {
            128_000
        }
    } else if has(&["gpt-4-turbo", "gpt-4-32k"]) {
        128_000
    } else if has(&["gpt-4"]) {
        8_192
    } else if has(&["gpt-3.5"]) {
        16_385
    } else if has(&["claude"]) {
        200_000
    } else if has(&["claude-3-opus", "claude-2"]) {
        200_000
    } else if has(&["deepseek"]) {
        64_000
    } else if has(&["llama-3.3", "llama3.3"]) || (has(&["llama"]) && has(&["70b"])) {
        128_000
    } else if has(&["llama-3.1", "llama3.1"]) || has(&["llama-3.2", "llama3.2"]) {
        128_000
    } else if has(&["qwen2.5", "qwen3", "qwen-2.5", "qwen-3"]) {
        32_000
    } else if has(&["mistral", "mixtral"]) {
        32_000
    } else if has(&["grok"]) {
        131_072
    } else {
        return None;
    })
}

pub fn price_per_mtok(model: &str) -> Option<f64> {
    let m = model.to_lowercase();
    let has = |pats: &[&str]| pats.iter().any(|p| m.contains(p));
    Some(if has(&["gpt-4o-mini", "chatgpt-4o-mini"]) {
        0.15
    } else if has(&["gpt-4o"]) {
        5.0
    } else if has(&["gpt-4.1-mini"]) {
        0.4
    } else if has(&["gpt-4.1"]) {
        5.0
    } else if has(&["o1-mini", "o3-mini", "o4-mini"]) {
        3.0
    } else if has(&["o1", "o3", "o4"]) {
        15.0
    } else if has(&["gpt-4-turbo", "gpt-4"]) {
        10.0
    } else if has(&["gpt-3.5"]) {
        0.5
    } else if has(&["claude-3-5-haiku", "claude-3.7-haiku", "claude-haiku"]) {
        0.8
    } else if has(&["claude-3-opus", "claude-opus"]) {
        15.0
    } else if has(&["claude"]) {
        3.0
    } else if has(&["deepseek"]) {
        0.14
    } else if has(&["gemini-1.5-pro", "gemini-2.5-pro"]) {
        1.25
    } else if has(&["gemini"]) {
        0.075
    } else if has(&["grok"]) {
        2.0
    } else {
        return None;
    })
}

pub fn est_cost(model: &str, input: u64, output: u64) -> Option<f64> {
    let price = price_per_mtok(model)?;
    Some(((input + output) as f64 / 1_000_000.0) * price)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows() {
        assert_eq!(context_window("gpt-4o").unwrap(), 128_000);
        assert_eq!(context_window("claude-3-5-sonnet-20241022").unwrap(), 200_000);
        assert_eq!(context_window("gemini-1.5-flash").unwrap(), 1_000_000);
        assert_eq!(context_window("qwen2.5:3b").unwrap(), 32_000);
        assert!(context_window("totally-unknown-model").is_none());
    }

    #[test]
    fn mini_models_not_full_price() {
        let mini = price_per_mtok("gpt-4o-mini").unwrap();
        let full = price_per_mtok("gpt-4o").unwrap();
        assert!(mini < full);
        let o_mini = price_per_mtok("o1-mini").unwrap();
        let o_full = price_per_mtok("o1").unwrap();
        assert!(o_mini < o_full);
    }
}
