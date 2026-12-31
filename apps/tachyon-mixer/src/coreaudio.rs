#![allow(non_upper_case_globals, dead_code)]

use std::ffi::c_void;
use std::ptr;

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{msg_send, sel, ClassType};
use objc2_core_foundation::{CFDictionary, CFRetained, CFString};
use objc2_foundation::{NSArray, NSMutableArray, NSMutableDictionary, NSNumber, NSString};
use tachyon_policy::clamp_volume_scalar;

use crate::i18n::MixerMsg;

pub type OSStatus = i32;
pub type AudioObjectID = u32;
pub type AudioDeviceID = AudioObjectID;
pub type AudioDeviceIOProcID = *mut c_void;

pub const kAudioObjectUnknown: AudioObjectID = 0;
pub const kAudioObjectSystemObject: AudioObjectID = 1;

pub const fn fourcc(bytes: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*bytes)
}

pub const kAudioObjectPropertyScopeGlobal: u32 = fourcc(b"glob");
pub const kAudioObjectPropertyScopeOutput: u32 = fourcc(b"outp");
pub const kAudioObjectPropertyElementMain: u32 = 0;

pub const kAudioHardwarePropertyRunLoop: u32 = fourcc(b"rnlp");
pub const kAudioHardwarePropertyDefaultOutputDevice: u32 = fourcc(b"dOut");
pub const kAudioHardwarePropertyProcessObjectList: u32 = fourcc(b"prs#");
pub const kAudioHardwarePropertyTranslatePIDToProcessObject: u32 = fourcc(b"id2p");

pub const kAudioDevicePropertyDeviceUID: u32 = fourcc(b"uid ");
pub const kAudioObjectPropertyName: u32 = fourcc(b"lnam");
pub const kAudioHardwareServiceDeviceProperty_VirtualMainVolume: u32 = fourcc(b"vmvc");
pub const kAudioDevicePropertyVolumeScalar: u32 = fourcc(b"volm");
pub const kAudioDevicePropertyMute: u32 = fourcc(b"mute");

pub const kAudioProcessPropertyPID: u32 = fourcc(b"ppid");
pub const kAudioProcessPropertyBundleID: u32 = fourcc(b"pbid");
pub const kAudioProcessPropertyIsRunningOutput: u32 = fourcc(b"piro");

