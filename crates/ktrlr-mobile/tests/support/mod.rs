#![allow(dead_code)]

pub mod heard;
pub mod ktrl_process;
pub mod scratch_core;
pub mod scripted_daemon;
pub mod ssh_server;

use ktrlr_mobile::terminal::TermPalette;

/// The hive theme's terminal colours, for tests that do not care which theme draws.
pub fn hive_palette() -> TermPalette {
    TermPalette {
        fg: 0xc9ccd1,
        bg: 0x111318,
        cursor: 0xe5a33a,
        selection: 0x614b26,
        ansi: vec![0x1f2329, 0xef6b6b, 0x4ec27a, 0xe5a33a, 0x5b8def, 0xb48ef0, 0x5fc0d6, 0xc9ccd1, 0x4a4e55, 0xff8585, 0x6fd896, 0xf2bb5c, 0x7aa5f5, 0xc9a6ff, 0x7fd4e6, 0xf2f3f5],
    }
}
