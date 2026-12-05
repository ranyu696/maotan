use jieba_rs::Jieba;
use regex::Regex;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

pub static GLOBAL_JIEBA: LazyLock<Jieba> = LazyLock::new(Jieba::new);

static SPAM_HANDLE_STRIP_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)(https?://\S+|t\.me/\S+|@[a-z0-9_]{3,32})").expect("strip regex")
});

/// Computes a 64-bit TF-weighted SimHash combining Jieba words and CJK character bigrams.
/// Automatically strips `@username` handles and `t.me/` URLs so matrix spam cloners
/// who only swap trailing channel links collapse to near-zero Hamming distance.
pub fn compute_simhash(text: &str) -> u64 {
    let stripped = SPAM_HANDLE_STRIP_RE.replace_all(text, " ");
    let cleaned = crate::query::normalize_cjk(&stripped);
    let tokens = GLOBAL_JIEBA.cut(&cleaned, true);
    let mut accum = [0i64; 64];
    let mut meaningful = 0usize;

    for tok in tokens {
        let t = tok.word.trim();
        if t.is_empty() || t.chars().all(|c| c.is_whitespace() || c.is_ascii_punctuation()) {
            continue;
        }
        meaningful += 1;
        let weight: i64 = if t.chars().count() >= 4 {
            3
        } else {
            2
        };
        let hash = token_hash64(t);
        for (bit, slot) in accum.iter_mut().enumerate() {
            if (hash >> bit) & 1 == 1 {
                *slot += weight;
            } else {
                *slot -= weight;
            }
        }
    }

    let cjk_chars: Vec<char> = cleaned
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation())
        .collect();
    for win in cjk_chars.windows(2) {
        let bg: String = win.iter().collect();
        let hash = token_hash64(&bg);
        for (bit, slot) in accum.iter_mut().enumerate() {
            if (hash >> bit) & 1 == 1 {
                *slot += 1;
            } else {
                *slot -= 1;
            }
        }
    }

    if meaningful == 0 {
        return 0;
    }

    let mut out = 0u64;
    for (bit, &val) in accum.iter().enumerate() {
        if val > 0 {
            out |= 1u64 << bit;
        }
    }
    out
}

#[inline]
pub fn hamming_distance(a: u64, b: u64) -> u32 {
    if a == 0 || b == 0 {
        return 64;
    }
    (a ^ b).count_ones()
}

fn token_hash64(token: &str) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(token.as_bytes());
    let digest = hasher.finalize();
    u64::from_le_bytes([
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5], digest[6], digest[7],
    ])
}