pub const CATapMutedWhenTapped: isize = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AudioObjectPropertyAddress {
    pub m_selector: u32,
    pub m_scope: u32,
    pub m_element: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct AudioBuffer {
    pub m_number_channels: u32,
    pub m_data_byte_size: u32,
    pub m_data: *mut c_void,
}

#[repr(C)]
pub struct AudioBufferList {
    pub m_number_buffers: u32,
    pub m_buffers: [AudioBuffer; 1],
}

#[repr(C)]
pub struct AudioTimeStamp {
    pub m_sample_time: f64,
    pub m_host_time: u64,
    pub m_rate_scalar: f64,
    pub m_word_clock_time: u64,
    pub m_smpte_time: [u8; 24],
    pub m_flags: u32,
    pub m_reserved: u32,
}

pub type AudioDeviceIOProc = unsafe extern "C" fn(
    in_device: AudioObjectID,
    in_now: *const AudioTimeStamp,
    in_input_data: *const AudioBufferList,
    in_input_time: *const AudioTimeStamp,
    out_output_data: *mut AudioBufferList,
    in_output_time: *const AudioTimeStamp,
    in_client_data: *mut c_void,
) -> OSStatus;

pub type AudioObjectPropertyListenerProc = unsafe extern "C" fn(
    in_object_id: AudioObjectID,
    in_number_addresses: u32,
    in_addresses: *const AudioObjectPropertyAddress,
    in_client_data: *mut c_void,
) -> OSStatus;

#[link(name = "CoreAudio", kind = "framework")]
unsafe extern "C" {
    pub fn AudioObjectHasProperty(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
    ) -> u8;

    pub fn AudioObjectIsPropertySettable(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        out_is_settable: *mut u8,
    ) -> OSStatus;

    pub fn AudioObjectGetPropertyDataSize(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        out_data_size: *mut u32,
    ) -> OSStatus;

    pub fn AudioObjectGetPropertyData(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        io_data_size: *mut u32,
        out_data: *mut c_void,
    ) -> OSStatus;

    pub fn AudioObjectSetPropertyData(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_qualifier_data_size: u32,
        in_qualifier_data: *const c_void,
        in_data_size: u32,
        in_data: *const c_void,
    ) -> OSStatus;

    pub fn AudioObjectAddPropertyListener(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_listener: AudioObjectPropertyListenerProc,
        in_client_data: *mut c_void,
    ) -> OSStatus;

    pub fn AudioObjectRemovePropertyListener(
        in_object_id: AudioObjectID,
        in_address: *const AudioObjectPropertyAddress,
        in_listener: AudioObjectPropertyListenerProc,
        in_client_data: *mut c_void,
    ) -> OSStatus;

    pub fn AudioHardwareCreateProcessTap(
        in_description: *const AnyObject,
        out_tap_id: *mut AudioObjectID,
    ) -> OSStatus;

    pub fn AudioHardwareDestroyProcessTap(in_tap_id: AudioObjectID) -> OSStatus;

    pub fn AudioHardwareCreateAggregateDevice(
        in_description: *const CFDictionary,
        out_device_id: *mut AudioDeviceID,
    ) -> OSStatus;

    pub fn AudioHardwareDestroyAggregateDevice(in_device_id: AudioDeviceID) -> OSStatus;

    pub fn AudioDeviceCreateIOProcID(
        in_device: AudioDeviceID,
        in_proc: AudioDeviceIOProc,
        in_client_data: *mut c_void,
        out_io_proc_id: *mut AudioDeviceIOProcID,
    ) -> OSStatus;

    pub fn AudioDeviceDestroyIOProcID(
        in_device: AudioDeviceID,
        in_io_proc_id: AudioDeviceIOProcID,
    ) -> OSStatus;

    pub fn AudioDeviceStart(
        in_device: AudioDeviceID,
        in_proc_id: AudioDeviceIOProcID,
    ) -> OSStatus;

    pub fn AudioDeviceStop(in_device: AudioDeviceID, in_proc_id: AudioDeviceIOProcID) -> OSStatus;
}

/// Configure CoreAudio to deliver property listener callbacks on its own internal HAL thread
/// rather than tying them to whichever CFRunLoop happened to be active during initialization.
pub fn enable_background_hal_runloop() {
    let addr = AudioObjectPropertyAddress {
        m_selector: kAudioHardwarePropertyRunLoop,
        m_scope: kAudioObjectPropertyScopeGlobal,
        m_element: kAudioObjectPropertyElementMain,
    };
    let run_loop: *const c_void = ptr::null();
    let size = std::mem::size_of::<*const c_void>() as u32;
    unsafe {
        let _ = AudioObjectSetPropertyData(
            kAudioObjectSystemObject,
            &addr,
            0,
            ptr::null(),
            size,
            &run_loop as *const _ as *const c_void,
        );
    }
}

pub fn default_output_device() -> Result<AudioDeviceID, OSStatus> {
    let addr = AudioObjectPropertyAddress {
        m_selector: kAudioHardwarePropertyDefaultOutputDevice,
        m_scope: kAudioObjectPropertyScopeGlobal,
        m_element: kAudioObjectPropertyElementMain,
    };
    let mut device_id: AudioDeviceID = kAudioObjectUnknown;
    let mut size = std::mem::size_of::<AudioDeviceID>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &addr,
            0,
            ptr::null(),
            &mut size,
            &mut device_id as *mut _ as *mut c_void,
        )
    };
    if status == 0 && device_id != kAudioObjectUnknown {
        Ok(device_id)
    } else {
        Err(status)
    }
}

