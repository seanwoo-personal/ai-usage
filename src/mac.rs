//! Local, read-only Mac status shared by the menu bar, CLI and MCP.
mod commands;
mod hardware;
mod internet;
pub use commands::{cli, run, top};

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use std::{
    ffi::{CStr, CString},
    fs,
    io::{self, Write},
    mem::{size_of, zeroed},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::Path,
    ptr::{self, null_mut},
    time::Instant,
};

const VERSION: &str = match option_env!("AIUSAGE_BUILD_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

pub fn save(path: &Path, snapshot: &Value) -> io::Result<()> {
    let dir = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let tmp = dir.join(format!(".status-{}-{}.tmp", std::process::id(), unsafe {
        libc::arc4random()
    }));
    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = file
        .write_all(snapshot.to_string().as_bytes())
        .and_then(|_| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(tmp);
    }
    result
}

fn clean(text: &str) -> String {
    // Unicode format controls include zero-width text and direction overrides.
    let s: String = text
        .chars()
        .filter(|c| {
            let formatting = matches!(*c as u32,
                0xad | 0x600..=0x605 | 0x61c | 0x6dd | 0x70f | 0x890..=0x891 | 0x8e2 |
                0x180e | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfeff |
                0xfff9..=0xfffb | 0x110bd | 0x110cd | 0x13430..=0x1343f | 0x1bca0..=0x1bca3 |
                0x1d173..=0x1d17a | 0xe0001 | 0xe0020..=0xe007f
            );
            !c.is_control() && !formatting
        })
        .collect();
    let s = s.trim();
    if s.chars().count() > 64 {
        s.chars().take(63).chain(['…']).collect()
    } else {
        s.into()
    }
}

fn rounded(x: f64) -> f64 {
    (x * 10.).round() / 10.
}
fn level(v: Option<f64>, warn: f64, crit: f64) -> &'static str {
    match v {
        Some(x) if x >= crit => "critical",
        Some(x) if x >= warn => "warning",
        _ => "normal",
    }
}
fn mean(xs: &[f64]) -> Option<f64> {
    (!xs.is_empty()).then(|| xs.iter().sum::<f64>() / xs.len() as f64)
}
fn omit_nulls(v: &mut Value) {
    match v {
        Value::Object(obj) => obj.retain(|_, v| {
            omit_nulls(v);
            !v.is_null()
        }),
        Value::Array(a) => a.iter_mut().for_each(omit_nulls),
        _ => {}
    }
}

fn sysctl(name: &str, buf: &mut [u8]) -> Option<usize> {
    let name = CString::new(name).ok()?;
    let mut size = buf.len();
    let ok = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut size,
            null_mut(),
            0,
        )
    };
    (ok == 0).then_some(size)
}
fn number(name: &str) -> Option<u64> {
    let mut buf = [0; 8];
    matches!(sysctl(name, &mut buf)?, 4 | 8).then(|| u64::from_le_bytes(buf))
}
fn string(name: &str) -> Option<String> {
    let mut buf = [0; 1024];
    let len = sysctl(name, &mut buf)?;
    Some(clean(&String::from_utf8_lossy(&buf[..len])))
}
fn host() -> Value {
    let mut os = string("kern.osproductversion").unwrap_or_default();
    if os.matches('.').count() == 1 {
        os.push_str(".0");
    }
    json!({"name":hardware::computer_name().or_else(||string("kern.hostname")).unwrap_or_else(||"Mac".into()),
            "model":string("hw.model"),"chip":string("machdep.cpu.brand_string"),"cpu_cores":number("hw.activecpu"),
            "performance_cores":number("hw.perflevel0.logicalcpu"),"efficiency_cores":number("hw.perflevel1.logicalcpu"),
            "memory_bytes":number("hw.memsize").unwrap_or(0),"macos_version":os})
}

