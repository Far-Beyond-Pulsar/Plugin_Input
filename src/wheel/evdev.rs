//! Wheels on Linux, through `/dev/input/event*`.
//!
//! Devices are opened read only and their state is asked for, so nothing is
//! sent to them and no other program is shut out. Buttons are numbered in the
//! order of their key codes, which for HID devices is the order of the
//! device's own report, as on Windows.
//!
//! Needs read access to the event nodes (usually the `input` group).

use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{wanted, AxisId, Device, DeviceInfo, RawState};

const EV_KEY: u32 = 0x01;
const EV_ABS: u32 = 0x03;
const EV_FF: usize = 0x15;
/// Buttons start here; below are keyboard keys.
const BTN_MISC: usize = 0x100;
const KEY_MAX: usize = 0x2ff;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const AXES: [(AxisId, u16); 11] = [
    (AxisId::X, 0x00),
    (AxisId::Y, 0x01),
    (AxisId::Z, 0x02),
    (AxisId::Rx, 0x03),
    (AxisId::Ry, 0x04),
    (AxisId::Rz, 0x05),
    (AxisId::Throttle, 0x06),
    (AxisId::Rudder, 0x07),
    (AxisId::Wheel, 0x08),
    (AxisId::Gas, 0x09),
    (AxisId::Brake, 0x0a),
];

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct AbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

/// `_IOC(_IOC_READ, 'E', number, size)`.
const fn read_request(number: u32, size: usize) -> u64 {
    (2u64 << 30) | ((size as u64) << 16) | ((b'E' as u64) << 8) | number as u64
}

/// An ioctl that fills `into`; whether it did.
fn ask<T: ?Sized>(file: &File, number: u32, into: &mut T) -> bool {
    let size = std::mem::size_of_val(into);
    let pointer = (into as *mut T).cast::<u8>();
    // SAFETY: the request says how many bytes may be written, and that is the
    // size of `into`.
    unsafe { libc::ioctl(file.as_raw_fd(), read_request(number, size) as _, pointer) >= 0 }
}

fn bit(bits: &[u8], index: usize) -> bool {
    bits.get(index / 8)
        .is_some_and(|byte| byte & (1 << (index % 8)) != 0)
}

struct EvdevWheel {
    file: File,
    info: DeviceInfo,
    /// Key codes of the buttons, in order.
    buttons: Vec<usize>,
    hat: bool,
}

impl EvdevWheel {
    fn absolute(&self, code: u16) -> Option<AbsInfo> {
        let mut info = AbsInfo::default();
        ask(&self.file, 0x40 + u32::from(code), &mut info).then_some(info)
    }
}

impl Device for EvdevWheel {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn read(&mut self) -> Option<RawState> {
        let mut raw = RawState::default();
        for (axis, code) in AXES {
            if !self.info.axes.contains(&axis) {
                continue;
            }
            let info = self.absolute(code)?;
            let span = (info.maximum - info.minimum).max(1) as f32;
            raw.set_axis(axis, (info.value - info.minimum) as f32 / span);
        }
        let mut keys = [0u8; KEY_MAX / 8 + 1];
        // EVIOCGKEY
        if !ask(&self.file, 0x18, &mut keys) {
            return None;
        }
        for (index, code) in self.buttons.iter().take(128).enumerate() {
            if bit(&keys, *code) {
                raw.buttons |= 1 << index;
            }
        }
        if self.hat {
            let x = self.absolute(ABS_HAT0X)?.value.signum();
            // Down is positive in evdev, up in ours.
            let y = -self.absolute(ABS_HAT0Y)?.value.signum();
            raw.hat = (x as i8, y as i8);
        }
        Some(raw)
    }
}

/// The event device nodes (`/dev/input/event*`), in order. Force feedback
/// (`crate::ffb::evdev`) finds its devices here too.
// /dev/input is the machine's own device nodes, not project files.
#[expect(clippy::disallowed_methods)]
pub(crate) fn event_nodes() -> Vec<PathBuf> {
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
}

/// Open one of [`event_nodes`] for reading, and for writing if `write`, with
/// the `open(2)` flags `flags`.
// A device node of this machine, not a project file.
#[expect(clippy::disallowed_methods)]
pub(crate) fn open_node(path: &Path, write: bool, flags: i32) -> Option<File> {
    OpenOptions::new()
        .read(true)
        .write(write)
        .custom_flags(flags)
        .open(path)
        .ok()
}

fn open(path: &Path, filter: &str) -> Option<EvdevWheel> {
    let file = open_node(path, false, libc::O_NONBLOCK)?;
    let mut kinds = [0u8; 4];
    let mut absolute = [0u8; 8];
    let mut keys = [0u8; KEY_MAX / 8 + 1];
    // EVIOCGBIT(0), (EV_ABS), (EV_KEY)
    if !ask(&file, 0x20, &mut kinds)
        || !bit(&kinds, EV_ABS as usize)
        || !ask(&file, 0x20 + EV_ABS, &mut absolute)
    {
        return None;
    }
    let _ = ask(&file, 0x20 + EV_KEY, &mut keys);
    let buttons: Vec<usize> = (BTN_MISC..=KEY_MAX).filter(|c| bit(&keys, *c)).collect();
    // A touchpad or tablet has absolute axes too: a controller has buttons.
    if buttons.is_empty() {
        return None;
    }
    let mut id = InputId::default();
    let mut name = [0u8; 256];
    // EVIOCGID, EVIOCGNAME
    if !ask(&file, 0x02, &mut id) || !ask(&file, 0x06, &mut name) {
        return None;
    }
    let end = name.iter().position(|b| *b == 0).unwrap_or(name.len());
    let name = String::from_utf8_lossy(&name[..end]).into_owned();
    let axes: Vec<AxisId> = AXES
        .iter()
        .filter(|(_, code)| bit(&absolute, usize::from(*code)))
        .map(|(axis, _)| *axis)
        .collect();
    let driving = axes.contains(&AxisId::Wheel);
    if axes.is_empty() || !wanted(&name, id.vendor, id.product, driving, filter) {
        return None;
    }
    let hat = bit(&absolute, usize::from(ABS_HAT0X));
    Some(EvdevWheel {
        info: DeviceInfo {
            name,
            vendor: id.vendor,
            product: id.product,
            driving,
            axes,
            force_feedback: bit(&kinds, EV_FF),
            buttons: buttons.len().min(128) as u16,
            hats: u8::from(hat),
        },
        file,
        buttons,
        hat,
    })
}

/// Open the attached wheels, driving devices first.
pub fn open_wheels(filter: &str) -> Vec<Box<dyn Device>> {
    let mut wheels: Vec<EvdevWheel> = event_nodes()
        .iter()
        .filter_map(|p| open(p, filter))
        .collect();
    wheels.sort_by_key(|wheel| !wheel.info.driving);
    wheels
        .into_iter()
        .map(|wheel| Box::new(wheel) as Box<dyn Device>)
        .collect()
}