pub fn get_cfstring_property(
    object_id: AudioObjectID,
    selector: u32,
) -> Result<String, OSStatus> {
    let addr = AudioObjectPropertyAddress {
        m_selector: selector,
        m_scope: kAudioObjectPropertyScopeGlobal,
        m_element: kAudioObjectPropertyElementMain,
    };
    let mut cf_str: *const CFString = ptr::null();
    let mut size = std::mem::size_of::<*const CFString>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object_id,
            &addr,
            0,
            ptr::null(),
            &mut size,
            &mut cf_str as *mut _ as *mut c_void,
        )
    };
    if status != 0 || cf_str.is_null() {
        return Err(status);
    }
    let retained = unsafe { CFRetained::from_raw(ptr::NonNull::new_unchecked(cf_str as *mut CFString)) };
    Ok(retained.to_string())
}

pub fn device_uid(device_id: AudioDeviceID) -> Result<String, OSStatus> {
    get_cfstring_property(device_id, kAudioDevicePropertyDeviceUID)
}

pub fn device_name(device_id: AudioDeviceID) -> String {
    get_cfstring_property(device_id, kAudioObjectPropertyName)
        .unwrap_or_else(|_| MixerMsg::DefaultOutput.t().to_string())
}

#[derive(Debug, Clone, Copy)]
pub struct MasterVolumeState {
    pub volume: f32,
    pub muted: bool,
    pub controllable: bool,
}

impl Default for MasterVolumeState {
    fn default() -> Self {
        Self {
            volume: 1.0,
            muted: false,
            controllable: false,
        }
    }
}

fn read_f32_prop(device_id: AudioDeviceID, selector: u32, element: u32) -> Option<f32> {
    let addr = AudioObjectPropertyAddress {
        m_selector: selector,
        m_scope: kAudioObjectPropertyScopeOutput,
        m_element: element,
    };
    if unsafe { AudioObjectHasProperty(device_id, &addr) } == 0 {
        return None;
    }
    let mut val: f32 = 0.0;
    let mut size = std::mem::size_of::<f32>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            device_id,
            &addr,
            0,
            ptr::null(),
            &mut size,
            &mut val as *mut _ as *mut c_void,
        )
    };
    if status == 0 && val.is_finite() {
        Some(clamp_volume_scalar(val as f64, 1.0) as f32)
    } else {
        None
    }
}

fn write_f32_prop(device_id: AudioDeviceID, selector: u32, element: u32, value: f32) -> bool {
    let addr = AudioObjectPropertyAddress {
        m_selector: selector,
        m_scope: kAudioObjectPropertyScopeOutput,
        m_element: element,
    };
    if unsafe { AudioObjectHasProperty(device_id, &addr) } == 0 {
        return false;
    }
    let mut settable: u8 = 0;
    let st_check = unsafe { AudioObjectIsPropertySettable(device_id, &addr, &mut settable) };
    if st_check != 0 || settable == 0 {
        return false;
    }
    let clamped = clamp_volume_scalar(value as f64, 1.0) as f32;
    let size = std::mem::size_of::<f32>() as u32;
    let status = unsafe {
        AudioObjectSetPropertyData(
            device_id,
            &addr,
            0,
            ptr::null(),
            size,
            &clamped as *const _ as *const c_void,
        )
    };
    status == 0
}

fn read_u32_prop(device_id: AudioDeviceID, selector: u32, element: u32) -> Option<u32> {
    let addr = AudioObjectPropertyAddress {
        m_selector: selector,
        m_scope: kAudioObjectPropertyScopeOutput,
        m_element: element,
    };
    if unsafe { AudioObjectHasProperty(device_id, &addr) } == 0 {
        return None;
    }
    let mut val: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            device_id,
            &addr,
            0,
            ptr::null(),
            &mut size,
            &mut val as *mut _ as *mut c_void,
        )
    };
    if status == 0 {
        Some(val)
    } else {
        None
    }
}

