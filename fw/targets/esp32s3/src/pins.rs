//! Works out from `board.rs` which pins are analog and which logic lines are left.

use crate::board::{ANALOG, FIRST_LINE, LINES};
use bbench_core_adc::AdcChannel;

/// Number of analog inputs.
pub const CH: usize = ANALOG.len();
pub const ANALOG_GPIOS: [u8; CH] = {
    let mut gpios = [0; CH];
    let mut i = 0;
    while i < CH {
        gpios[i] = ANALOG[i].0;
        i += 1;
    }
    gpios
};
pub const ANALOG_CHANNELS: [AdcChannel; CH] = {
    let mut channels = [ANALOG[0].1; CH];
    let mut i = 0;
    while i < CH {
        channels[i] = ANALOG[i].1;
        i += 1;
    }
    channels
};

pub const fn is_analog(gpio: u8) -> bool {
    let mut i = 0;
    while i < CH {
        if ANALOG[i].0 == gpio {
            return true;
        }
        i += 1;
    }
    false
}

const _: () = {
    assert!(LINES.len() == 8);
    let mut i = 0;
    while i < CH {
        let gpio = ANALOG[i].0;
        assert!(gpio >= 1 && gpio <= 10, "only GPIO1 to GPIO10 can be analog inputs");
        let mut k = 0;
        while k < i {
            assert!(ANALOG[k].0 != gpio, "a GPIO is listed twice in ANALOG");
            k += 1;
        }
        i += 1;
    }
};

/// Lines still used for logic, D0 in the lowest bit.
pub const LOGIC_MASK: u8 = {
    let (mut mask, mut i) = (0, 0);
    while i < 8 {
        if !is_analog(FIRST_LINE + i) {
            mask |= 1 << i;
        }
        i += 1;
    }
    mask
};
pub const LOGIC_NAMES: [&str; LOGIC_MASK.count_ones() as usize] = {
    let mut names = [""; LOGIC_MASK.count_ones() as usize];
    let (mut i, mut n) = (0, 0);
    while i < 8 {
        if LOGIC_MASK >> i & 1 == 1 {
            names[n] = LINES[i];
            n += 1;
        }
        i += 1;
    }
    names
};
