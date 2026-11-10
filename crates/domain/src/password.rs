//! Password length rule, the only password policy enforced here.

const MIN_CHARS: usize = 12;
// Bounds hashing cost: an unbounded password is a CPU denial-of-service input.
const MAX_CHARS: usize = 256;

/// Why a password was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordError {
    TooShort,
    TooLong,
}

/// Check the length in characters (not bytes), so non-ASCII passwords are not penalised.
pub fn check_length(password: &str) -> Result<(), PasswordError> {
    match password.chars().count() {
        n if n < MIN_CHARS => Err(PasswordError::TooShort),
        n if n > MAX_CHARS => Err(PasswordError::TooLong),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn password_length_counts_chars() {
        assert_eq!(check_length("日本語のパスワードです12"), Ok(()));
        assert_eq!(check_length(&"a".repeat(11)), Err(PasswordError::TooShort));
        assert_eq!(check_length(&"a".repeat(12)), Ok(()));
        assert_eq!(check_length(&"a".repeat(256)), Ok(()));
        assert_eq!(check_length(&"a".repeat(257)), Err(PasswordError::TooLong));
    }
}