fn write_u32_prop(device_id: AudioDeviceID, selector: u32, element: u32, value: u32) -> bool {
    let addr = AudioObjectPropertyAddress {
        m_selector: selector,
        m_scope: kAudioObjectPropertyScopeOutput,
        m_element: element,
    };
    if unsafe { AudioObjectHasProperty(device_id, &addr) } == 0 {
        return false;
    }
    let mut settable: u8 = 0;
    let st_check = unsafe { AudioObjectIsPropertySettable(device_id, &addr, &mut settable) };
    if st_check != 0 || settable == 0 {
        return false;
    }
    let size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        AudioObjectSetPropertyData(
            device_id,
            &addr,
            0,
            ptr::null(),
            size,
            &value as *const _ as *const c_void,
        )
    };
    status == 0
}

fn is_prop_settable(device_id: AudioDeviceID, selector: u32, element: u32) -> bool {
    let addr = AudioObjectPropertyAddress {
        m_selector: selector,
        m_scope: kAudioObjectPropertyScopeOutput,
        m_element: element,
    };
    if unsafe { AudioObjectHasProperty(device_id, &addr) } == 0 {
        return false;
    }
    let mut settable: u8 = 0;
    unsafe { AudioObjectIsPropertySettable(device_id, &addr, &mut settable) == 0 && settable != 0 }
}

/// Read the system default output device's master volume (0.0..=1.0) and mute state.
/// Uses zero Process Taps (direct CoreAudio device property access).
pub fn get_default_master_volume() -> MasterVolumeState {
    let Ok(device_id) = default_output_device() else {
        return MasterVolumeState::default();
    };
    get_master_volume(device_id)
}

pub fn get_master_volume(device_id: AudioDeviceID) -> MasterVolumeState {
    let vol_opt = read_f32_prop(
        device_id,
        kAudioHardwareServiceDeviceProperty_VirtualMainVolume,
        kAudioObjectPropertyElementMain,
    )
    .or_else(|| {
        read_f32_prop(
            device_id,
            kAudioDevicePropertyVolumeScalar,
            kAudioObjectPropertyElementMain,
        )
    })
    .or_else(|| {
        let l = read_f32_prop(device_id, kAudioDevicePropertyVolumeScalar, 1);
        let r = read_f32_prop(device_id, kAudioDevicePropertyVolumeScalar, 2);
        match (l, r) {
            (Some(a), Some(b)) => Some((a + b) * 0.5),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    });

    let controllable = is_prop_settable(
        device_id,
        kAudioHardwareServiceDeviceProperty_VirtualMainVolume,
        kAudioObjectPropertyElementMain,
    ) || is_prop_settable(
        device_id,
        kAudioDevicePropertyVolumeScalar,
        kAudioObjectPropertyElementMain,
    ) || is_prop_settable(device_id, kAudioDevicePropertyVolumeScalar, 1);

    let muted = read_u32_prop(
        device_id,
        kAudioDevicePropertyMute,
        kAudioObjectPropertyElementMain,
    )
    .map(|v| v != 0)
    .or_else(|| {
        let l = read_u32_prop(device_id, kAudioDevicePropertyMute, 1)?;
        let r = read_u32_prop(device_id, kAudioDevicePropertyMute, 2).unwrap_or(l);
        Some(l != 0 && r != 0)
    })
    .unwrap_or(false);

    MasterVolumeState {
        volume: vol_opt.unwrap_or(1.0),
        muted,
        controllable,
    }
}

/// Set the system default output device's master volume (0.0..=1.0).
pub fn set_default_master_volume(volume: f32) -> bool {
    let Ok(device_id) = default_output_device() else {
        return false;
    };
    set_master_volume(device_id, volume)
}

pub fn set_master_volume(device_id: AudioDeviceID, volume: f32) -> bool {
    if write_f32_prop(
        device_id,
        kAudioHardwareServiceDeviceProperty_VirtualMainVolume,
        kAudioObjectPropertyElementMain,
        volume,
    ) {
        return true;
    }
    if write_f32_prop(
        device_id,
        kAudioDevicePropertyVolumeScalar,
        kAudioObjectPropertyElementMain,
        volume,
    ) {
        return true;
    }
    let ok1 = write_f32_prop(device_id, kAudioDevicePropertyVolumeScalar, 1, volume);
    let ok2 = write_f32_prop(device_id, kAudioDevicePropertyVolumeScalar, 2, volume);
    ok1 || ok2
}

/// Set the system default output device's mute state.
pub fn set_default_master_mute(muted: bool) -> bool {
    let Ok(device_id) = default_output_device() else {
        return false;
    };
    set_master_mute(device_id, muted)
}

pub fn set_master_mute(device_id: AudioDeviceID, muted: bool) -> bool {
    let val = if muted { 1u32 } else { 0u32 };
    if write_u32_prop(
        device_id,
        kAudioDevicePropertyMute,
        kAudioObjectPropertyElementMain,
        val,
    ) {
        return true;
    }
    let ok1 = write_u32_prop(device_id, kAudioDevicePropertyMute, 1, val);
    let ok2 = write_u32_prop(device_id, kAudioDevicePropertyMute, 2, val);
    ok1 || ok2
}

pub fn list_process_objects() -> Vec<AudioObjectID> {
    let addr = AudioObjectPropertyAddress {
        m_selector: kAudioHardwarePropertyProcessObjectList,
        m_scope: kAudioObjectPropertyScopeGlobal,
        m_element: kAudioObjectPropertyElementMain,
    };
    let mut size: u32 = 0;
    let status = unsafe {
        AudioObjectGetPropertyDataSize(kAudioObjectSystemObject, &addr, 0, ptr::null(), &mut size)
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let count = size as usize / std::mem::size_of::<AudioObjectID>();
    let mut list = vec![0u32; count];
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject,
            &addr,
            0,
            ptr::null(),
            &mut size,
            list.as_mut_ptr() as *mut c_void,
        )
    };
    if status == 0 {
        list
    } else {
        Vec::new()
    }
}

