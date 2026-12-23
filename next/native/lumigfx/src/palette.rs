//! Palette: numbered colour and number registers the program can change at run time.
//!
//! xore has no global variables, so a theme that the user can change (accent colour,
//! background, corner radii…) cannot live in xore constants. The program writes its
//! current theme here once, when it starts or when a setting changes, and its
//! drawing code reads the registers back (cheap calls, no allocation).
//!
//! What a register means is entirely up to the program (see
//! next/ui/browser/theme.xro); this module only stores them. Unset registers read
//! as 0 (transparent black / 0.0).

use std::cell::RefCell;

/// Registers of each kind; indices at or above this are ignored.
pub const REGISTERS: usize = 256;

struct Palette {
    colors: [u32; REGISTERS],
    values: [f32; REGISTERS],
}

thread_local! {
    static PALETTE: RefCell<Palette> = const {
        RefCell::new(Palette { colors: [0; REGISTERS], values: [0.0; REGISTERS] })
    };
}

/// Sets colour register `index` to 0xRRGGBBAA (straight alpha).
#[no_mangle]
pub extern "C" fn lg_palette_set(index: u32, rgba: u32) {
    PALETTE.with(|p| {
        if let Some(slot) = p.borrow_mut().colors.get_mut(index as usize) {
            *slot = rgba;
        }
    })
}

/// Colour register `index` as 0xRRGGBBAA (0 if unset or out of range).
#[no_mangle]
pub extern "C" fn lg_palette_get(index: u32) -> u32 {
    PALETTE.with(|p| p.borrow().colors.get(index as usize).copied().unwrap_or(0))
}

/// Sets number register `index`.
#[no_mangle]
pub extern "C" fn lg_value_set(index: u32, value: f32) {
    PALETTE.with(|p| {
        if let Some(slot) = p.borrow_mut().values.get_mut(index as usize) {
            *slot = value;
        }
    })
}

/// Number register `index` (0 if unset or out of range).
#[no_mangle]
pub extern "C" fn lg_value_get(index: u32) -> f32 {
    PALETTE.with(|p| p.borrow().values.get(index as usize).copied().unwrap_or(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registers_keep_values_and_ignore_out_of_range() {
        lg_palette_set(3, 0x4a90e2ff);
        lg_value_set(3, 16.0);
        assert_eq!(lg_palette_get(3), 0x4a90e2ff);
        assert_eq!(lg_value_get(3), 16.0);
        lg_palette_set(REGISTERS as u32, 1);
        assert_eq!(lg_palette_get(REGISTERS as u32), 0);
        assert_eq!(lg_value_get(7), 0.0);
    }
}
