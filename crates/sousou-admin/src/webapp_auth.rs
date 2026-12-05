//! Telegram Mini App `initData` verification.
//!
//! Per https://core.telegram.org/bots/webapps#validating-data-received-via-the-mini-app :
//! `secret_key = HMAC_SHA256(key = "WebAppData", msg = bot_token)`, and the `hash` field
//! must equal `hex(HMAC_SHA256(key = secret_key, msg = data_check_string))`, where the
//! data-check-string is every other field as `key=value`, sorted by key and joined with
//! `\n`. Only the verified user id may be used for personalisation or click signals.

use sha2::{Digest, Sha256};

const BLOCK: usize = 64;

/// HMAC-SHA256 (RFC 2104), on top of the workspace `sha2` crate.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let inner = Sha256::new().chain_update(ipad).chain_update(msg).finalize();
    Sha256::new().chain_update(opad).chain_update(inner).finalize().into()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedWebAppUser {
    pub id: i64,
    /// Which bot's token signed the data (the Mini App opens from several bots).
    pub bot_index: usize,
}

/// Verifies `init_data` against each bot token; returns the user when one matches and the
/// data is no older than `max_age_secs`.
pub fn verify_init_data(init_data: &str, bot_tokens: &[&str], now_unix: i64, max_age_secs: i64) -> Option<VerifiedWebAppUser> {
    if init_data.is_empty() || init_data.len() > 8192 {
        return None;
    }
    let mut hash: Option<String> = None;
    let mut fields: Vec<(String, String)> = Vec::new();
    for (k, v) in url::form_urlencoded::parse(init_data.as_bytes()) {
        if k == "hash" {
            hash = Some(v.into_owned());
        } else {
            fields.push((k.into_owned(), v.into_owned()));
        }
    }
    let hash = hex::decode(hash?).ok()?;
    if hash.len() != 32 {
        return None;
    }
    fields.sort_by(|a, b| a.0.cmp(&b.0));
    let check_string = fields.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");

    let bot_index = bot_tokens.iter().position(|token| {
        let secret = hmac_sha256(b"WebAppData", token.as_bytes());
        let expected = hmac_sha256(&secret, check_string.as_bytes());
        expected.iter().zip(&hash).fold(0u8, |acc, (a, b)| acc | (a ^ b)) == 0
    })?;

    let field = |name: &str| fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    let auth_date: i64 = field("auth_date")?.parse().ok()?;
    if now_unix - auth_date > max_age_secs || auth_date - now_unix > 300 {
        return None;
    }
    let user: serde_json::Value = serde_json::from_str(field("user")?).ok()?;
    Some(VerifiedWebAppUser { id: user.get("id")?.as_i64()?, bot_index })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc4231_vectors() {
        // RFC 4231 test case 2 and test case 6 (key longer than the block size).
        assert_eq!(
            hex::encode(hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert_eq!(
            hex::encode(hmac_sha256(&[0xaa; 131], b"Test Using Larger Than Block-Size Key - Hash Key First")),
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
        );
    }

    /// Signs fields the way Telegram does, to build fixtures.
    fn sign(fields: &[(&str, &str)], token: &str) -> String {
        let mut sorted: Vec<_> = fields.to_vec();
        sorted.sort_by(|a, b| a.0.cmp(b.0));
        let check = sorted.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("\n");
        let hash = hex::encode(hmac_sha256(&hmac_sha256(b"WebAppData", token.as_bytes()), check.as_bytes()));
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in fields {
            ser.append_pair(k, v);
        }
        ser.append_pair("hash", &hash);
        ser.finish()
    }

    #[test]
    fn accepts_genuine_and_rejects_forged_init_data() {
        let user = r#"{"id":777000123,"first_name":"Ann"}"#;
        let fields = [("query_id", "AAH"), ("user", user), ("auth_date", "1700000000")];
        let data = sign(&fields, "111:AAA");

        let ok = verify_init_data(&data, &["999:ZZZ", "111:AAA"], 1_700_000_100, 86_400).unwrap();
        assert_eq!(ok, VerifiedWebAppUser { id: 777000123, bot_index: 1 });

        assert!(verify_init_data(&data, &["999:ZZZ"], 1_700_000_100, 86_400).is_none(), "wrong bot token");
        assert!(verify_init_data(&data, &["111:AAA"], 1_700_000_000 + 90_000, 86_400).is_none(), "expired");
        let tampered = data.replace("777000123", "1");
        assert!(verify_init_data(&tampered, &["111:AAA"], 1_700_000_100, 86_400).is_none(), "forged user id");
        assert!(verify_init_data("", &["111:AAA"], 1_700_000_100, 86_400).is_none());
    }
}
