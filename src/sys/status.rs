//! The rest of quick settings: Wi-Fi and Bluetooth radios, the network, the battery, dark mode.
//!
//! Radios and the network are WinRT (`Windows.Devices.Radios`, `Windows.Networking.Connectivity`), which works from an
//! unpackaged program. WinRT calls block on their async results here: worker threads only (MTA).

use windows::Devices::Radios::{Radio, RadioKind, RadioState};
use windows::Foundation::TypedEventHandler;
use windows::Networking::Connectivity::{NetworkConnectivityLevel, NetworkInformation, NetworkStatusChangedEventHandler};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD, RegGetValueW, RegSetKeyValueW};
use windows::Win32::UI::WindowsAndMessaging::{HWND_BROADCAST, SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_SETTINGCHANGE};
use windows::core::w;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadioOn {
    On,
    Off,
    /// The radio exists but is switched off in hardware or by airplane mode.
    Unavailable,
    /// There is no such radio.
    Missing,
}

fn radio(kind: RadioKind) -> windows::core::Result<Option<Radio>> {
    let radios = Radio::GetRadiosAsync()?.join()?;
    for r in radios {
        if r.Kind()? == kind {
            return Ok(Some(r));
        }
    }
    Ok(None)
}

fn state_of(r: &Radio) -> RadioOn {
    match r.State() {
        Ok(s) if s == RadioState::On => RadioOn::On,
        Ok(s) if s == RadioState::Off => RadioOn::Off,
        _ => RadioOn::Unavailable,
    }
}

pub fn radio_state(kind: RadioKind) -> RadioOn {
    match radio(kind) {
        Ok(Some(r)) => state_of(&r),
        _ => RadioOn::Missing,
    }
}

/// The Wi-Fi and the Bluetooth radio, found together: looking for them is the dearest thing in the status.
pub fn radios() -> (RadioOn, RadioOn) {
    let all: Vec<Radio> = Radio::GetRadiosAsync().and_then(|a| a.join()).map(|v| v.into_iter().collect()).unwrap_or_default();
    let of = |kind| all.iter().find(|r| r.Kind().is_ok_and(|k| k == kind)).map_or(RadioOn::Missing, state_of);
    (of(RadioKind::WiFi), of(RadioKind::Bluetooth))
}

/// The radios that are listened to, each with what ends that.
static FOLLOWED: std::sync::Mutex<Vec<(Radio, i64)>> = std::sync::Mutex::new(Vec::new());

/// Has `heard` called, on a thread of Windows', whenever a radio is switched or the network is another one. Asked again (a
/// radio may have been plugged in), the radios there are now are listened to. Returns whether Windows will.
pub fn follow(heard: fn()) -> bool {
    static NETWORK: std::sync::Once = std::sync::Once::new();
    static NETWORK_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    use std::sync::atomic::Ordering::Relaxed;
    NETWORK.call_once(|| {
        // Windows' threads tell of it: they are there as long as somebody counts on them.
        let on = unsafe { windows::Win32::System::Com::CoIncrementMTAUsage() }.and_then(|_| {
            NetworkInformation::NetworkStatusChanged(&NetworkStatusChangedEventHandler::new(move |_| {
                heard();
                Ok(())
            }))
        });
        NETWORK_ON.store(on.is_ok(), Relaxed);
    });
    let run = || -> windows::core::Result<Vec<(Radio, i64)>> {
        let mut v = Vec::new();
        for r in Radio::GetRadiosAsync()?.join()? {
            let told = r.StateChanged(&TypedEventHandler::new(move |_, _| {
                heard();
                Ok(())
            }))?;
            v.push((r, told));
        }
        Ok(v)
    };
    let new = run();
    let on = new.is_ok() && NETWORK_ON.load(Relaxed);
    let old = std::mem::replace(&mut *FOLLOWED.lock().unwrap_or_else(|e| e.into_inner()), new.unwrap_or_default());
    for (r, told) in old {
        let _ = r.RemoveStateChanged(told);
    }
    on
}

/// Switches a radio. Windows asks the user once per app the first time (the access request is part of the call).
pub fn set_radio(kind: RadioKind, on: bool) -> Result<(), String> {
    let _ = Radio::RequestAccessAsync().and_then(|a| a.join());
    let r = radio(kind).map_err(|e| e.to_string())?.ok_or("no such radio")?;
    let state = if on { RadioState::On } else { RadioState::Off };
    let res = r.SetStateAsync(state).and_then(|a| a.join()).map_err(|e| e.to_string())?;
    crate::log!("radio {:?} -> {on}: {:?}", kind, res);
    Ok(())
}

pub fn wifi() -> RadioOn {
    radio_state(RadioKind::WiFi)
}

