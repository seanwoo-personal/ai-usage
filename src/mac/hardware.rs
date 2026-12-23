//! The kernel and IOKit return owned Mach ports or Core Foundation references.
//! Release them here, before passing the resulting plain data to the UI.
use super::{clean, level, mean, number, rounded, string};
use objc2::{class, msg_send, runtime::AnyObject};
use objc2_foundation::{NSNumber, NSString};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::{c_char, c_void, CStr},
    ptr::{null, null_mut},
    time::Instant,
};

type Ref = *const c_void;
#[link(name = "IOKit", kind = "framework")]
extern "C" {
    fn IOServiceMatching(class: *const c_char) -> Ref;
    fn IOServiceGetMatchingServices(port: u32, matching: Ref, iter: *mut u32) -> i32;
    fn IORegistryEntryFromPath(port: u32, path: *const c_char) -> u32;
    fn IORegistryEntryGetChildIterator(service: u32, plane: *const c_char, iter: *mut u32) -> i32;
    fn IORegistryEntryGetParentEntry(service: u32, plane: *const c_char, parent: *mut u32) -> i32;
    fn IOIteratorNext(iter: u32) -> u32;
    fn IOObjectRelease(obj: u32) -> i32;
    fn IORegistryEntryCreateCFProperty(obj: u32, key: &NSString, alloc: Ref, opts: u32) -> Ref;
    fn IOServiceOpen(service: u32, task: u32, kind: u32, conn: *mut u32) -> i32;
    fn IOServiceClose(conn: u32) -> i32;
    fn IOConnectCallStructMethod(
        conn: u32,
        sel: u32,
        input: *const u8,
        len: usize,
        output: *mut u8,
        size: *mut usize,
    ) -> i32;
    fn IOCreatePlugInInterfaceForService(
        s: u32,
        user: Ref,
        interface: Ref,
        plugin: *mut Table,
        score: *mut i32,
    ) -> i32;
    fn IODestroyPlugInInterface(plugin: Table) -> i32;
    fn IOPSCopyPowerSourcesInfo() -> Ref;
    fn IOPSCopyPowerSourcesList(info: Ref) -> Ref;
    fn IOPSGetPowerSourceDescription(info: Ref, item: Ref) -> Ref;
}
#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRelease(value: Ref);
    fn CFGetTypeID(value: Ref) -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFBooleanGetValue(value: Ref) -> u8;
    fn CFStringGetTypeID() -> usize;
    fn CFDataGetTypeID() -> usize;
    fn CFDataGetLength(value: Ref) -> isize;
    fn CFDataGetBytePtr(value: Ref) -> *const u8;
    fn CFArrayGetCount(value: Ref) -> isize;
    fn CFArrayGetValueAtIndex(value: Ref, index: isize) -> Ref;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFDictionaryGetValue(dict: Ref, key: &NSString) -> Ref;
    fn CFUUIDCreateFromUUIDBytes(alloc: Ref, id: Uuid) -> Ref;
}
#[link(name = "SystemConfiguration", kind = "framework")]
extern "C" {
    fn SCDynamicStoreCopyComputerName(store: Ref, encoding: Ref) -> Ref;
    fn SCDynamicStoreCopyValue(store: Ref, key: &NSString) -> Ref;
    fn SCNetworkInterfaceCopyAll() -> Ref;
    fn SCNetworkInterfaceGetBSDName(i: Ref) -> Ref;
    fn SCNetworkInterfaceGetInterfaceType(i: Ref) -> Ref;
    fn SCNetworkInterfaceGetLocalizedDisplayName(i: Ref) -> Ref;
}
#[link(name = "CoreWLAN", kind = "framework")]
extern "C" {}