type Ticks = [u64; 4];
fn ticks(port: u32) -> Vec<Ticks> {
    let (mut n, mut p, mut len) = (0, null_mut(), 0);
    unsafe {
        if libc::host_processor_info(
            port,
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut n,
            &mut p,
            &mut len,
        ) != 0
            || p.is_null()
        {
            return vec![];
        }
        let raw =
            std::slice::from_raw_parts(p.cast::<[u32; 4]>(), (len as usize / 4).min(n as usize));
        let result = raw.iter().map(|x| x.map(u64::from)).collect();
        libc::vm_deallocate(mach_task_self_, p as _, (len as usize * 4) as _);
        result
    }
}
fn cpu_delta(a: &Ticks, b: &Ticks) -> Option<[f64; 4]> {
    let user = b[0].checked_sub(a[0])? + b[3].checked_sub(a[3])?;
    let sys = b[1].checked_sub(a[1])?;
    let idle = b[2].checked_sub(a[2])?;
    let total = user + sys + idle;
    (total > 0).then(|| [user + sys, user, sys, idle].map(|v| 100. * v as f64 / total as f64))
}
fn total(cores: &[Ticks]) -> Ticks {
    cores
        .iter()
        .fold([0; 4], |a, b| std::array::from_fn(|i| a[i] + b[i]))
}
fn pressure(free: Option<u64>, pressure: Option<u64>) -> &'static str {
    match (free, pressure) {
        (_, Some(4)) | (Some(0..=9), _) => "critical",
        (Some(10..=19), _) => "warning",
        _ => "normal",
    }
}
fn memory(port: u32, total: u64) -> Value {
    let free = number("kern.memorystatus_level").filter(|v| *v <= 100);
    let mut m = json!({
        "level": pressure(free, number("kern.memorystatus_vm_pressure_level")),
        "pressure_free_percent": free, "total_bytes": total
    });
    let mut swap = [0; size_of::<libc::xsw_usage>()];
    if sysctl("vm.swapusage", &mut swap) == Some(swap.len()) {
        let s = unsafe { ptr::read_unaligned(swap.as_ptr().cast::<libc::xsw_usage>()) };
        m["swap_total_bytes"] = s.xsu_total.into();
        m["swap_used_bytes"] = s.xsu_used.into();
    }
    let mut v: libc::vm_statistics64 = unsafe { zeroed() };
    let mut n = libc::HOST_VM_INFO64_COUNT;
    let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if total > 0
        && page > 0
        && unsafe {
            libc::host_statistics64(
                port,
                libc::HOST_VM_INFO64,
                ptr::addr_of_mut!(v).cast(),
                &mut n,
            )
        } == 0
    {
        let bytes = |count: u32| page as u64 * count as u64;
        let wired = bytes(v.wire_count);
        let compressed = bytes(v.compressor_page_count);
        let cache = bytes(v.purgeable_count) + bytes(v.external_page_count);
        let used = (bytes(v.active_count)
            + bytes(v.inactive_count)
            + bytes(v.speculative_count)
            + wired
            + compressed)
            .saturating_sub(cache)
            .min(total);
        m["used_bytes"] = used.into();
        m["app_bytes"] = used.saturating_sub(wired + compressed).into();
        m["wired_bytes"] = wired.into();
        m["compressed_bytes"] = compressed.into();
        m["cached_bytes"] = cache.into();
        m["free_bytes"] = (total - used).into();
        m["used_percent"] = rounded(100. * used as f64 / total as f64).into();
    }
    m
}