pub fn process_pid(object_id: AudioObjectID) -> Option<i32> {
    let addr = AudioObjectPropertyAddress {
        m_selector: kAudioProcessPropertyPID,
        m_scope: kAudioObjectPropertyScopeGlobal,
        m_element: kAudioObjectPropertyElementMain,
    };
    let mut pid: i32 = 0;
    let mut size = std::mem::size_of::<i32>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object_id,
            &addr,
            0,
            ptr::null(),
            &mut size,
            &mut pid as *mut _ as *mut c_void,
        )
    };
    if status == 0 && pid > 0 {
        Some(pid)
    } else {
        None
    }
}

pub fn process_bundle_id(object_id: AudioObjectID) -> Option<String> {
    get_cfstring_property(object_id, kAudioProcessPropertyBundleID)
        .ok()
        .filter(|s| !s.is_empty())
}

pub fn process_is_running_output(object_id: AudioObjectID) -> bool {
    let addr = AudioObjectPropertyAddress {
        m_selector: kAudioProcessPropertyIsRunningOutput,
        m_scope: kAudioObjectPropertyScopeGlobal,
        m_element: kAudioObjectPropertyElementMain,
    };
    let mut running: u32 = 0;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        AudioObjectGetPropertyData(
            object_id,
            &addr,
            0,
            ptr::null(),
            &mut size,
            &mut running as *mut _ as *mut c_void,
        )
    };
    status == 0 && running != 0
}