// CF 'Create' and 'Copy' calls transfer a +1 reference. 'Get' calls borrow it.
struct Owned(Ref);
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) }
        }
    }
}
impl Owned {
    fn items(&self) -> impl Iterator<Item = Ref> + '_ {
        let n = if self.0.is_null() {
            0
        } else {
            unsafe { CFArrayGetCount(self.0) }
        };
        (0..n).map(|i| unsafe { CFArrayGetValueAtIndex(self.0, i) })
    }
}
fn get(dict: Ref, key: &str) -> Ref {
    unsafe {
        if !dict.is_null() && CFGetTypeID(dict) == CFDictionaryGetTypeID() {
            CFDictionaryGetValue(dict, &NSString::from_str(key))
        } else {
            null()
        }
    }
}
fn text(p: Ref) -> Option<String> {
    unsafe {
        (!p.is_null() && CFGetTypeID(p) == CFStringGetTypeID())
            .then(|| clean(&(*p.cast::<NSString>()).to_string()))
    }
}
fn num(p: Ref) -> Option<i64> {
    unsafe {
        if p.is_null() {
            return None;
        }
        let t = CFGetTypeID(p);
        if t == CFNumberGetTypeID() {
            Some((*p.cast::<NSNumber>()).longLongValue())
        } else if t == CFBooleanGetTypeID() {
            Some(CFBooleanGetValue(p) as i64)
        } else {
            None
        }
    }
}
pub(super) fn computer_name() -> Option<String> {
    text(Owned(unsafe { SCDynamicStoreCopyComputerName(null(), null()) }).0)
}

struct Port(u32);
impl Drop for Port {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                IOObjectRelease(self.0);
            }
        }
    }
}
impl Port {
    fn prop(&self, key: &str) -> Owned {
        Owned(unsafe {
            IORegistryEntryCreateCFProperty(self.0, &NSString::from_str(key), null(), 0)
        })
    }
    fn entries(self) -> impl Iterator<Item = Port> {
        std::iter::from_fn(move || {
            // Capture the owner, not just the integer field, until iteration ends.
            let it = &self;
            if it.0 == 0 {
                return None;
            }
            let s = unsafe { IOIteratorNext(it.0) };
            (s != 0).then_some(Port(s))
        })
    }
}
fn services(class: &CStr) -> impl Iterator<Item = Port> {
    let mut it = 0;
    unsafe {
        IOServiceGetMatchingServices(0, IOServiceMatching(class.as_ptr()), &mut it);
    }
    Port(it).entries()
}

pub(super) fn disk_io() -> Option<[u64; 2]> {
    let mut total = None;
    for device in services(c"IOBlockStorageDriver") {
        let stats = device.prop("Statistics");
        if let (Some(r), Some(w)) = (
            num(get(stats.0, "Bytes (Read)")),
            num(get(stats.0, "Bytes (Write)")),
        ) {
            let v = total.get_or_insert([0, 0]);
            v[0] += r as u64;
            v[1] += w as u64;
        }
    }
    total
}

pub(super) fn layout(count: usize) -> Option<(Vec<String>, Vec<String>)> {
    if count == 0 {
        return None;
    }
    let levels = (0..number("hw.nperflevels")?.min(8))
        .filter_map(|i| {
            Some((
                string(&format!("hw.perflevel{i}.name"))?.to_lowercase(),
                number(&format!("hw.perflevel{i}.logicalcpu"))? as usize,
            ))
        })
        .collect::<Vec<_>>();
    let mut letters = vec![0; count];
    unsafe {
        let cpus = Port(IORegistryEntryFromPath(0, c"IODeviceTree:/cpus".as_ptr()));
        let mut it = 0;
        if cpus.0 == 0
            || IORegistryEntryGetChildIterator(cpus.0, c"IODeviceTree".as_ptr(), &mut it) != 0
        {
            return None;
        }
        for cpu in Port(it).entries() {
            let Some(id) = num(cpu.prop("logical-cpu-id").0) else {
                continue;
            };
            let data = cpu.prop("cluster-type");
            if !data.0.is_null()
                && CFGetTypeID(data.0) == CFDataGetTypeID()
                && CFDataGetLength(data.0) > 0
            {
                *letters.get_mut(id as usize)? = *CFDataGetBytePtr(data.0);
            }
        }
    }
    Some((
        kinds(&letters, &levels)?,
        levels.into_iter().map(|(name, _)| name).collect(),
    ))
}