// NET_RT_IFLIST2 avoids adding loopback and VPN traffic twice.
fn network() -> Option<[u64; 2]> {
    let mut mib = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
    let mut len = 0;
    let mut query = |p, size| unsafe { libc::sysctl(mib.as_mut_ptr(), 6, p, size, null_mut(), 0) };
    if query(null_mut(), &mut len) != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    if query(buf.as_mut_ptr().cast(), &mut len) != 0 {
        return None;
    }
    let mut bytes = &buf[..len];
    let mut totals = [0, 0];
    while bytes.len() >= 4 {
        let n = u16::from_ne_bytes([bytes[0], bytes[1]]) as usize;
        if n < 4 || n > bytes.len() {
            return None;
        }
        if bytes[3] as i32 == libc::RTM_IFINFO2 && n >= size_of::<libc::if_msghdr2>() {
            let m = unsafe { ptr::read_unaligned(bytes.as_ptr().cast::<libc::if_msghdr2>()) };
            let mut name = [0; libc::IF_NAMESIZE];
            if m.ifm_flags & (libc::IFF_UP | libc::IFF_LOOPBACK) == libc::IFF_UP
                && !unsafe { libc::if_indextoname(m.ifm_index as _, name.as_mut_ptr()) }.is_null()
            {
                let bsd = unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes();
                if bsd.starts_with(b"en") || bsd.starts_with(b"bridge") {
                    totals[0] += m.ifm_data.ifi_ibytes;
                    totals[1] += m.ifm_data.ifi_obytes;
                }
            }
        }
        bytes = &bytes[n..];
    }
    Some(totals)
}
// On some macOS releases NET_RT_IFLIST2 only updates the low 32 bits even
// in if_data64. Compare against netstat once on startup and on counter rollback.
// Keep using the same raw counters for successive rate samples.
fn high_bytes(raw: [u64; 2], netstat: &str) -> [u64; 2] {
    let mut totals = [0u64; 2];
    for line in netstat.lines() {
        let cols: Vec<_> = line.split_whitespace().collect();
        if cols.len() < 10
            || !cols[2].starts_with("<Link#")
            || cols[0].ends_with('*')
            || !(cols[0].starts_with("en") || cols[0].starts_with("bridge"))
        {
            continue;
        }
        // The link address column can be empty. Count from the right.
        for (i, k) in [5, 2].into_iter().enumerate() {
            totals[i] = totals[i].saturating_add(cols[cols.len() - k].parse().unwrap_or(0));
        }
    }
    std::array::from_fn(|i| totals[i].saturating_sub(raw[i]) & !0xffff_ffff)
}
fn rates(a: Option<[u64; 2]>, b: Option<[u64; 2]>, dt: f64) -> Option<[f64; 2]> {
    let (a, b) = (a?, b?);
    if dt < 0.2 || !dt.is_finite() {
        return None;
    }
    Some([b[0].checked_sub(a[0])?, b[1].checked_sub(a[1])?].map(|x| (x as f64 / dt).round()))
}

#[derive(Default)]
pub struct Monitor {
    last: Option<Instant>,
    cpu: Vec<Ticks>,
    disk: Option<[u64; 2]>,
    net: Option<[u64; 2]>,
    net_high: [u64; 2],
    host: Value,
    layout: Option<(Vec<String>, Vec<String>)>,
    history: Value,
    hardware: hardware::Cache,
    internet: internet::Probe,
}

extern "C" {
    static mach_task_self_: u32;
    fn mach_host_self() -> u32;
    fn mach_port_deallocate(task: u32, name: u32) -> i32;
}

impl Monitor {
    /// Default off. Only the running app can enable this, never the CLI or MCP.
    pub fn set_internet_check(&mut self, enabled: bool) {
        self.internet.set_enabled(enabled);
    }
    pub fn sample(&mut self, ai: Value) -> Value {
        objc2::rc::autoreleasepool(|_| self.read(ai))
    }

