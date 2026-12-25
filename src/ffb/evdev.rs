//! Force feedback on Linux, through the input event interface
//! (`/dev/input/event*`, opened for writing): wheel motors and gamepad
//! rumble. Which effects a wheel has is its driver's choice.
//!
//! Every effect has a finite length and is sent again while wanted, so the
//! kernel ends it if this program stops running. Closing the file removes the
//! effects.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::time::Instant;

use super::{
    ForceDevice, RumbleDevice, RumbleOutput, Sent, Supports, WheelOutput, EFFECT_LIFETIME,
};

const EV_FF: u16 = 0x15;
const FF_RUMBLE: u16 = 0x50;
const FF_PERIODIC: u16 = 0x51;
const FF_CONSTANT: u16 = 0x52;
const FF_SPRING: u16 = 0x53;
const FF_DAMPER: u16 = 0x55;
const FF_SINE: u16 = 0x5a;
/// The direction of a sideways force.
const SIDEWAYS: u16 = 0x4000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Envelope {
    attack_length: u16,
    attack_level: u16,
    fade_length: u16,
    fade_level: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Periodic {
    waveform: u16,
    period: u16,
    magnitude: i16,
    offset: i16,
    phase: u16,
    envelope: Envelope,
    custom_len: u32,
    custom_data: *mut i16,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Condition {
    right_saturation: u16,
    left_saturation: u16,
    right_coeff: i16,
    left_coeff: i16,
    deadband: u16,
    center: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
union Specific {
    constant: (i16, Envelope),
    periodic: Periodic,
    condition: [Condition; 2],
    rumble: (u16, u16),
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Effect {
    kind: u16,
    id: i16,
    direction: u16,
    trigger: (u16, u16),
    /// Length and delay, milliseconds.
    replay: (u16, u16),
    specific: Specific,
}

/// `_IOC(_IOC_WRITE, 'E', number, size)`.
const fn write_request(number: u32, size: usize) -> u64 {
    (1u64 << 30) | ((size as u64) << 16) | ((b'E' as u64) << 8) | number as u64
}

/// `_IOC(_IOC_READ, 'E', number, size)`.
const fn read_request(number: u32, size: usize) -> u64 {
    (2u64 << 30) | ((size as u64) << 16) | ((b'E' as u64) << 8) | number as u64
}

fn bit(bits: &[u8], index: u16) -> bool {
    bits.get(usize::from(index) / 8)
        .is_some_and(|byte| byte & (1 << (index % 8)) != 0)
}

/// One effect's slot on the device.
struct Slot<T> {
    id: i16,
    sent: Sent<T>,
}

impl<T: PartialEq + Copy> Slot<T> {
    fn new() -> Self {
        Self {
            id: -1,
            sent: Sent::default(),
        }
    }
}

/// An event device with force feedback.
struct Pad {
    file: File,
    name: String,
    features: [u8; 16],
}

impl Pad {
    fn play(&self, id: i16, on: bool) -> bool {
        let event = libc::input_event {
            time: libc::timeval {
                tv_sec: 0,
                tv_usec: 0,
            },
            type_: EV_FF,
            code: id as u16,
            value: i32::from(on),
        };
        // SAFETY: the event's own bytes, for the length of the write.
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (&event as *const libc::input_event).cast::<u8>(),
                std::mem::size_of::<libc::input_event>(),
            )
        };
        (&self.file).write_all(bytes).is_ok()
    }

    /// Upload (or update) the effect of `slot` and start it.
    fn send<T: PartialEq + Copy>(
        &self,
        slot: &mut Slot<T>,
        value: T,
        now: Instant,
        kind: u16,
        direction: u16,
        specific: Specific,
    ) -> bool {
        if !slot.sent.due(value, now) {
            return true;
        }
        let mut effect = Effect {
            kind,
            id: slot.id,
            direction,
            trigger: (0, 0),
            replay: (EFFECT_LIFETIME.as_millis() as u16, 0),
            specific,
        };
        // EVIOCSFF
        // SAFETY: the kernel reads the structure and writes back the id.
        let uploaded = unsafe {
            libc::ioctl(
                self.file.as_raw_fd(),
                write_request(0x80, std::mem::size_of::<Effect>()) as _,
                &mut effect as *mut Effect,
            ) >= 0
        };
        if !uploaded {
            return false;
        }
        slot.id = effect.id;
        slot.sent.record(value, now);
        self.play(effect.id, true)
    }

    fn halt<T: PartialEq + Copy>(&self, slot: &mut Slot<T>) {
        if slot.sent.is_on() {
            self.play(slot.id, false);
            slot.sent.forget();
        }
    }
}

// The machine's own device nodes, not project files.
#[allow(clippy::disallowed_methods)]
fn pads() -> Vec<Pad> {
    let Ok(entries) = std::fs::read_dir("/dev/input") else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("event"))
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
        .iter()
        .filter_map(|path| {
            let file = OpenOptions::new().read(true).write(true).open(path).ok()?;
            let mut features = [0u8; 16];
            let mut name = [0u8; 256];
            // EVIOCGBIT(EV_FF), EVIOCGNAME
            // SAFETY: each request says how many bytes may be written.
            let ok = unsafe {
                libc::ioctl(
                    file.as_raw_fd(),
                    read_request(0x20 + u32::from(EV_FF), features.len()) as _,
                    features.as_mut_ptr(),
                ) >= 0
                    && libc::ioctl(
                        file.as_raw_fd(),
                        read_request(0x06, name.len()) as _,
                        name.as_mut_ptr(),
                    ) >= 0
            };
            if !ok || features.iter().all(|b| *b == 0) {
                return None;
            }
            let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
            Some(Pad {
                name: String::from_utf8_lossy(&name[..end]).into_owned(),
                file,
                features,
            })
        })
        .collect()
}

fn level(value: f32) -> i16 {
    (value.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16
}

struct Wheel {
    pad: Pad,
    constant: Slot<f32>,
    spring: Slot<(f32, f32, f32)>,
    damper: Slot<(f32, f32)>,
    vibration: Slot<(f32, f32)>,
}

fn conditions(limit: f32, stiffness: f32, center: f32) -> Specific {
    let condition = Condition {
        right_saturation: (limit.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16,
        left_saturation: (limit.clamp(0.0, 1.0) * f32::from(u16::MAX)) as u16,
        right_coeff: level(stiffness),
        left_coeff: level(stiffness),
        deadband: 0,
        center: level(center),
    };
    Specific {
        condition: [condition; 2],
    }
}

impl ForceDevice for Wheel {
    fn name(&self) -> &str {
        &self.pad.name
    }

    fn supports(&self) -> Supports {
        Supports {
            constant: bit(&self.pad.features, FF_CONSTANT),
            spring: bit(&self.pad.features, FF_SPRING),
            damper: bit(&self.pad.features, FF_DAMPER),
            vibration: bit(&self.pad.features, FF_PERIODIC) && bit(&self.pad.features, FF_SINE),
        }
    }

    fn play(&mut self, output: &WheelOutput, now: Instant) -> bool {
        let supports = self.supports();
        let pad = &self.pad;
        let mut ok = true;
        if output.constant == 0.0 {
            pad.halt(&mut self.constant);
        } else if supports.constant {
            let specific = Specific {
                constant: (-level(output.constant), Envelope::default()),
            };
            ok &= pad.send(
                &mut self.constant,
                output.constant,
                now,
                FF_CONSTANT,
                SIDEWAYS,
                specific,
            );
        }
        if output.spring == 0.0 {
            pad.halt(&mut self.spring);
        } else if supports.spring {
            let value = (output.spring, output.spring_stiffness, output.center);
            let specific = conditions(value.0, value.1, value.2);
            ok &= pad.send(&mut self.spring, value, now, FF_SPRING, 0, specific);
        }
        if output.damper == 0.0 {
            pad.halt(&mut self.damper);
        } else if supports.damper {
            let value = (output.damper, output.damper_stiffness);
            let specific = conditions(value.0, value.1, 0.0);
            ok &= pad.send(&mut self.damper, value, now, FF_DAMPER, 0, specific);
        }
        if output.vibration == 0.0 {
            pad.halt(&mut self.vibration);
        } else if supports.vibration {
            let value = (output.vibration, output.frequency);
            let specific = Specific {
                periodic: Periodic {
                    waveform: FF_SINE,
                    period: (1000.0 / output.frequency) as u16,
                    magnitude: level(output.vibration),
                    offset: 0,
                    phase: 0,
                    envelope: Envelope::default(),
                    custom_len: 0,
                    custom_data: std::ptr::null_mut(),
                },
            };
            ok &= pad.send(
                &mut self.vibration,
                value,
                now,
                FF_PERIODIC,
                SIDEWAYS,
                specific,
            );
        }
        ok
    }

    fn stop(&mut self) {
        self.pad.halt(&mut self.constant);
        self.pad.halt(&mut self.spring);
        self.pad.halt(&mut self.damper);
        self.pad.halt(&mut self.vibration);
    }
}

impl Drop for Wheel {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The first wheel with a motor, by name (`filter`, or a wheel's usual names).
pub fn open_wheel(filter: &str) -> Option<Box<dyn ForceDevice>> {
    let filter = filter.trim().to_lowercase();
    let pad = pads().into_iter().find(|pad| {
        let name = pad.name.to_lowercase();
        if filter.is_empty() {
            bit(&pad.features, FF_CONSTANT)
        } else {
            name.contains(&filter)
        }
    })?;
    Some(Box::new(Wheel {
        pad,
        constant: Slot::new(),
        spring: Slot::new(),
        damper: Slot::new(),
        vibration: Slot::new(),
    }))
}

struct Rumbles(Vec<(Pad, Slot<(u16, u16)>)>);

impl RumbleDevice for Rumbles {
    fn play(&mut self, output: RumbleOutput, now: Instant) -> bool {
        let value = (
            (output.low * f32::from(u16::MAX)) as u16,
            (output.high * f32::from(u16::MAX)) as u16,
        );
        self.0.retain_mut(|(pad, slot)| {
            pad.send(slot, value, now, FF_RUMBLE, 0, Specific { rumble: value })
        });
        !self.0.is_empty()
    }

    fn stop(&mut self) {
        for (pad, slot) in &mut self.0 {
            pad.halt(slot);
        }
    }
}

impl Drop for Rumbles {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The attached gamepads that rumble.
pub fn open_rumble() -> Option<Box<dyn RumbleDevice>> {
    let pads: Vec<_> = pads()
        .into_iter()
        .filter(|pad| bit(&pad.features, FF_RUMBLE) && !bit(&pad.features, FF_CONSTANT))
        .map(|pad| (pad, Slot::new()))
        .collect();
    (!pads.is_empty()).then(|| Box::new(Rumbles(pads)) as Box<dyn RumbleDevice>)
}