fn kinds(letters: &[u8], levels: &[(String, usize)]) -> Option<Vec<String>> {
    if letters.contains(&0) || levels.is_empty() {
        return None;
    }
    let mut counts = HashMap::new();
    for c in letters {
        *counts.entry(*c).or_insert(0) += 1;
    }
    if counts.len() != levels.len() {
        return None;
    }
    let mut mapping = HashMap::new();
    for (&letter, &n) in &counts {
        let mut matches = levels.iter().filter(|l| l.1 == n);
        let mut l = matches.next()?;
        if matches.next().is_some() {
            if !counts.keys().all(|c| matches!(c, b'P' | b'E')) {
                return None;
            }
            l = if letter == b'P' {
                levels.first()?
            } else {
                levels.last()?
            };
        }
        mapping.insert(letter, l.0.clone());
    }
    if mapping
        .values()
        .collect::<std::collections::HashSet<_>>()
        .len()
        != levels.len()
    {
        return None;
    }
    letters.iter().map(|l| mapping.get(l).cloned()).collect()
}

fn gpu() -> Option<Value> {
    let gpu = services(c"IOAccelerator").next()?;
    let stats = gpu.prop("PerformanceStatistics");
    if stats.0.is_null() {
        return None;
    }
    let pct = |k| num(get(stats.0, k)).filter(|v| (0..=100).contains(v));
    let utilization = pct("Device Utilization %");
    Some(
        json!({"model":text(gpu.prop("model").0),"cores":num(gpu.prop("gpu-core-count").0),
        "utilization_percent":utilization,"renderer_percent":pct("Renderer Utilization %"),"tiler_percent":pct("Tiler Utilization %"),
        "memory_in_use_bytes":num(get(stats.0,"In use system memory")),"level":level(utilization.map(|x|x as f64),70.,90.)}),
    )
}

fn temperature(c: f64) -> bool {
    c > 5. && c < 130.
}
fn temperatures() -> Option<Vec<(String, f64)>> {
    // Resolve the private HID temperature API at runtime. Older systems can lack these symbols.
    macro_rules! symbol {
        ($name:literal,$fn:ty) => {{
            let p = libc::dlsym(libc::RTLD_DEFAULT, concat!($name, "\0").as_ptr().cast());
            if p.is_null() {
                return None;
            }
            std::mem::transmute::<*mut c_void, $fn>(p)
        }};
    }
    unsafe {
        let create = symbol!(
            "IOHIDEventSystemClientCreate",
            unsafe extern "C" fn(Ref) -> Ref
        );
        let set = symbol!(
            "IOHIDEventSystemClientSetMatching",
            unsafe extern "C" fn(Ref, Ref) -> i32
        );
        let list = symbol!(
            "IOHIDEventSystemClientCopyServices",
            unsafe extern "C" fn(Ref) -> Ref
        );
        let prop = symbol!(
            "IOHIDServiceClientCopyProperty",
            unsafe extern "C" fn(Ref, &NSString) -> Ref
        );
        let event = symbol!(
            "IOHIDServiceClientCopyEvent",
            unsafe extern "C" fn(Ref, i64, i32, i64) -> Ref
        );
        let value = symbol!(
            "IOHIDEventGetFloatValue",
            unsafe extern "C" fn(Ref, i32) -> f64
        );
        let client = Owned(create(null()));
        if client.0.is_null() {
            return None;
        }
        let opts = objc2_foundation::NSDictionary::from_slices(
            &[
                &*NSString::from_str("PrimaryUsagePage"),
                &*NSString::from_str("PrimaryUsage"),
            ],
            &[&*NSNumber::new_i32(0xff00), &*NSNumber::new_i32(5)],
        );
        set(
            client.0,
            (&*opts as *const objc2_foundation::NSDictionary<NSString, NSNumber>).cast(),
        );
        let services = Owned(list(client.0));
        let mut temps = vec![];
        for s in services.items().take(200) {
            let name = Owned(prop(s, &NSString::from_str("Product")));
            let e = Owned(event(s, 15, 0, 0));
            if e.0.is_null() {
                continue;
            }
            let c = value(e.0, 15 << 16);
            if let Some(name) = text(name.0).filter(|_| temperature(c)) {
                temps.push((name, rounded(c)));
            }
        }
        temps.sort_by(|a, b| a.0.cmp(&b.0));
        Some(temps)
    }
}

