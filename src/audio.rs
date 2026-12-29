//! Windows Core Audio: devices, their volume and mute, the default device, and per-app volume.

use std::ffi::c_void;

use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, S_OK};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{
    AudioSessionStateExpired, DEVICE_STATE_ACTIVE, EDataFlow, IAudioSessionControl2,
    IAudioSessionManager2, IMMDevice, IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator,
    eCapture, eCommunications, eConsole, eMultimedia, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    STGM_READ,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::core::{GUID, HRESULT, IUnknown, Interface, PCWSTR, PWSTR, Result};

pub struct Device {
    pub id: String,
    pub name: String,
    pub default: bool,
}

/// An app playing on the default output.
pub struct Session {
    pub name: String,
    control: ISimpleAudioVolume,
}

impl Session {
    pub fn volume(&self) -> f32 {
        // SAFETY: a live COM interface.
        unsafe { self.control.GetMasterVolume() }.unwrap_or(0.)
    }

    pub fn muted(&self) -> bool {
        // SAFETY: a live COM interface.
        unsafe { self.control.GetMute() }.is_ok_and(|m| m.as_bool())
    }

    pub fn set_volume(&self, level: f32) {
        // SAFETY: a live COM interface; a null context is allowed.
        let _ = unsafe {
            self.control
                .SetMasterVolume(level.clamp(0., 1.), std::ptr::null())
        };
    }

    pub fn set_muted(&self, muted: bool) {
        // SAFETY: as above.
        let _ = unsafe { self.control.SetMute(muted, std::ptr::null()) };
    }
}

fn enumerator() -> Result<IMMDeviceEnumerator> {
    // SAFETY: initializing twice is harmless; a different apartment already set up also works.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
    }
}

fn flow(input: bool) -> EDataFlow {
    if input { eCapture } else { eRender }
}

/// Takes ownership of a string COM allocated.
fn take_string(text: PWSTR) -> String {
    // SAFETY: a null-terminated string from COM, freed once.
    unsafe {
        let value = text.to_string().unwrap_or_default();
        CoTaskMemFree(Some(text.0 as *const c_void));
        value
    }
}

fn id_of(device: &IMMDevice) -> Result<String> {
    // SAFETY: a live COM interface.
    Ok(take_string(unsafe { device.GetId() }?))
}

fn friendly_name(device: &IMMDevice) -> Result<String> {
    // SAFETY: live COM interfaces.
    unsafe {
        let store = device.OpenPropertyStore(STGM_READ)?;
        Ok(store.GetValue(&PKEY_Device_FriendlyName)?.to_string())
    }
}

pub fn devices(input: bool) -> Result<Vec<Device>> {
    let enumerator = enumerator()?;
    // SAFETY: live COM interfaces; indices are below the reported count.
    unsafe {
        let default = enumerator
            .GetDefaultAudioEndpoint(flow(input), eMultimedia)
            .and_then(|d| id_of(&d))
            .ok();
        let all = enumerator.EnumAudioEndpoints(flow(input), DEVICE_STATE_ACTIVE)?;
        let mut list = Vec::new();
        for i in 0..all.GetCount()? {
            let device = all.Item(i)?;
            let id = id_of(&device)?;
            list.push(Device {
                name: friendly_name(&device).unwrap_or_else(|_| "未知设备".into()),
                default: default.as_ref() == Some(&id),
                id,
            });
        }
        Ok(list)
    }
}

/// Makes the device the default for every role, like the sound settings do.
pub fn set_default(id: &str) -> Result<()> {
    // The undocumented IPolicyConfig; SetDefaultEndpoint is the 11th method after IUnknown.
    const CLASS: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
    const IID: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);
    type SetDefaultEndpoint = unsafe extern "system" fn(*mut c_void, PCWSTR, i32) -> HRESULT;
    let id: Vec<u16> = id.encode_utf16().chain([0]).collect();
    enumerator()?; // COM is set up
    // SAFETY: the vtable layout is fixed since Windows 7; the pointer is released below.
    unsafe {
        let unknown: IUnknown = CoCreateInstance(&CLASS, None, CLSCTX_ALL)?;
        let mut raw = std::ptr::null_mut();
        unknown.query(&IID, &mut raw).ok()?;
        let policy = IUnknown::from_raw(raw);
        let vtable = *(policy.as_raw() as *const *const usize);
        let set: SetDefaultEndpoint = std::mem::transmute(*vtable.add(13));
        for role in [eConsole, eMultimedia, eCommunications] {
            set(policy.as_raw(), PCWSTR(id.as_ptr()), role.0).ok()?;
        }
    }
    Ok(())
}

