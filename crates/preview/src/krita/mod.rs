//! Reading Krita brush files: presets (`.kpp`), MyPaint presets (`.myb`),
//! resource bundles (`.bundle`) and the GIMP tips Krita uses (`.gbr`,
//! `.gih`).
//!
//! The rules follow Krita 6.0.1's loaders, which also read Krita 5 files.
//! Every entry here parses untrusted bytes, so each size, count and dimension
//! is checked against a limit before anything is allocated from it.

mod gimp;

pub use gimp::{
    parse_gbr, parse_gih, GimpBrush, GimpHose, GimpPixels, MAX_GIH_CELLS, MAX_GIMP_DIMENSION,
};

/// Why a Krita file did not read.
///
/// This enum is not `#[non_exhaustive]`, so a consumer can match every
/// variant. A new variant ships in a new minor version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KritaError {
    /// A size, count or dimension over a limit. `what` names it, and `size` is
    /// what the file declares or what was read before the reader stopped.
    TooLarge { what: String, size: u64, limit: u64 },
    /// The bytes do not follow the format. The message says where.
    Malformed(String),
    /// A version or kind the reader does not support, such as a GIMP brush
    /// version other than 1 and 2.
    Unsupported(String),
}

impl std::fmt::Display for KritaError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KritaError::TooLarge { what, size, limit } => {
                write!(f, "{what} is {size}, over the limit of {limit}")
            }
            KritaError::Malformed(msg) | KritaError::Unsupported(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for KritaError {}

fn too_large(what: impl Into<String>, size: impl TryInto<u64>, limit: usize) -> KritaError {
    KritaError::TooLarge {
        what: what.into(),
        size: size.try_into().unwrap_or(u64::MAX),
        limit: limit as u64,
    }
}

fn malformed(msg: impl Into<String>) -> KritaError {
    KritaError::Malformed(msg.into())
}