/// Create a Core Audio Process Tap for the given process AudioObjectIDs.
/// Returns `(tap_id, tap_uuid_string)`.
pub fn create_process_tap(
    name: &str,
    process_object_ids: &[AudioObjectID],
) -> Result<(AudioObjectID, String), String> {
    let cls = AnyClass::get(c"CATapDescription")
        .ok_or_else(|| "CATapDescription requires macOS 14.2 or later".to_string())?;

    let nums = NSMutableArray::<NSNumber>::new();
    for &oid in process_object_ids {
        let num = NSNumber::new_u32(oid);
        nums.addObject(&num);
    }
    let ns_array: &NSArray<NSNumber> = &nums;

    let desc: Retained<AnyObject> = unsafe {
        let alloc: *mut AnyObject = msg_send![cls, alloc];
        let obj: *mut AnyObject = msg_send![alloc, initStereoMixdownOfProcesses: ns_array];
        Retained::from_raw(obj).ok_or_else(|| "Failed to init CATapDescription".to_string())?
    };

    unsafe {
        let ns_name = NSString::from_str(name);
        let _: () = msg_send![&*desc, setName: &*ns_name];
        let _: () = msg_send![&*desc, setPrivate: Bool::YES];
        let _: () = msg_send![&*desc, setMuteBehavior: CATapMutedWhenTapped];

        // CRITICAL on macOS 26/27+: disable CoreAudio's bundle-ID auto-restore!
        // By default `isProcessRestoreEnabled` is YES, which causes coreaudiod to
        // match processes by `kAudioProcessPropertyBundleID`. Since Safari AND every
        // Safari Web App (e.g. YT Music) share `com.apple.WebKit.GPU`, leaving restore
        // enabled binds both apps to the same tap! TapEngine manages process lifecycle
        // strictly by exact AudioObjectID instead.
        let restore_sel = sel!(setProcessRestoreEnabled:);
        let has_restore: bool = msg_send![&*desc, respondsToSelector: restore_sel];
        if has_restore {
            let _: () = msg_send![&*desc, setProcessRestoreEnabled: Bool::NO];
        }
    }

    let uuid_str: String = unsafe {
        let uuid: *mut AnyObject = msg_send![&*desc, UUID];
        if uuid.is_null() {
            return Err("CATapDescription returned null UUID".to_string());
        }
        let s: Retained<NSString> = msg_send![uuid, UUIDString];
        s.to_string()
    };

    let mut tap_id: AudioObjectID = kAudioObjectUnknown;
    let status = unsafe { AudioHardwareCreateProcessTap(&*desc, &mut tap_id) };
    if status != 0 || tap_id == kAudioObjectUnknown {
        return Err(format!("AudioHardwareCreateProcessTap failed: OSStatus {status}"));
    }

    Ok((tap_id, uuid_str))
}

/// Create a private Aggregate Device combining the Process Tap (input) and output device (output).
pub fn create_tap_aggregate_device(
    name: &str,
    uid: &str,
    output_device_uid: &str,
    tap_uuid: &str,
) -> Result<AudioDeviceID, String> {
    unsafe {
        let dict = NSMutableDictionary::<NSString, AnyObject>::new();

        let set_str = |d: &NSMutableDictionary<NSString, AnyObject>, k: &str, v: &str| {
            let key = NSString::from_str(k);
            let val = NSString::from_str(v);
            let _: () = msg_send![d, setObject: &*val, forKey: &*key];
        };
        let set_bool = |d: &NSMutableDictionary<NSString, AnyObject>, k: &str, v: bool| {
            let key = NSString::from_str(k);
            let val = NSNumber::new_bool(v);
            let _: () = msg_send![d, setObject: &*val, forKey: &*key];
        };

        set_str(&dict, "name", name);
        set_str(&dict, "uid", uid);
        set_bool(&dict, "private", true);
        set_bool(&dict, "stacked", false);
        set_bool(&dict, "tapautostart", true);
        set_str(&dict, "master", output_device_uid);
        set_str(&dict, "clock", output_device_uid);

        // subdevices: [{ "uid": output_device_uid }]
        let sub_dev = NSMutableDictionary::<NSString, AnyObject>::new();
        set_str(&sub_dev, "uid", output_device_uid);
        let sub_devs = NSMutableArray::<AnyObject>::new();
        let _: () = msg_send![&sub_devs, addObject: &*sub_dev];
        let sub_key = NSString::from_str("subdevices");
        let _: () = msg_send![&dict, setObject: &*sub_devs, forKey: &*sub_key];

        // taps: [{ "uid": tap_uuid, "drift": true }]
        let sub_tap = NSMutableDictionary::<NSString, AnyObject>::new();
        set_str(&sub_tap, "uid", tap_uuid);
        set_bool(&sub_tap, "drift", true);
        let taps = NSMutableArray::<AnyObject>::new();
        let _: () = msg_send![&taps, addObject: &*sub_tap];
        let tap_key = NSString::from_str("taps");
        let _: () = msg_send![&dict, setObject: &*taps, forKey: &*tap_key];

        // Toll-free bridged NSDictionary -> CFDictionaryRef
        let cf_dict_ptr = Retained::as_ptr(&dict) as *const CFDictionary;
        let mut agg_id: AudioDeviceID = kAudioObjectUnknown;
        let status = AudioHardwareCreateAggregateDevice(cf_dict_ptr, &mut agg_id);
        if status != 0 || agg_id == kAudioObjectUnknown {
            return Err(format!(
                "AudioHardwareCreateAggregateDevice failed: OSStatus {status}"
            ));
        }
        Ok(agg_id)
    }
}

