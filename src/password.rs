use anyhow::{Result, anyhow, bail};
use rand::rngs::OsRng;
use rand::seq::SliceRandom;
use zeroize::Zeroizing;

const LOWERCASE: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
const UPPERCASE: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
const DIGITS: &[u8] = b"23456789";
const SYMBOLS: &[u8] = b"!@#$%^&*()-_=+[]{}<>?";
const MAX_LENGTH: usize = 256;

pub fn generate_password(
    length: usize,
    include_numbers: bool,
    include_symbols: bool,
) -> Result<String> {
    let mut groups: Vec<&[u8]> = vec![LOWERCASE, UPPERCASE];
    if include_numbers {
        groups.push(DIGITS);
    }
    if include_symbols {
        groups.push(SYMBOLS);
    }

    if length < groups.len() {
        bail!(
            "length must be at least {} when using the selected character groups",
            groups.len()
        )
    }
    if length > MAX_LENGTH {
        bail!("length must be at most {MAX_LENGTH}")
    }

    let mut pool = Vec::with_capacity(groups.iter().map(|group| group.len()).sum());
    for group in &groups {
        pool.extend_from_slice(group);
    }

    let mut rng = OsRng;
    let mut bytes = Zeroizing::new(Vec::with_capacity(length));

    // Guarantee at least one character from each selected group, then sample uniformly from the combined pool.
    for group in &groups {
        bytes.push(random_byte(group, &mut rng)?);
    }
    while bytes.len() < length {
        bytes.push(random_byte(&pool, &mut rng)?);
    }

    bytes.shuffle(&mut rng);
    String::from_utf8(bytes.to_vec()).map_err(|_| anyhow!("generated password was not valid UTF-8"))
}

fn random_byte(pool: &[u8], rng: &mut impl rand::Rng) -> Result<u8> {
    pool.choose(rng)
        .copied()
        .ok_or_else(|| anyhow!("character pool cannot be empty"))
}

#[cfg(test)]
mod tests {
    use super::generate_password;

    #[test]
    fn generate_password_uses_requested_length() {
        let password = generate_password(24, true, true).expect("generation should succeed");
        assert_eq!(password.len(), 24);
    }

    #[test]
    fn generate_password_fails_for_short_or_excessive_length() {
        assert!(generate_password(2, true, true).is_err());
        assert!(generate_password(257, true, true).is_err());
    }

    #[test]
    fn generate_password_respects_character_groups() {
        let alnum = generate_password(40, true, false).expect("generation should succeed");
        assert!(!alnum.chars().any(|ch| "!@#$%^&*()-_=+[]{}<>?".contains(ch)));
        assert!(alnum.chars().any(|ch| ch.is_ascii_lowercase()));
        assert!(alnum.chars().any(|ch| ch.is_ascii_uppercase()));
        assert!(alnum.chars().any(|ch| ch.is_ascii_digit()));

        let alpha = generate_password(32, false, false).expect("generation should succeed");
        assert!(alpha.chars().all(|ch| ch.is_ascii_alphabetic()));
    }
}
