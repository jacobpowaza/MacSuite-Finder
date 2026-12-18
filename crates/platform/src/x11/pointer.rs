//! XInput 2 pointer devices: smooth-scroll valuators per source device.

use std::collections::HashMap;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::ConnectionExt as _;
use x11rb::protocol::xinput::{self, ConnectionExt as _, DeviceClassData, DeviceType, Fp3232, ScrollType};

/// XI "all devices" pseudo device id.
pub(super) const ALL_DEVICES: u16 = 0;
/// XI "all master devices" pseudo device id.
pub(super) const ALL_MASTER_DEVICES: u16 = 1;

pub(super) fn fp3232(v: Fp3232) -> f64 {
    f64::from(v.integral) + f64::from(v.frac) / 4_294_967_296.0
}

pub(super) fn fp1616(v: i32) -> f64 {
    f64::from(v) / 65536.0
}

struct ScrollAxis {
    number: u16,
    vertical: bool,
    increment: f64,
    last: Option<f64>,
}

struct ScrollDevice {
    axes: Vec<ScrollAxis>,
    touchpad: bool,
}

/// Scroll valuator state of all slave pointer devices.
pub(super) struct Xi2 {
    pub(super) master_pointer: u16,
    pub(super) master_keyboard: u16,
    devices: HashMap<u16, ScrollDevice>,
}

/// One scroll step decoded from motion valuators.
pub(super) struct ScrollDelta {
    /// In scroll units (1.0 = one wheel detent / one `increment`).
    pub dx: f64,
    pub dy: f64,
    pub touchpad: bool,
}

fn looks_like_touchpad(name: &str, props: &[String]) -> bool {
    if props.iter().any(|p| p == "libinput Tapping Enabled" || p.starts_with("Synaptics ")) {
        return true;
    }
    let n = name.to_ascii_lowercase();
    ["touchpad", "trackpad", "synaptics", "glidepoint", "clickpad"].iter().any(|k| n.contains(k))
}

impl Xi2 {
    /// Query XInput 2.2 (2.1 for smooth scrolling). `None` when unavailable.
    pub(super) fn new<C: Connection>(conn: &C) -> Option<Xi2> {
        conn.extension_information(xinput::X11_EXTENSION_NAME).ok().flatten()?;
        let v = conn.xinput_xi_query_version(2, 2).ok()?.reply().ok()?;
        if v.major_version < 2 || (v.major_version == 2 && v.minor_version < 1) {
            log::info!("x11: XInput {}.{} has no smooth scrolling", v.major_version, v.minor_version);
            return None;
        }
        let mut xi = Xi2 { master_pointer: 2, master_keyboard: 3, devices: HashMap::new() };
        xi.refresh(conn);
        Some(xi)
    }

    /// Re-read all devices (hierarchy changes, device class changes).
    pub(super) fn refresh<C: Connection>(&mut self, conn: &C) {
        let Ok(reply) = conn.xinput_xi_query_device(ALL_DEVICES).map_err(|_| ()).and_then(|c| c.reply().map_err(|_| ())) else {
            return;
        };
        self.devices.clear();
        for info in &reply.infos {
            if info.type_ == DeviceType::MASTER_POINTER {
                self.master_pointer = info.deviceid;
                continue;
            }
            if info.type_ == DeviceType::MASTER_KEYBOARD {
                self.master_keyboard = info.deviceid;
                continue;
            }
            if info.type_ != DeviceType::SLAVE_POINTER && info.type_ != DeviceType::FLOATING_SLAVE {
                continue;
            }
            self.add_device(conn, info.deviceid, &String::from_utf8_lossy(&info.name), &info.classes);
        }
    }