/// Helper to safely read an AudioBufferList as a Vec of (channels, &[f32]).
/// Only allocates nothing if caller uses a fixed stack buffer; here we use a small stack array (max 16 buffers).
pub const MAX_AUDIO_BUFFERS: usize = 16;

pub unsafe fn extract_input_buffers(
    list: *const AudioBufferList,
    storage: &mut [(usize, &[f32]); MAX_AUDIO_BUFFERS],
) -> usize {
    if list.is_null() {
        return 0;
    }
    let count = unsafe { (*list).m_number_buffers as usize }.min(MAX_AUDIO_BUFFERS);
    let base = unsafe { (*list).m_buffers.as_ptr() };
    let mut written = 0;
    for i in 0..count {
        let buf = unsafe { *base.add(i) };
        if buf.m_data.is_null() || buf.m_data_byte_size == 0 {
            continue;
        }
        let samples = buf.m_data_byte_size as usize / std::mem::size_of::<f32>();
        let slice = unsafe { std::slice::from_raw_parts(buf.m_data as *const f32, samples) };
        storage[written] = (buf.m_number_channels.max(1) as usize, slice);
        written += 1;
    }
    written
}

pub unsafe fn extract_output_buffers(
    list: *mut AudioBufferList,
    storage: &mut [(usize, &mut [f32]); MAX_AUDIO_BUFFERS],
) -> usize {
    if list.is_null() {
        return 0;
    }
    let count = unsafe { (*list).m_number_buffers as usize }.min(MAX_AUDIO_BUFFERS);
    let base = unsafe { (*list).m_buffers.as_mut_ptr() };
    let mut written = 0;
    for i in 0..count {
        let buf = unsafe { *base.add(i) };
        if buf.m_data.is_null() || buf.m_data_byte_size == 0 {
            continue;
        }
        let samples = buf.m_data_byte_size as usize / std::mem::size_of::<f32>();
        let slice = unsafe { std::slice::from_raw_parts_mut(buf.m_data as *mut f32, samples) };
        storage[written] = (buf.m_number_channels.max(1) as usize, slice);
        written += 1;
    }
    written
}

// Keep unused import clean if ClassType is not directly needed
#[allow(dead_code)]
fn _assert_class_type<T: ClassType>() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_default_master_volume_state_cleanly() {
        let state = get_default_master_volume();
        assert!((0.0..=1.0).contains(&state.volume));
        eprintln!(
            "default master volume={:.3}, muted={}, controllable={}",
            state.volume, state.muted, state.controllable
        );
    }
}
