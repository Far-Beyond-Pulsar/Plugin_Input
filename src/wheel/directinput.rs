//! Wheels on Windows, through DirectInput 8.
//!
//! Devices are opened non-exclusive and in the background, and only their
//! state is read: nothing is ever sent to them here, so another program using
//! the same wheel is not disturbed. Force feedback needs exclusive access and
//! is a second opening of the device (`crate::ffb::directinput`).
//!
//! Each device's thread of use needs a window of its own for DirectInput's
//! cooperative level: a message-only window, never shown.

use std::ffi::c_void;
use std::mem::size_of;
use std::sync::{Mutex, MutexGuard, PoisonError};

use windows::core::{w, BOOL, GUID, PCWSTR};
use windows::Win32::Devices::HumanInterfaceDevice::*;
use windows::Win32::Foundation::{HINSTANCE, HWND};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};

use super::{wanted, AxisId, Device, DeviceInfo, RawState};

const AXIS_MAX: i32 = 65535;
/// Where each axis, hat and button sits in [`State`].
const AXES: [(AxisId, GUID); 8] = [
    (AxisId::X, GUID_XAxis),
    (AxisId::Y, GUID_YAxis),
    (AxisId::Z, GUID_ZAxis),
    (AxisId::Rx, GUID_RxAxis),
    (AxisId::Ry, GUID_RyAxis),
    (AxisId::Rz, GUID_RzAxis),
    (AxisId::Slider0, GUID_Slider),
    (AxisId::Slider1, GUID_Slider),
];
/// What [`object_formats`] is given: the axes' and the hat's.
pub(crate) const FORMAT_GUIDS: [GUID; 9] = [
    GUID_XAxis,
    GUID_YAxis,
    GUID_ZAxis,
    GUID_RxAxis,
    GUID_RyAxis,
    GUID_RzAxis,
    GUID_Slider,
    GUID_Slider,
    GUID_POV,
];
pub(crate) const STATE_SIZE: u32 = size_of::<State>() as u32;
const POVS: usize = 4;
const BUTTONS: usize = 128;

#[repr(C)]
#[derive(Clone, Copy)]
struct State {
    axes: [i32; 8],
    povs: [u32; POVS],
    buttons: [u8; BUTTONS],
}

const ANY_INSTANCE: u32 = 0x00FF_FF00;
const OPTIONAL: u32 = 0x8000_0000;

/// The data format that fills [`State`].
pub(crate) fn object_formats(guids: &[GUID; 9]) -> Vec<DIOBJECTDATAFORMAT> {
    let mut formats = Vec::with_capacity(8 + POVS + BUTTONS);
    for (i, _) in AXES.iter().enumerate() {
        formats.push(DIOBJECTDATAFORMAT {
            pguid: &guids[i],
            dwOfs: (i * size_of::<i32>()) as u32,
            dwType: DIDFT_AXIS | ANY_INSTANCE | OPTIONAL,
            dwFlags: 0,
        });
    }
    let povs_at = 8 * size_of::<i32>();
    for i in 0..POVS {
        formats.push(DIOBJECTDATAFORMAT {
            pguid: &guids[8],
            dwOfs: (povs_at + i * size_of::<u32>()) as u32,
            dwType: DIDFT_POV | ANY_INSTANCE | OPTIONAL,
            dwFlags: 0,
        });
    }
    let buttons_at = povs_at + POVS * size_of::<u32>();
    for i in 0..BUTTONS {
        formats.push(DIOBJECTDATAFORMAT {
            pguid: std::ptr::null(),
            dwOfs: (buttons_at + i) as u32,
            dwType: DIDFT_BUTTON | ANY_INSTANCE | OPTIONAL,
            dwFlags: 0,
        });
    }
    formats
}

pub(crate) struct Window(pub(crate) HWND);