    fn add_device<C: Connection>(&mut self, conn: &C, id: u16, name: &str, classes: &[xinput::DeviceClass]) {
        let mut axes = Vec::new();
        let mut values = HashMap::new();
        for class in classes {
            match &class.data {
                DeviceClassData::Scroll(s) => {
                    let inc = fp3232(s.increment);
                    axes.push(ScrollAxis {
                        number: s.number,
                        vertical: s.scroll_type == ScrollType::VERTICAL,
                        increment: if inc.abs() < 1e-6 { 1.0 } else { inc },
                        last: None,
                    });
                }
                DeviceClassData::Valuator(v) => {
                    values.insert(v.number, fp3232(v.value));
                }
                _ => {}
            }
        }
        if axes.is_empty() {
            self.devices.remove(&id);
            return;
        }
        for a in &mut axes {
            a.last = values.get(&a.number).copied();
        }
        let props: Vec<String> = conn
            .xinput_xi_list_properties(id)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                let cookies: Vec<_> = r.properties.iter().filter_map(|&a| conn.get_atom_name(a).ok()).collect();
                cookies.into_iter().filter_map(|c| c.reply().ok()).map(|r| String::from_utf8_lossy(&r.name).into_owned()).collect()
            })
            .unwrap_or_default();
        let touchpad = looks_like_touchpad(name, &props);
        log::debug!("x11: scroll device {id} {name:?} touchpad={touchpad}");
        self.devices.insert(id, ScrollDevice { axes, touchpad });
    }

    /// A device's classes changed (e.g. the master switched slaves or a device was replugged).
    pub(super) fn device_changed<C: Connection>(&mut self, conn: &C, sourceid: u16, classes: &[xinput::DeviceClass]) {
        if self.devices.contains_key(&sourceid) || !classes.is_empty() {
            let name = conn
                .xinput_xi_query_device(sourceid)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| r.infos.into_iter().next())
                .map(|i| String::from_utf8_lossy(&i.name).into_owned())
                .unwrap_or_default();
            if !name.is_empty() {
                self.add_device(conn, sourceid, &name, classes);
            }
        }
    }

    /// The pointer entered one of our windows: valuator values seen while it was elsewhere were
    /// missed, so re-read the current values instead of producing a jump.
    pub(super) fn reset_scroll<C: Connection>(&mut self, conn: &C, sourceid: u16) {
        let Some(dev) = self.devices.get_mut(&sourceid) else { return };
        let reply = conn.xinput_xi_query_device(sourceid).ok().and_then(|c| c.reply().ok());
        let mut values = HashMap::new();
        if let Some(r) = reply {
            for info in &r.infos {
                for class in &info.classes {
                    if let DeviceClassData::Valuator(v) = &class.data {
                        values.insert(v.number, fp3232(v.value));
                    }
                }
            }
        }
        for a in &mut dev.axes {
            a.last = values.get(&a.number).copied();
        }
    }

    /// Decode scroll deltas from the valuators of a motion event.
    pub(super) fn scroll(&mut self, sourceid: u16, valuator_mask: &[u32], axisvalues: &[Fp3232]) -> Option<ScrollDelta> {
        let dev = self.devices.get_mut(&sourceid)?;
        let mut idx = 0usize;
        let (mut dx, mut dy) = (0.0f64, 0.0f64);
        let mut any = false;
        for (word_i, word) in valuator_mask.iter().enumerate() {
            for bit in 0..32u32 {
                if word & (1 << bit) == 0 {
                    continue;
                }
                let number = (word_i as u32 * 32 + bit) as u16;
                let v = axisvalues.get(idx).copied().map(fp3232)?;
                idx += 1;
                if let Some(axis) = dev.axes.iter_mut().find(|a| a.number == number) {
                    if let Some(last) = axis.last {
                        let d = (v - last) / axis.increment;
                        if axis.vertical {
                            dy += d;
                        } else {
                            dx += d;
                        }
                        any = true;
                    }
                    axis.last = Some(v);
                }
            }
        }
        (any && (dx != 0.0 || dy != 0.0)).then_some(ScrollDelta { dx, dy, touchpad: dev.touchpad })
    }

    pub(super) fn has_scroll_device(&self, sourceid: u16) -> bool {
        self.devices.contains_key(&sourceid)
    }
}