/// The volume control of a device, or of the default one.
pub fn endpoint(id: Option<&str>, input: bool) -> Result<IAudioEndpointVolume> {
    let enumerator = enumerator()?;
    // SAFETY: live COM interfaces; the id is null-terminated for the call.
    unsafe {
        let device = match id {
            None => enumerator.GetDefaultAudioEndpoint(flow(input), eMultimedia)?,
            Some(id) => {
                let id: Vec<u16> = id.encode_utf16().chain([0]).collect();
                enumerator.GetDevice(PCWSTR(id.as_ptr()))?
            }
        };
        device.Activate(CLSCTX_ALL, None)
    }
}

pub fn volume(control: &IAudioEndpointVolume) -> f32 {
    // SAFETY: a live COM interface.
    unsafe { control.GetMasterVolumeLevelScalar() }.unwrap_or(0.)
}

pub fn muted(control: &IAudioEndpointVolume) -> bool {
    // SAFETY: a live COM interface.
    unsafe { control.GetMute() }.is_ok_and(|m| m.as_bool())
}

pub fn set_volume(control: &IAudioEndpointVolume, level: f32) {
    // SAFETY: a live COM interface; a null context is allowed.
    let _ = unsafe { control.SetMasterVolumeLevelScalar(level.clamp(0., 1.), std::ptr::null()) };
}

pub fn set_muted(control: &IAudioEndpointVolume, muted: bool) -> Result<()> {
    // SAFETY: as above.
    unsafe { control.SetMute(muted, std::ptr::null()) }
}

pub fn sessions() -> Result<Vec<Session>> {
    let enumerator = enumerator()?;
    let mut list = Vec::new();
    // SAFETY: live COM interfaces; indices are below the reported count.
    unsafe {
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia)?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None)?;
        let all = manager.GetSessionEnumerator()?;
        for i in 0..all.GetCount()? {
            let session: IAudioSessionControl2 = all.GetSession(i)?.cast()?;
            if session.GetState()? == AudioSessionStateExpired {
                continue;
            }
            let name = if session.IsSystemSoundsSession() == S_OK {
                "系统声音".to_string()
            } else {
                let display = session
                    .GetDisplayName()
                    .map(take_string)
                    .unwrap_or_default();
                match process_name(session.GetProcessId().unwrap_or(0), &display) {
                    Some(name) => name,
                    None => continue,
                }
            };
            list.push(Session {
                name,
                control: session.cast()?,
            });
        }
    }
    Ok(list)
}

/// The program's description, else the session's own name, else the file name; None once it has exited.
fn process_name(pid: u32, display: &str) -> Option<String> {
    let mut buffer = [0u16; 1024];
    let mut size = buffer.len() as u32;
    // SAFETY: the handle is closed below; the buffer holds `size` characters.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let found = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(process);
        found.ok()?;
    }
    let path = String::from_utf16_lossy(&buffer[..size as usize]);
    if let Some(description) = description(&path) {
        return Some(description);
    }
    if !display.trim().is_empty() && !display.starts_with('@') {
        return Some(display.to_string());
    }
    Some(
        std::path::Path::new(&path)
            .file_stem()?
            .to_string_lossy()
            .into_owned(),
    )
}

/// The FileDescription of an exe's version resource.
fn description(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // SAFETY: the block is as large as the system asked; returned pointers lie inside it.
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut block = vec![0u8; size as usize];
        let data = block.as_mut_ptr() as *mut c_void;
        GetFileVersionInfoW(PCWSTR(path.as_ptr()), None, size, data).ok()?;
        let query = |key: &str| -> Option<(*const u16, u32)> {
            let key: Vec<u16> = key.encode_utf16().chain([0]).collect();
            let (mut value, mut length) = (std::ptr::null_mut(), 0);
            VerQueryValueW(data, PCWSTR(key.as_ptr()), &mut value, &mut length)
                .as_bool()
                .then_some((value as *const u16, length))
        };
        let (translation, length) = query("\\VarFileInfo\\Translation")?;
        if length < 4 {
            return None;
        }
        let (language, page) = (*translation, *translation.add(1));
        let (text, length) = query(&format!(
            "\\StringFileInfo\\{language:04x}{page:04x}\\FileDescription"
        ))?;
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(text, length as usize));
        let text = text.trim_end_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_string())
    }
}

/// Switches to the next output device; None when there is only one.
pub fn next_output() -> Result<Option<String>> {
    let mut outputs = devices(false)?;
    if outputs.len() < 2 {
        return Ok(None);
    }
    let current = outputs.iter().position(|d| d.default);
    let next = current.map_or(0, |at| (at + 1) % outputs.len());
    let next = outputs.swap_remove(next);
    set_default(&next.id)?;
    Ok(Some(next.name))
}