// AppleSMC's 80-byte read request. The ABI includes padding before the command and data.
struct Smc(u32);
impl Drop for Smc {
    fn drop(&mut self) {
        unsafe {
            IOServiceClose(self.0);
        }
    }
}
impl Smc {
    fn open() -> Option<Self> {
        let service = services(c"AppleSMC").next()?;
        let mut conn = 0;
        if unsafe { IOServiceOpen(service.0, super::mach_task_self_, 0, &mut conn) } == 0 {
            Some(Self(conn))
        } else {
            None
        }
    }
    fn value(&self, key: &str) -> Option<f64> {
        let code = u32::from_be_bytes(key.as_bytes().try_into().ok()?);
        let read = |command, size: u32| {
            let mut input = [0; 80];
            input[..4].copy_from_slice(&code.to_ne_bytes());
            input[28..32].copy_from_slice(&size.to_ne_bytes());
            input[42] = command;
            let mut output = [0; 80];
            let mut len = output.len();
            let rc = unsafe {
                IOConnectCallStructMethod(
                    self.0,
                    2,
                    input.as_ptr(),
                    input.len(),
                    output.as_mut_ptr(),
                    &mut len,
                )
            };
            (rc == 0 && len == 80 && output[40] == 0).then_some(output)
        };
        let info = read(9, 0)?;
        let size = u32::from_ne_bytes(info[28..32].try_into().ok()?);
        if !(1..=32).contains(&size) {
            return None;
        }
        let ty = u32::from_ne_bytes(info[32..36].try_into().ok()?).to_be_bytes();
        let data = read(5, size)?;
        smc_value(&ty, &data[48..48 + size as usize])
    }
}
fn smc_value(ty: &[u8], bytes: &[u8]) -> Option<f64> {
    let x = match ty {
        b"flt " => f32::from_le_bytes(bytes.try_into().ok()?) as f64,
        b"fpe2" => u16::from_be_bytes(bytes.try_into().ok()?) as f64 / 4.,
        b"ui16" => u16::from_be_bytes(bytes.try_into().ok()?) as f64,
        b"ui8 " if bytes.len() == 1 => bytes[0] as f64,
        _ => return None,
    };
    x.is_finite().then_some(x)
}
fn sensors() -> Option<Value> {
    let mut fans = vec![];
    let mut watts = None;
    if let Some(smc) = Smc::open() {
        for i in 0..(smc.value("FNum").unwrap_or(0.) as usize).min(8) {
            let fan = |suffix| smc.value(&format!("F{i}{suffix}")).map(f64::round);
            if let Some(rpm) = fan("Ac").filter(|v| (0.0..20000.).contains(v)) {
                fans.push(json!({"index":i,"rpm":rpm,"min_rpm":fan("Mn"),"max_rpm":fan("Mx")}));
            }
        }
        watts = smc
            .value("PSTR")
            .filter(|w| (0.0..2000.).contains(w))
            .map(rounded);
    }
    let temps = temperatures().unwrap_or_default();
    if temps.is_empty() && watts.is_none() && fans.is_empty() {
        return None;
    }
    let mut cpu = vec![];
    let mut ssd = None::<f64>;
    let mut battery = None;
    let mut all = vec![];
    for (name, c) in temps {
        let n = name.to_lowercase();
        if n.contains("tdie") {
            cpu.push(c);
        }
        if n.starts_with("nand") {
            ssd = Some(c.max(ssd.unwrap_or_default()));
        }
        if n.contains("battery") {
            battery.get_or_insert(c);
        }
        all.push(json!({"name":name,"celsius":c}));
    }
    let max = cpu.iter().copied().reduce(f64::max);
    Some(json!({
        "temperatures":all, "fans":fans, "system_power_watts":watts,
        "cpu_max_c":max, "cpu_average_c":mean(&cpu).map(rounded),
        "ssd_c":ssd, "battery_c":battery, "level":level(max,85.,95.)
    }))
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Uuid([u8; 16]);
type Table = *mut *const Ref;

fn drives() -> Vec<Value> {
    const CLIENT: Uuid = Uuid(0xaa0fa6f9c2d6457fb10b59a13253292fu128.to_be_bytes());
    const PLUGIN: Uuid = Uuid(0xc244e858109c11d491d40050e4c6426fu128.to_be_bytes());
    const SMART: Uuid = Uuid(0xccd1db19fd9a4dafbf9512454b230ab6u128.to_be_bytes());
    // IONVMeSMARTInterface: reserved, QueryInterface, AddRef, Release, version/revision, SMARTReadData.
    type Query = unsafe extern "C" fn(Table, Uuid, *mut Table) -> i32;
    type Read = unsafe extern "C" fn(Table, *mut u8) -> i32;
    type Release = unsafe extern "C" fn(Table) -> u32;
    let mut results = vec![];
    unsafe {
        let client = Owned(CFUUIDCreateFromUUIDBytes(null(), CLIENT));
        let plugin = Owned(CFUUIDCreateFromUUIDBytes(null(), PLUGIN));
        for s in services(c"IONVMeBlockStorageDevice").take(8) {
            if num(s.prop("NVMe SMART Capable").0) != Some(1) {
                continue;
            }
            let mut parent = 0;
            let model =
                if IORegistryEntryGetParentEntry(s.0, c"IOService".as_ptr(), &mut parent) == 0 {
                    text(Port(parent).prop("Model Number").0)
                } else {
                    None
                };
            let mut p: Table = null_mut();
            if IOCreatePlugInInterfaceForService(s.0, client.0, plugin.0, &mut p, &mut 0) != 0
                || p.is_null()
            {
                continue;
            }
            if !(*p).is_null() {
                let query: Query = std::mem::transmute(*(*p).add(1));
                let mut smart: Table = null_mut();
                if query(p, SMART, &mut smart) == 0 && !smart.is_null() && !(*smart).is_null() {
                    let read: Read = std::mem::transmute(*(*smart).add(5));
                    let release: Release = std::mem::transmute(*(*smart).add(3));
                    let mut page = [0; 512];
                    if read(smart, page.as_mut_ptr()) == 0 {
                        results.push(health(&page, model));
                    }
                    release(smart);
                }
            }
            IODestroyPlugInInterface(p);
        }
    }
    results
}

fn health(page: &[u8; 512], model: Option<String>) -> Value {
    let counter = |i: usize| {
        u64::try_from(u128::from_le_bytes(page[i..i + 16].try_into().unwrap())).unwrap_or(u64::MAX)
    };
    let kelvin = u16::from_le_bytes([page[1], page[2]]) as i32;
    let (warning, spare, threshold, used) = (page[0], page[3], page[4], page[5]);
    let level = if warning != 0 || spare < threshold || used >= 100 {
        "critical"
    } else if used >= 80 || counter(160) > 0 {
        "warning"
    } else {
        "normal"
    };
    json!({
        "level":level, "model":model, "temperature_c":(201..400).contains(&kelvin).then_some(kelvin-273),
        "percentage_used":used, "available_spare_percent":(spare<=100).then_some(spare),
        "available_spare_threshold_percent":(threshold<=100).then_some(threshold),
        "critical_warning":warning, "power_cycles":counter(112), "power_on_hours":counter(128),
        "unsafe_shutdowns":counter(144), "media_errors":counter(160),
        "data_read_bytes":counter(32).saturating_mul(512000),
        "data_written_bytes":counter(48).saturating_mul(512000)
    })
}

fn battery() -> Option<Value> {
    let info = Owned(unsafe { IOPSCopyPowerSourcesInfo() });
    if info.0.is_null() {
        return None;
    }
    let list = Owned(unsafe { IOPSCopyPowerSourcesList(info.0) });
    for item in list.items() {
        let d = unsafe { IOPSGetPowerSourceDescription(info.0, item) };
        let n = |k| num(get(d, k));
        if text(get(d, "Type")).as_deref() != Some("InternalBattery") || n("Is Present") == Some(0)
        {
            continue;
        }
        let charging = n("Is Charging") == Some(1);
        let minutes = n(if charging {
            "Time to Full Charge"
        } else {
            "Time to Empty"
        })
        .filter(|v| (1..6000).contains(v));
        let percent = n("Current Capacity")
            .zip(n("Max Capacity"))
            .filter(|(_, m)| *m > 0)
            .map(|(c, m)| (100. * c as f64 / m as f64).round() as u64);
        let mut b = json!({
            "percent":percent, "minutes_remaining":minutes, "charging":charging,
            "plugged_in":text(get(d,"Power Source State")).as_deref()==Some("AC Power")
        });
        if let Some(s) = services(c"AppleSmartBattery").next() {
            let prop = |k| num(s.prop(k).0);
            b["cycle_count"] = json!(prop("CycleCount"));
            b["temperature_c"] = json!(prop("Temperature")
                .map(|t| t as f64 / 100.)
                .filter(|c| temperature(*c)));
            if let (Some(m), Some(d)) = (
                prop("AppleRawMaxCapacity").or_else(|| prop("NominalChargeCapacity")),
                prop("DesignCapacity"),
            ) {
                if m > 0 && d > 0 && m < d.saturating_mul(2) {
                    b["health_percent"] = (100. * m as f64 / d as f64).min(100.).into();
                }
            }
        }
        return Some(b);
    }
    None
}

fn volumes() -> Vec<Value> {
    use objc2_foundation::*;
    unsafe {
        let keys = NSArray::from_slice(&[
            NSURLVolumeNameKey,
            NSURLVolumeTotalCapacityKey,
            NSURLVolumeAvailableCapacityForImportantUsageKey,
            NSURLVolumeAvailableCapacityKey,
            NSURLVolumeIsInternalKey,
            NSURLVolumeIsRemovableKey,
            NSURLVolumeIsBrowsableKey,
            NSURLVolumeLocalizedFormatDescriptionKey,
        ]);
        let urls = NSFileManager::defaultManager()
            .mountedVolumeURLsIncludingResourceValuesForKeys_options(
                None,
                NSVolumeEnumerationOptions::SkipHiddenVolumes,
            );
        let mut out = vec![];
        let root = NSURL::fileURLWithPath(&NSString::from_str("/"));
        let others = urls
            .iter()
            .flat_map(|a| a.iter())
            .filter(|url| url.path().is_some_and(|p| p.to_string() != "/"));
        for (i, url) in std::iter::once(root).chain(others).take(32).enumerate() {
            let Ok(d) = url.resourceValuesForKeys_error(&keys) else {
                continue;
            };
            let n = |k: &NSString| {
                d.objectForKey(k)?
                    .downcast_ref::<NSNumber>()
                    .map(|v| v.longLongValue())
            };
            let s = |k: &NSString| {
                d.objectForKey(k)?
                    .downcast_ref::<NSString>()
                    .map(|v| clean(&v.to_string()))
            };
            if i > 0 && n(NSURLVolumeIsBrowsableKey) == Some(0) {
                continue;
            }
            let Some(total) = n(NSURLVolumeTotalCapacityKey).filter(|x| *x > 0) else {
                continue;
            };
            let free = if i == 0 {
                n(NSURLVolumeAvailableCapacityForImportantUsageKey)
            } else {
                None
            }
            .or_else(|| n(NSURLVolumeAvailableCapacityKey));
            let Some(free) = free.filter(|x| *x >= 0) else {
                continue;
            };
            let used =
                (free <= total).then(|| rounded(100. * (total - free) as f64 / total as f64));
            let name = s(NSURLVolumeNameKey).unwrap_or_else(|| {
                url.lastPathComponent()
                    .map_or_else(String::new, |s| clean(&s.to_string()))
            });
            out.push(json!({
                "name":name,"total_bytes":total,"free_bytes":free,"used_percent":used,
                "file_system":s(NSURLVolumeLocalizedFormatDescriptionKey),
                "is_internal":n(NSURLVolumeIsInternalKey).map(|x|x!=0),
                "is_removable":n(NSURLVolumeIsRemovableKey).map(|x|x!=0),
                "is_startup":i==0
            }));
        }
        out
    }
}

fn wifi() -> Option<Value> {
    unsafe {
        let client: *mut AnyObject = msg_send![class!(CWWiFiClient), sharedWiFiClient];
        if client.is_null() {
            return None;
        }
        let iface: *mut AnyObject = msg_send![client, interface];
        if iface.is_null() {
            return None;
        }
        let power: bool = msg_send![iface, powerOn];
        if !power {
            return None;
        }
        let name: *const NSString = msg_send![iface, interfaceName];
        let rssi: isize = msg_send![iface, rssiValue];
        let noise: isize = msg_send![iface, noiseMeasurement];
        let tx: f64 = msg_send![iface, transmitRate];
        let channel: *mut AnyObject = msg_send![iface, wlanChannel];
        let (number, band) = if channel.is_null() {
            (None, None)
        } else {
            let n: usize = msg_send![channel, channelNumber];
            let b: isize = msg_send![channel, channelBand];
            (
                Some(n),
                match b {
                    1 => Some(2.4),
                    2 => Some(5.),
                    3 => Some(6.),
                    _ => None,
                },
            )
        };
        Some(
            json!({"interface":text(name.cast())?,"rssi_dbm":(rssi!=0).then_some(rssi),"noise_dbm":(noise!=0).then_some(noise),
             "channel":number,"band_ghz":band,"transmit_rate_mbps":(tx>0.).then(||tx.round())}),
        )
    }
}

fn connections() -> Value {
    let mut addresses = HashMap::new();
    let mut primary = None;
    let mut result = vec![];
    unsafe {
        let mut first = null_mut();
        if libc::getifaddrs(&mut first) == 0 {
            let mut p = first;
            while let Some(a) = p.as_ref() {
                p = a.ifa_next;
                let flags = libc::IFF_UP | libc::IFF_RUNNING;
                if a.ifa_flags as i32 & flags != flags
                    || a.ifa_addr.is_null()
                    || (*a.ifa_addr).sa_family as i32 != libc::AF_INET
                {
                    continue;
                }
                let ip = std::net::Ipv4Addr::from(
                    (*a.ifa_addr.cast::<libc::sockaddr_in>())
                        .sin_addr
                        .s_addr
                        .to_ne_bytes(),
                );
                if !ip.is_link_local() {
                    addresses.insert(
                        CStr::from_ptr(a.ifa_name).to_string_lossy().into_owned(),
                        ip.to_string(),
                    );
                }
            }
            libc::freeifaddrs(first);
        }
        let route = Owned(SCDynamicStoreCopyValue(
            null(),
            &NSString::from_str("State:/Network/Global/IPv4"),
        ));
        let main = text(get(route.0, "PrimaryInterface"));
        let interfaces = Owned(SCNetworkInterfaceCopyAll());
        for i in interfaces.items() {
            let Some(bsd) = text(SCNetworkInterfaceGetBSDName(i)).filter(|s| s.starts_with("en"))
            else {
                continue;
            };
            let addr = addresses.get(&bsd);
            let kind = match text(SCNetworkInterfaceGetInterfaceType(i)).as_deref() {
                Some("IEEE80211") => "wifi",
                Some("Ethernet") if addr.is_some() || bsd == "en0" => "ethernet",
                _ => continue,
            };
            let name =
                text(SCNetworkInterfaceGetLocalizedDisplayName(i)).unwrap_or_else(|| bsd.clone());
            let is_main = main.as_ref() == Some(&bsd);
            if addr.is_some() && (is_main || primary.is_none()) {
                primary = Some((name.clone(), addr.cloned()));
            }
            result.push(json!({
                "kind":kind,"interface":bsd,"name":name,"connected":addr.is_some(),"ipv4":addr,
                "is_primary":is_main,"internet":"not_checked","level":"normal"
            }));
        }
    }
    result.sort_by_key(|v| v["kind"] == "wifi");
    let (display, ip) = primary.map(|(n, a)| (Some(n), a)).unwrap_or_default();
    json!({
        "interface":display,"local_ip":ip,
        "internet":{"state":"not_checked","level":"normal","check_enabled":false,"connections":result}
    })
}

#[derive(Default)]
pub(super) struct Cache {
    drives: Option<Instant>,
    volumes: Option<Instant>,
    network: Option<Instant>,
    sensors: Option<Instant>,
    values: Value,
    link: Value,
}
fn due(last: &mut Option<Instant>, now: Instant, secs: u64) -> bool {
    if last.is_some_and(|t| now.duration_since(t).as_secs() < secs) {
        false
    } else {
        *last = Some(now);
        true
    }
}
impl Cache {
    pub(super) fn fill(&mut self, s: &mut Value, now: Instant) {
        // A parallel SMART reader can temporarily hold the drive interface.
        let drive_interval = if self.values["drives"].is_null() {
            10
        } else {
            300
        };
        if due(&mut self.drives, now, drive_interval) {
            let d = drives();
            self.values["drives"] = json!((!d.is_empty()).then_some(d));
        }
        if due(&mut self.volumes, now, 30) {
            let v = volumes();
            self.values["volumes"] = json!((!v.is_empty()).then_some(v));
        }
        if due(&mut self.network, now, 10) {
            self.link = connections();
            self.values["wifi"] = json!(wifi());
        }
        if due(&mut self.sensors, now, 1) {
            self.values["sensors"] = json!(sensors());
            self.values["battery"] = json!(battery());
        }
        s["gpu"] = json!(gpu());
        for key in ["sensors", "battery", "drives", "volumes", "wifi"] {
            s[key] = self.values[key].clone();
        }
        for key in ["interface", "local_ip", "internet"] {
            s["network"][key] = self.link[key].clone();
        }
        if let Some(root) = s["volumes"]
            .as_array()
            .and_then(|v| v.iter().find(|v| v["is_startup"] == true))
            .cloned()
        {
            for key in ["used_percent", "total_bytes", "free_bytes"] {
                s["disk"][key] = root[key].clone();
            }
        }
        s["disk"]["level"] = level(s["disk"]["used_percent"].as_f64(), 90., 95.).into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clusters() {
        let levels = vec![("super".to_string(), 1), ("performance".to_string(), 2)];
        assert_eq!(
            kinds(b"MMP", &levels).unwrap(),
            ["performance", "performance", "super"]
        );
        let levels = vec![
            ("performance".to_string(), 1),
            ("efficiency".to_string(), 1),
        ];
        assert_eq!(
            kinds(b"EP", &levels).unwrap(),
            ["efficiency", "performance"]
        );
        assert!(kinds(b"XY", &levels).is_none());
        assert!(kinds(b"E\0", &levels).is_none());
    }
    #[test]
    fn smc() {
        assert_eq!(smc_value(b"flt ", &1001.5f32.to_le_bytes()), Some(1001.5));
        assert_eq!(smc_value(b"fpe2", &[0x0f, 0xa0]), Some(1000.));
        assert_eq!(smc_value(b"ui8 ", &[42]), Some(42.));
        assert_eq!(smc_value(b"flt ", &f32::NAN.to_le_bytes()), None);
        assert_eq!(smc_value(b"flt ", &[1, 2]), None);
        assert!(!temperature(-127.) && !temperature(0.) && !temperature(300.) && temperature(42.));
    }
    #[test]
    fn smart() {
        let mut p = [0; 512];
        p[1..3].copy_from_slice(&313u16.to_le_bytes());
        p[3..6].copy_from_slice(&[100, 10, 5]);
        p[32..34].copy_from_slice(&2000u16.to_le_bytes());
        let reading = health(&p, None);
        assert_eq!(reading["temperature_c"], 40);
        assert_eq!(reading["data_read_bytes"], 1024000000);
        assert_eq!(reading["level"], "normal");
        p[136] = 1;
        p[160] = 1;
        let warn = health(&p, None);
        assert_eq!(warn["power_on_hours"], u64::MAX);
        assert_eq!(warn["level"], "warning");
        p[3] = 4;
        assert_eq!(health(&p, None)["level"], "critical");
    }
}
