//! Format check for Windows BitLocker numerical recovery passwords.

pub const RECOVERY_PASSWORD_BYTES: usize = 55;

pub fn is_recovery_password_separator(index: usize) -> bool {
    index < RECOVERY_PASSWORD_BYTES && index % 7 == 6
}

pub fn is_recovery_password(bytes: &[u8]) -> bool {
    bytes.len() == RECOVERY_PASSWORD_BYTES
        && bytes.iter().enumerate().all(|(i, b)| {
            if is_recovery_password_separator(i) {
                *b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Accept a complete formatted password, or 48 digits that the caller will format.
pub fn is_recovery_password_paste(bytes: &[u8]) -> bool {
    is_recovery_password(bytes) || (bytes.len() == 48 && bytes.iter().all(u8::is_ascii_digit))
}