impl Window {
    fn new() -> Option<Window> {
        // SAFETY: a message-only window of the built-in `STATIC` class, with
        // no pointers of ours kept by it.
        let window = unsafe {
            let module = GetModuleHandleW(PCWSTR::null()).ok()?;
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                w!("Pulsar input"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(HINSTANCE(module.0)),
                None,
            )
        };
        window.ok().map(Window)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: the window this value made, destroyed once. Fails harmlessly
        // from another thread.
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

struct DirectInputWheel {
    device: IDirectInputDevice8W,
    info: DeviceInfo,
    _window: std::rc::Rc<Window>,
}

impl Drop for DirectInputWheel {
    fn drop(&mut self) {
        // SAFETY: a live device; unacquiring twice is allowed.
        let _ = unsafe { self.device.Unacquire() };
    }
}

fn hat_of(pov: u32) -> (i8, i8) {
    // Hundredths of a degree clockwise from up; centred is 0xFFFF.
    if pov & 0xFFFF == 0xFFFF {
        return (0, 0);
    }
    match (pov + 2250) / 4500 % 8 {
        0 => (0, 1),
        1 => (1, 1),
        2 => (1, 0),
        3 => (1, -1),
        4 => (0, -1),
        5 => (-1, -1),
        6 => (-1, 0),
        _ => (-1, 1),
    }
}

impl Device for DirectInputWheel {
    fn info(&self) -> &DeviceInfo {
        &self.info
    }

    fn read(&mut self) -> Option<RawState> {
        let mut state = State {
            axes: [AXIS_MAX / 2; 8],
            povs: [0xFFFF; POVS],
            buttons: [0; BUTTONS],
        };
        // SAFETY: `state` is exactly the size and layout of the data format
        // this device was given.
        let read = unsafe {
            let _ = self.device.Poll();
            let read = self.device.GetDeviceState(
                size_of::<State>() as u32,
                (&mut state as *mut State).cast::<c_void>(),
            );
            if read.is_err() {
                // Lost (the desktop was locked, or it was unplugged): take it
                // again, and give up on it if that fails.
                self.device.Acquire().ok()?;
                let _ = self.device.Poll();
                self.device.GetDeviceState(
                    size_of::<State>() as u32,
                    (&mut state as *mut State).cast::<c_void>(),
                )
            } else {
                read
            }
        };
        read.ok()?;
        let mut raw = RawState::default();
        for (i, (axis, _)) in AXES.iter().enumerate() {
            if self.info.axes.contains(axis) {
                raw.set_axis(*axis, state.axes[i] as f32 / AXIS_MAX as f32);
            }
        }
        for (i, button) in state.buttons.iter().enumerate() {
            if button & 0x80 != 0 {
                raw.buttons |= 1 << i;
            }
        }
        if self.info.hats > 0 {
            raw.hat = hat_of(state.povs[0]);
        }
        Some(raw)
    }
}

unsafe extern "system" fn collect_devices(
    instance: *mut DIDEVICEINSTANCEW,
    found: *mut c_void,
) -> BOOL {
    // SAFETY: DirectInput passes a valid instance, and `found` is the vector
    // given to `EnumDevices`.
    unsafe {
        (*found.cast::<Vec<DIDEVICEINSTANCEW>>()).push(*instance);
    }
    // DIENUM_CONTINUE
    BOOL(1)
}

pub(crate) fn text(wide: &[u16]) -> String {
    let end = wide.iter().position(|c| *c == 0).unwrap_or(wide.len());
    String::from_utf16_lossy(&wide[..end])
}

/// DirectInput, for one thread at a time.
///
/// Wheels are read and driven on threads of their own, one of each for every
/// game in the process, and each looks for its device again and again. Several
/// `IDirectInput8` share one list of devices inside the system's DLL, so only
/// one thread may list and open them: whoever holds this value.
pub(crate) struct DirectInput {
    input: IDirectInput8W,
    // Last, so that the interface is let go before the next thread's turn.
    _turn: MutexGuard<'static, ()>,
}

impl std::ops::Deref for DirectInput {
    type Target = IDirectInput8W;

    fn deref(&self) -> &IDirectInput8W {
        &self.input
    }
}

/// Every attached game controller as DirectInput lists it, with its identity.
pub(crate) fn enumerate(input: &DirectInput) -> Vec<DIDEVICEINSTANCEW> {
    let mut found: Vec<DIDEVICEINSTANCEW> = Vec::new();
    // SAFETY: the callback only writes to `found`, which outlives the call.
    let listed = unsafe {
        input.EnumDevices(
            DI8DEVCLASS_GAMECTRL,
            Some(collect_devices),
            (&mut found as *mut Vec<DIDEVICEINSTANCEW>).cast(),
            DIEDFL_ATTACHEDONLY,
        )
    };
    if let Err(error) = listed {
        tracing::warn!(%error, "input: couldn't list game controllers");
    }
    found
}

/// A listed device's name, ids and whether it says it is a driving one, when it
/// is one that is read as a wheel.
pub(crate) fn identity(
    instance: &DIDEVICEINSTANCEW,
    filter: &str,
) -> Option<(String, u16, u16, bool)> {
    let name = text(&instance.tszProductName);
    // A HID device's product GUID holds its product and vendor ids.
    let ids = instance.guidProduct.data1;
    let (vendor, product) = (ids as u16, (ids >> 16) as u16);
    let driving = instance.dwDevType & 0xFF == DI8DEVTYPE_DRIVING;
    wanted(&name, vendor, product, driving, filter).then_some((name, vendor, product, driving))
}

fn open(
    input: &IDirectInput8W,
    instance: &DIDEVICEINSTANCEW,
    window: &std::rc::Rc<Window>,
    filter: &str,
) -> Option<DirectInputWheel> {
    let (name, vendor, product, driving) = identity(instance, filter)?;
    // SAFETY: calls on live COM objects with structures of the sizes they say.
    unsafe {
        let mut device: Option<IDirectInputDevice8W> = None;
        input
            .CreateDevice(&instance.guidInstance, &mut device, None)
            .ok()?;
        let device = device?;

        let guids = FORMAT_GUIDS;
        let mut formats = object_formats(&guids);
        let mut format = DIDATAFORMAT {
            dwSize: size_of::<DIDATAFORMAT>() as u32,
            dwObjSize: size_of::<DIOBJECTDATAFORMAT>() as u32,
            dwFlags: DIDF_ABSAXIS,
            dwDataSize: size_of::<State>() as u32,
            dwNumObjs: formats.len() as u32,
            rgodf: formats.as_mut_ptr(),
        };
        device.SetDataFormat(&mut format).ok()?;
        device
            .SetCooperativeLevel(window.0, DISCL_BACKGROUND | DISCL_NONEXCLUSIVE)
            .ok()?;

        // Every axis over the same range. This is how this program reads the
        // device, not a setting of the device.
        let mut range = DIPROPRANGE {
            diph: DIPROPHEADER {
                dwSize: size_of::<DIPROPRANGE>() as u32,
                dwHeaderSize: size_of::<DIPROPHEADER>() as u32,
                dwObj: 0,
                dwHow: DIPH_DEVICE,
            },
            lMin: 0,
            lMax: AXIS_MAX,
        };
        let _ = device.SetProperty(&DIPROP_RANGE, &mut range.diph);

        let mut caps = DIDEVCAPS {
            dwSize: size_of::<DIDEVCAPS>() as u32,
            ..Default::default()
        };
        device.GetCapabilities(&mut caps).ok()?;

        // Which axes there are: ask for each one's place in the format.
        let mut axes = Vec::new();
        for (i, (axis, _)) in AXES.iter().enumerate() {
            let mut object = DIDEVICEOBJECTINSTANCEW {
                dwSize: size_of::<DIDEVICEOBJECTINSTANCEW>() as u32,
                ..Default::default()
            };
            let offset = (i * size_of::<i32>()) as u32;
            if device
                .GetObjectInfo(&mut object, offset, DIPH_BYOFFSET)
                .is_ok()
            {
                axes.push(*axis);
            }
        }

        device.Acquire().ok()?;
        Some(DirectInputWheel {
            device,
            info: DeviceInfo {
                name,
                vendor,
                product,
                driving,
                axes,
                force_feedback: caps.dwFlags & DIDC_FORCEFEEDBACK != 0,
                buttons: caps.dwButtons.min(BUTTONS as u32) as u16,
                hats: caps.dwPOVs.min(POVS as u32) as u8,
            },
            _window: window.clone(),
        })
    }
}

/// DirectInput, once no other thread uses it to list or open devices.
pub(crate) fn direct_input() -> Option<DirectInput> {
    static TURN: Mutex<()> = Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(PoisonError::into_inner);
    // SAFETY: the interface id matches the type the pointer is read as.
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null()).ok()?;
        let mut raw: *mut c_void = std::ptr::null_mut();
        DirectInput8Create(
            HINSTANCE(module.0),
            DIRECTINPUT_VERSION,
            &<IDirectInput8W as windows::core::Interface>::IID,
            &mut raw,
            None,
        )
        .ok()?;
        (!raw.is_null()).then(|| DirectInput {
            input: <IDirectInput8W as windows::core::Interface>::from_raw(raw),
            _turn: turn,
        })
    }
}

