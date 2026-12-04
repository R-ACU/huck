//! Invitation code: `huck1` + lowercase base32 (no padding) of NodeId (32 bytes)
//! plus a random invitation token (8 bytes). Renewing the code swaps only the token.

use data_encoding::{BASE32_NOPAD, HEXLOWER};
use iroh::EndpointId;

pub const PREFIX: &str = "huck1";
pub const TOKEN_LEN: usize = 8;
pub type Token = [u8; TOKEN_LEN];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeError {
    /// Not a Huck code at all (wrong prefix, bad characters, wrong length).
    Invalid,
}

impl std::fmt::Display for CodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid huck code")
    }
}

impl std::error::Error for CodeError {}

pub fn new_token() -> Token {
    rand::random()
}

pub fn token_hex(t: &Token) -> String {
    HEXLOWER.encode(t)
}

pub fn token_from_hex(s: &str) -> Option<Token> {
    let v = HEXLOWER.decode(s.as_bytes()).ok()?;
    v.try_into().ok()
}

pub fn encode(id: &EndpointId, token: &Token) -> String {
    let mut b = Vec::with_capacity(32 + TOKEN_LEN);
    b.extend_from_slice(id.as_bytes());
    b.extend_from_slice(token);
    format!("{PREFIX}{}", BASE32_NOPAD.encode(&b).to_lowercase())
}

/// Code from the strings in `Model` (`my_id`, `token`); the UI process has no `Engine`.
pub fn encode_strs(id: &str, token_hex: &str) -> Option<String> {
    let id: EndpointId = id.parse().ok()?;
    Some(encode(&id, &token_from_hex(token_hex)?))
}

pub fn decode(s: &str) -> Result<(EndpointId, Token), CodeError> {
    let clean: String = s.chars().filter(|c| !c.is_whitespace()).collect::<String>().to_lowercase();
    let body = clean.strip_prefix(PREFIX).ok_or(CodeError::Invalid)?;
    let bytes = BASE32_NOPAD
        .decode(body.to_uppercase().as_bytes())
        .map_err(|_| CodeError::Invalid)?;
    if bytes.len() != 32 + TOKEN_LEN {
        return Err(CodeError::Invalid);
    }
    let key: [u8; 32] = bytes[..32].try_into().map_err(|_| CodeError::Invalid)?;
    let id = EndpointId::from_bytes(&key).map_err(|_| CodeError::Invalid)?;
    let token: Token = bytes[32..].try_into().map_err(|_| CodeError::Invalid)?;
    Ok((id, token))
}

/// Constant-time comparison so the token cannot be guessed byte by byte.
pub fn token_eq(a: &Token, b: &Token) -> bool {
    a.iter().zip(b.iter()).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let id = iroh::SecretKey::generate().public();
        let t = new_token();
        let c = encode(&id, &t);
        assert!(c.starts_with("huck1"));
        assert_eq!(c.len(), 5 + 64);
        let (id2, t2) = decode(&format!("  {}\n", c.to_uppercase())).unwrap();
        assert_eq!(id, id2);
        assert_eq!(t, t2);
        assert!(decode("huck1abc").is_err());
        assert!(decode(&c[1..]).is_err());
    }
}