    fn read(&mut self, ai: Value) -> Value {
        if self.host.is_null() {
            self.host = host();
        }
        let now = Instant::now();
        let dt = self
            .last
            .replace(now)
            .map_or(0., |x| now.duration_since(x).as_secs_f64());
        let port = unsafe { mach_host_self() };
        let cores = ticks(port);
        let memory = memory(port, self.host["memory_bytes"].as_u64().unwrap_or(0));
        unsafe {
            mach_port_deallocate(mach_task_self_, port);
        }
        let net = network();
        let io = hardware::disk_io();
        let transfer = rates(self.net, net, dt);
        if let Some(raw) = net {
            if self
                .net
                .is_none_or(|prev| raw[0] < prev[0] || raw[1] < prev[1])
            {
                self.net_high = high_bytes(raw, &commands::output("/usr/sbin/netstat", &["-ibn"]));
            }
        }
        let disk_rate = rates(self.disk, io, dt);
        self.net = net;
        self.disk = io;
        let mut loads = [0.; 3];
        let load = (unsafe { libc::getloadavg(loads.as_mut_ptr(), 3) } == 3)
            .then(|| loads.map(|v| (v * 100.).round() / 100.));
        if self.cpu.len() != cores.len() {
            self.layout = hardware::layout(cores.len());
            self.cpu.clear();
        }
        let usage = if self.cpu.is_empty() {
            None
        } else {
            cpu_delta(&total(&self.cpu), &total(&cores))
        };
        let per_core: Vec<_> = self
            .cpu
            .iter()
            .zip(&cores)
            .map(|(a, b)| cpu_delta(a, b).map(|v| v[0]))
            .collect();
        self.cpu = cores;
        let mut cpu = json!({
            "usage_percent": usage.map(|v|rounded(v[0])),
            "user_percent": usage.map(|v|rounded(v[1])),
            "system_percent": usage.map(|v|rounded(v[2])),
            "idle_percent": usage.map(|v|rounded(v[3])),
            "load_average": load,
            "cores_percent": per_core.iter().map(|v|v.map(rounded)).collect::<Vec<_>>()
        });
        if let Some((types, levels)) = &self.layout {
            if types.len() == per_core.len() {
                cpu["core_types"] = json!(types);
                cpu["core_groups"] = levels
                    .iter()
                    .map(|kind| {
                        let vals: Vec<_> = types
                            .iter()
                            .zip(&per_core)
                            .filter_map(|(k, v)| if k == kind { *v } else { None })
                            .collect();
                        json!({
                            "kind": kind, "count": types.iter().filter(|k|*k==kind).count(),
                            "usage_percent": mean(&vals).map(rounded)
                        })
                    })
                    .collect();
            }
        }
        let mut system = json!({
            "disk": {
                "read_bytes_per_second": disk_rate.map(|r|r[0]),
                "write_bytes_per_second": disk_rate.map(|r|r[1]),
                "read_since_boot_bytes": io.map(|v|v[0]),
                "written_since_boot_bytes": io.map(|v|v[1])
            },
            "network": {
                "download_bytes_per_second": transfer.map(|r|r[0]),
                "upload_bytes_per_second": transfer.map(|r|r[1]),
                "received_since_boot_bytes": net.map(|v|v[0].saturating_add(self.net_high[0])),
                "sent_since_boot_bytes": net.map(|v|v[1].saturating_add(self.net_high[1]))
            }
        });
        system["cpu"] = cpu;
        system["memory"] = memory;
        self.hardware.fill(&mut system, now);
        self.internet
            .update(&mut system["network"]["internet"], now);
        let h = &mut self.history;
        h["interval_seconds"] = json!(0.5);
        for (name, group, key) in [
            ("cpu_percent", "cpu", "usage_percent"),
            ("memory_percent", "memory", "used_percent"),
            ("gpu_percent", "gpu", "utilization_percent"),
            ("cpu_temperature_c", "sensors", "cpu_max_c"),
            (
                "disk_read_bytes_per_second",
                "disk",
                "read_bytes_per_second",
            ),
            (
                "disk_write_bytes_per_second",
                "disk",
                "write_bytes_per_second",
            ),
            (
                "download_bytes_per_second",
                "network",
                "download_bytes_per_second",
            ),
            (
                "upload_bytes_per_second",
                "network",
                "upload_bytes_per_second",
            ),
        ] {
            let v = &system[group][key];
            if v.is_null() && matches!(group, "gpu" | "sensors") {
                continue;
            }
            if !h[name].is_array() {
                h[name] = json!([]);
            }
            if let Some(xs) = h[name].as_array_mut().filter(|_| v.is_number()) {
                if xs.len() >= 240 {
                    xs.remove(0);
                }
                xs.push(v.clone());
            }
        }
        let recent: Vec<_> = h["cpu_percent"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .take(10)
            .filter_map(Value::as_f64)
            .collect();
        system["cpu"]["level"] = level(usage.and_then(|_| mean(&recent)), 70., 90.).into();
        system["history"] = h.clone();
        let mut up = unsafe { zeroed() };
        unsafe {
            libc::clock_gettime(libc::CLOCK_UPTIME_RAW, &mut up);
        }
        self.host["uptime_seconds"] = up.tv_sec.into();
        let mut snapshot = json!({
            "schema_version": 1,
            "generated_at": Utc::now().to_rfc3339_opts(SecondsFormat::Secs,true),
            "source":"app", "app_version": VERSION, "host": self.host
        });
        snapshot["system"] = system;
        if ai.is_array() {
            snapshot["ai_usage"] = ai;
        }
        omit_nulls(&mut snapshot);
        snapshot
    }
}

#[cfg(test)]
mod tests;