pub fn bluetooth() -> RadioOn {
    radio_state(RadioKind::Bluetooth)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Network {
    pub name: String,
    pub internet: bool,
    pub wifi: bool,
}

pub fn network() -> Option<Network> {
    let p = NetworkInformation::GetInternetConnectionProfile().ok()?;
    let name = p.ProfileName().map(|s| s.to_string_lossy()).unwrap_or_default();
    let level = p.GetNetworkConnectivityLevel().ok()?;
    let wifi = p.IsWlanConnectionProfile().unwrap_or(false);
    Some(Network { name, internet: level == NetworkConnectivityLevel::InternetAccess, wifi })
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Battery {
    pub percent: Option<u8>,
    pub charging: bool,
    pub on_ac: bool,
    /// The minutes it lasts, as Windows reckons, while it runs down and Windows knows.
    pub left: Option<u32>,
}

/// What Windows says of the time a battery lasts (seconds, or -1), in minutes: None while it does not know, plugged in, and for
/// a number that is no forecast (after days of sleep there have been such). Pure.
fn minutes_left(seconds: u32, on_ac: bool, charging: bool) -> Option<u32> {
    const MOST: u32 = 100 * 60;
    if on_ac || charging || seconds == 0 { None } else { Some((seconds / 60).max(1)).filter(|m| *m < MOST) }
}

impl Battery {
    /// "3 h 10 min left". Pure.
    pub fn left_said(&self) -> Option<String> {
        self.left.map(|m| format!("{} left", super::when::length_said(m as u64 * 60)))
    }

    /// "Battery 62%", and "3 h 10 min left" on a line of its own. Pure.
    pub fn said(&self) -> String {
        let Some(p) = self.percent else { return "Battery".into() };
        let how = if self.charging { Some("Charging".into()) } else if self.on_ac { Some("Plugged in".into()) } else { self.left_said() };
        format!("Battery {p}%{}", how.map(|h| format!("\n{h}")).unwrap_or_default())
    }
}

pub fn battery() -> Option<Battery> {
    let mut s = SYSTEM_POWER_STATUS::default();
    unsafe { GetSystemPowerStatus(&mut s).ok()? };
    // 128: no system battery.
    if s.BatteryFlag & 128 != 0 {
        return None;
    }
    let (charging, on_ac) = (s.BatteryFlag & 8 != 0, s.ACLineStatus == 1);
    Some(Battery {
        percent: (s.BatteryLifePercent != 255).then_some(s.BatteryLifePercent),
        charging,
        on_ac,
        left: minutes_left(s.BatteryLifeTime, on_ac, charging),
    })
}

const PERSONALIZE: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");

/// Where it is kept, for who follows it.
pub const LOOK: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";

/// A switch of Windows' look; on when it was never set.
fn look(name: windows::core::PCWSTR) -> bool {
    let mut v: u32 = 1;
    let mut size = 4u32;
    unsafe {
        let _ = RegGetValueW(HKEY_CURRENT_USER, PERSONALIZE, name, RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as *mut _), Some(&mut size));
    }
    v != 0
}

pub fn dark_mode() -> bool {
    !look(w!("AppsUseLightTheme"))
}

/// Windows' "Transparency effects": without them it blurs nothing (nor while it saves energy).
pub fn transparency() -> bool {
    let mut s = SYSTEM_POWER_STATUS::default();
    let saving = unsafe { GetSystemPowerStatus(&mut s) }.is_ok() && s.SystemStatusFlag == 1;
    look(w!("EnableTransparency")) && !saving
}

/// Switches apps and the system between light and dark, then tells running programs (as Settings does).
pub fn set_dark_mode(dark: bool) {
    let light: u32 = if dark { 0 } else { 1 };
    unsafe {
        for name in [w!("AppsUseLightTheme"), w!("SystemUsesLightTheme")] {
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, PERSONALIZE, name, REG_DWORD.0, Some(&light as *const _ as *const _), 4);
        }
        let s = crate::util::wide("ImmersiveColorSet");
        let mut res = 0usize;
        let _ = SendMessageTimeoutW(HWND_BROADCAST, WM_SETTINGCHANGE, WPARAM(0), LPARAM(s.as_ptr() as isize), SMTO_ABORTIFHUNG, 200, Some(&mut res));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_left_is_said_only_while_it_is_known() {
        let on = |seconds, on_ac, charging| Battery { percent: Some(62), charging, on_ac, left: minutes_left(seconds, on_ac, charging) }.said();
        assert_eq!(on(11_400, false, false), "Battery 62%\n3 h 10 min left");
        assert_eq!(on(11_459, false, false), "Battery 62%\n3 h 10 min left", "whole minutes");
        assert_eq!([on(7200, false, false), on(2700, false, false), on(20, false, false)], ["Battery 62%\n2 h left", "Battery 62%\n45 min left", "Battery 62%\n1 min left"]);
        assert_eq!(on(26 * 3600 + 300, false, false), "Battery 62%\n26 h 5 min left");
        // Just unplugged: -1. And what no battery lasts.
        for s in [u32::MAX, 0, 100 * 3600, u32::MAX - 1] {
            assert_eq!(on(s, false, false), "Battery 62%", "{s}");
        }
        assert_eq!([on(11_400, true, true), on(11_400, true, false)], ["Battery 62%\nCharging", "Battery 62%\nPlugged in"]);
        assert_eq!(Battery { percent: None, charging: false, on_ac: false, left: Some(60) }.said(), "Battery");
    }
}
