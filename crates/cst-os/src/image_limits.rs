//! Single-image attachment limits shared across `cst-capture`, `cst-client`, and `cst-server`.

/// Maximum compressed payload size per single message submission (`12 MiB`).
pub const MAX_SUBMISSION_IMAGE_BYTES: usize = 12 * 1024 * 1024;
/// Maximum width or height of a single image in pixels (`8192 px`).
pub const MAX_IMAGE_DIMENSION_PX: u32 = 8192;
/// Maximum decoded RGBA frame bytes of a single image (`36 MiB`, decompression-bomb guard).
pub const MAX_SINGLE_DECODED_BYTES: usize = 36 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComposerImageLimitViolation {
    EncodedBytes {
        actual: usize,
        max: usize,
    },
    Dimension {
        width: u32,
        height: u32,
        max_edge: u32,
    },
    DecodedRgbaBytes {
        width: u32,
        height: u32,
        actual: Option<usize>,
        max: usize,
    },
}

impl ComposerImageLimitViolation {
    pub const fn reason_code(self) -> &'static str {
        match self {
            Self::EncodedBytes { .. } => "encoded_bytes",
            Self::Dimension { .. } => "dimension",
            Self::DecodedRgbaBytes { .. } => "decoded_bytes",
        }
    }
}

/// Validates compressed byte size, long-edge dimension, and decoded RGBA footprint against the
/// shared single-image composer attachment limits.
pub fn check_composer_image_limits(
    encoded_bytes: usize,
    width: u32,
    height: u32,
) -> Result<(), ComposerImageLimitViolation> {
    if encoded_bytes > MAX_SUBMISSION_IMAGE_BYTES {
        return Err(ComposerImageLimitViolation::EncodedBytes {
            actual: encoded_bytes,
            max: MAX_SUBMISSION_IMAGE_BYTES,
        });
    }
    if width > MAX_IMAGE_DIMENSION_PX || height > MAX_IMAGE_DIMENSION_PX {
        return Err(ComposerImageLimitViolation::Dimension {
            width,
            height,
            max_edge: MAX_IMAGE_DIMENSION_PX,
        });
    }
    let decoded_rgba_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4));
    if decoded_rgba_bytes.is_none_or(|bytes| bytes > MAX_SINGLE_DECODED_BYTES) {
        return Err(ComposerImageLimitViolation::DecodedRgbaBytes {
            width,
            height,
            actual: decoded_rgba_bytes,
            max: MAX_SINGLE_DECODED_BYTES,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composer_image_limits_catch_encoded_dimension_and_decoded_rgba_overflow() {
        assert_eq!(check_composer_image_limits(1024, 1920, 1080), Ok(()));
        assert_eq!(
            check_composer_image_limits(MAX_SUBMISSION_IMAGE_BYTES + 1, 1920, 1080),
            Err(ComposerImageLimitViolation::EncodedBytes {
                actual: MAX_SUBMISSION_IMAGE_BYTES + 1,
                max: MAX_SUBMISSION_IMAGE_BYTES,
            })
        );
        assert_eq!(
            check_composer_image_limits(4096, MAX_IMAGE_DIMENSION_PX + 1, 512),
            Err(ComposerImageLimitViolation::Dimension {
                width: MAX_IMAGE_DIMENSION_PX + 1,
                height: 512,
                max_edge: MAX_IMAGE_DIMENSION_PX,
            })
        );
        // 5120x2880 flat lossless PNG can be << 12 MiB encoded, while decoded RGBA is 56.25 MiB > 36 MiB.
        assert_eq!(
            check_composer_image_limits(128 * 1024, 5120, 2880),
            Err(ComposerImageLimitViolation::DecodedRgbaBytes {
                width: 5120,
                height: 2880,
                actual: Some(5120 * 2880 * 4),
                max: MAX_SINGLE_DECODED_BYTES,
            })
        );
    }
}
