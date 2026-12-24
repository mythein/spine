//! The lab's mark in braille, drawn from the site's own path (components/BrandLockup.tsx in
//! mythein-client) at two sizes: each character is two dots across and four down, so the
//! dots come out square in a terminal cell. Three rays from one point, each twice as wide as
//! the one before it.

/// For the sign-in screen: 24 cells by 12 lines.
pub const LARGE: &[&str] = &[
    "               ⣀⣠⣤⣶⣶⣾⣿⣿⣿",
    "           ⣀⣤⣶⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿",
    "        ⢀⣴⣾⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿",
    "         ⠙⢿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿",
    "    ⢀⣴⣄    ⠻⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿",
    "   ⢠⣾⣿⣿⣷⣤⡀  ⠈⢻⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿",
    "  ⢠⣿⣿⣿⣿⣿⣿⣿⣦⣀  ⠙⢿⣿⣿⣿⣿⣿⣿⣿⣿",
    " ⢠⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣷⣄  ⠻⣿⣿⣿⣿⣿⣿⣿",
    "  ⠈⠉⠛⠻⠿⣿⣿⣿⣿⣿⣿⣿⣿⣦⡀⠈⠻⣿⣿⣿⣿⣿",
    "        ⠉⠙⠛⠿⢿⣿⣿⣿⣿⣦⣄⠙⢿⣿⣿⣿",
    "⣾⣿⣿⣶⣶⣦⣤⣤⣄⣀⣀⡀ ⠈⠉⠛⠻⠿⣿⣷⣄⡹⣿⣿",
    "⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣿⣶⣶⣶⣤⣤⣭⣙⣛⣮⣿",
];

/// For the welcome card: 16 cells by 8 lines.
pub const SMALL: &[&str] = &[
    "        ⢀⣀⣤⣶⣶⣿⣿⣿",
    "      ⣠⣶⣿⣿⣿⣿⣿⣿⣿⣿",
    "      ⠙⢿⣿⣿⣿⣿⣿⣿⣿⣿",
    "  ⢠⣾⣷⣄  ⠻⣿⣿⣿⣿⣿⣿⣿",
    " ⢰⣿⣿⣿⣿⣿⣦⡀⠈⠻⣿⣿⣿⣿⣿",
    " ⠙⠛⠿⢿⣿⣿⣿⣿⣦⣄⠙⢿⣿⣿⣿",
    "⣀⣀⣀⡀ ⠈⠉⠛⠻⠿⣿⣷⣄⡹⣿⣿",
    "⣿⣿⣿⣿⣿⣿⣶⣶⣶⣤⣤⣭⣙⣛⣮⣿",
];
