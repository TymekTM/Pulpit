//! Authentication for obs-websocket v5: `base64(sha256(base64(sha256(pw + salt)) + challenge))`.

use base64::{engine::general_purpose::STANDARD as B64, Engine};
use sha2::{Digest, Sha256};

fn hash_b64(a: &str, b: &str) -> String {
    let mut h = Sha256::new();
    h.update(a);
    h.update(b);
    B64.encode(h.finalize())
}

pub fn compute_auth_response(password: &str, salt: &str, challenge: &str) -> String {
    hash_b64(&hash_b64(password, salt), challenge)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn test_auth_vector() {
        let got = compute_auth_response("supersecret", "dDJvSnptZ3ZZS2lQ", "eUptM01KcUdNYUZj");
        assert_eq!(got, "Bk6GwWMFwJCXNyNPWSnqaUgrlgkR3i5zNbKXRF7DhbA=");
    }
}
