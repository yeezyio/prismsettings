use gpui::{Rgba, rgb};

// Exact YeezyDS design tokens (yeezyio/yeezy-design-system/src/styles/tokens.css)
pub const BG_PAGE: u32 = 0x000000;       // rgb(0, 0, 0)
pub const BG_SURFACE: u32 = 0x131313;    // rgb(19, 19, 19)
pub const BG_ELEV: u32 = 0x1F1F1F;       // rgb(31, 31, 31)
pub const BG_ELEV_HOVER: u32 = 0x262626; // #262626
pub const BG_DIVIDER: u32 = 0x333333;    // rgb(51, 51, 51)

pub const FG_PRIMARY: u32 = 0xFFFFFF;    // rgb(255, 255, 255)
pub const FG_SECONDARY: u32 = 0xE3E3E3;  // rgb(227, 227, 227)
pub const FG_TERTIARY: u32 = 0xA1A1A1;   // rgb(161, 161, 161)
pub const FG_MUTED: u32 = 0x808080;      // rgb(128, 128, 128)
pub const FG_FAINT: u32 = 0x626262;      // rgb(98, 98, 98)
pub const FG_GHOST: u32 = 0x424242;      // rgb(66, 66, 66)

pub const BRAND_BLUE: u32 = 0x0F98D9;       // rgb(15, 152, 217)
pub const BRAND_BLUE_DEEP: u32 = 0x004B6F;  // rgb(0, 75, 111)
pub const BRAND_BLUE_SOFT: u32 = 0xC9E6FF;  // rgb(201, 230, 255)
pub const BRAND_BLUE_LIGHT: u32 = 0x8BCEFF; // rgb(139, 206, 255)

pub const SUCCESS_FG: u32 = 0x7BDEA6;    // rgb(123, 222, 166)
pub const ALERT_FG: u32 = 0xFF7A6E;      // rgb(255, 122, 110)

pub const DANGER_BG: u32 = 0x93000A;     // rgb(147, 0, 10)
pub const DANGER_FG: u32 = 0xFFB4AB;     // rgb(255, 180, 171)

pub const ACTION_BG: u32 = 0xFFFFFF;     // rgb(255, 255, 255)
pub const ACTION_BG_HOVER: u32 = 0xD4D4D4;
pub const ACTION_FG: u32 = 0x131313;     // rgb(19, 19, 19)

pub const BORDER_SUBTLE: u32 = 0x1F1F1F; // rgb(31, 31, 31)

pub fn c(hex: u32) -> Rgba {
    rgb(hex)
}

pub fn ca(hex: u32, alpha: f32) -> Rgba {
    rgb(hex).alpha(alpha)
}
