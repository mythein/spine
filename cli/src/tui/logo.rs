//! The lab's mark in braille, drawn from the site's own paths (components/BrandLockup.tsx in
//! mythein-client) at two sizes: each character is two dots across and four down, so the
//! dots come out square in a terminal cell.

/// Twenty-four rays around the opening, for the sign-in screen: 24 cells by 12 lines.
pub const LARGE: &[&str] = &[
    "        ⢀⣀ ⢠⡄ ⣀⡀        ",
    "      ⢶⣆⠈⣿⡄⢸⡇⢠⣿⠁⣰⡶      ",
    "    ⠻⣦⡀⠻⣆⠸⣇⢸⡇⣸⠇⣰⠟⢀⣴⠟    ",
    "  ⠸⢷⣤⡈⠻⣦⠙⣆⢻⢸⡇⡟⣰⢋⣴⠟⢁⣤⣾⠇  ",
    " ⢰⣦⣤⣈⡙⠳⢬⡁⠈⠈⠈⠁⠁⠁⢈⡥⠞⢋⣁⣤⣴⡆ ",
    " ⣀⣀⣉⣉⣙⣛⣒⡂      ⢐⣒⣛⣋⣉⣉⣀⣀ ",
    " ⠉⠉⣉⣉⣩⣭⠭⠅      ⠨⠭⣭⣍⣉⣉⠉⠉ ",
    " ⠸⠟⠛⢉⣡⡴⢚⡁⢀⢀⢀⡀⡀⡀⢈⡓⢦⣌⡉⠛⠻⠇ ",
    "  ⢰⡾⠛⢁⣴⠟⣠⠏⣼⢸⡇⣧⠹⣌⠻⣦⡈⠛⢿⡆  ",
    "    ⣴⠟⠁⣴⠏⢰⡏⢸⡇⢹⡆⠹⣦⠈⠻⣦    ",
    "      ⠾⠏⢀⣿⠃⢸⡇⠘⣿⡀⠹⠷      ",
    "        ⠈⠉ ⠘⠃ ⠉⠁        ",
];

/// Twelve heavier rays, for the welcome card: 16 cells by 8 lines.
pub const SMALL: &[&str] = &[
    "    ⣀  ⢰⡆  ⣀    ",
    "    ⠻⣧ ⢸⡇ ⣼⠟    ",
    " ⠘⠿⣦⣄⠙⠇⠘⠃⠸⠋⣠⣴⡿⠃ ",
    "⢀⣀⣀⣀⣉⡁    ⢈⣉⣀⣀⣀⡀",
    "⠈⠉⠉⠉⣉⡁    ⢈⣉⠉⠉⠉⠁",
    " ⢠⣶⠟⠋⣠⡆⢠⡄⢰⣄⠙⠻⣷⡄ ",
    "    ⣴⡟ ⢸⡇ ⢻⣦    ",
    "    ⠉  ⠸⠇  ⠉    ",
];
