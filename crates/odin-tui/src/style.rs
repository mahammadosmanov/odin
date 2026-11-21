//! Style tokens. Only the 16 basic ANSI colors, so the terminal's own theme
//! (light or dark) decides the actual colors.

pub const RESET: &str = "\x1b[0m";
pub const BOLD: &str = "\x1b[1m";
pub const DIM: &str = "\x1b[2m";
pub const ITALIC: &str = "\x1b[3m";
pub const ACCENT: &str = "\x1b[36m";
pub const CODE: &str = "\x1b[33m";
pub const OK: &str = "\x1b[32m";
pub const WARN: &str = "\x1b[33m";
pub const ERROR: &str = "\x1b[31m";