/// Open the attached wheels, driving devices first.
pub fn open_wheels(filter: &str) -> Vec<Box<dyn Device>> {
    let Some(input) = direct_input() else {
        return Vec::new();
    };
    let Some(window) = Window::new() else {
        return Vec::new();
    };
    let window = std::rc::Rc::new(window);
    let mut wheels: Vec<DirectInputWheel> = enumerate(&input)
        .iter()
        .filter_map(|instance| open(&input, instance, &window, filter))
        .collect();
    wheels.sort_by_key(|wheel| !wheel.info.driving);
    wheels
        .into_iter()
        .map(|wheel| Box::new(wheel) as Box<dyn Device>)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pov_is_a_direction_and_centred_is_none() {
        assert_eq!(hat_of(0xFFFF), (0, 0));
        assert_eq!(hat_of(u32::MAX), (0, 0));
        assert_eq!(hat_of(0), (0, 1));
        assert_eq!(hat_of(9000), (1, 0));
        assert_eq!(hat_of(22500), (-1, -1));
        assert_eq!(hat_of(31500), (-1, 1));
    }

    #[test]
    fn one_thread_at_a_time_has_directinput() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static INSIDE: AtomicUsize = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..3 {
                        let input = direct_input().expect("DirectInput");
                        assert_eq!(INSIDE.fetch_add(1, Ordering::SeqCst), 0);
                        enumerate(&input);
                        INSIDE.fetch_sub(1, Ordering::SeqCst);
                    }
                });
            }
        });
    }

    #[test]
    fn the_data_format_covers_the_state_without_overlap() {
        let guids = [GUID_XAxis; 9];
        let formats = object_formats(&guids);
        assert_eq!(formats.len(), 8 + POVS + BUTTONS);
        let last = formats.last().expect("buttons");
        assert_eq!(last.dwOfs as usize + 1, size_of::<State>());
    }
}
